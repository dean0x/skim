//! Window resolution helpers for `skim heatmap`.
//!
//! Handles all time-window logic: preset mapping, dual-mode resolution,
//! `--since` / `--last` / `--window` precedence, and display formatting.

use super::git_source::GitDataSource;
use super::types::{FileTargets, HeatmapArgs, HeatmapConfig, ResolvedWindow, WindowInfo};
use crate::cmd::session::civil::days_to_ymd;

// ============================================================================
// Preset mapping
// ============================================================================

/// Bounded default for the map, not a measured fit target.
const DEFAULT_MAP_TOKENS: usize = 1_000;

const WINDOW_PRESETS: [(&str, Option<u64>); 6] = [
    ("sprint", Some(14)),
    ("month", Some(30)),
    ("quarter", Some(90)),
    ("half", Some(180)),
    ("year", Some(365)),
    ("all", None),
];

pub(super) fn preset_days(preset: &str) -> anyhow::Result<Option<u64>> {
    WINDOW_PRESETS
        .iter()
        .find(|(name, _)| *name == preset)
        .map(|(_, days)| *days)
        .ok_or_else(|| {
            let names = WINDOW_PRESETS.map(|(name, _)| name).join(", ");
            anyhow::anyhow!("--window must be one of {names}; got: {preset}")
        })
}

// ============================================================================
// Config resolution
// ============================================================================

/// Consume [`HeatmapArgs`] and produce a resolved, immutable [`HeatmapConfig`].
///
/// This is the type-state transition point: `HeatmapArgs` is mutable raw CLI
/// parse output; `HeatmapConfig` is the resolved, immutable form that all
/// downstream functions operate on.
///
/// Precedence: `--since` > `--last` > `--window` preset > dual default.
///
/// Three fields from `HeatmapArgs` are consumed here and do NOT appear in
/// `HeatmapConfig`:
/// - `window_preset` — moved into the returned [`ResolvedWindow`]
/// - `last_n` — copied into the returned [`ResolvedWindow`]
/// - `diff_base` — already consumed by `resolve_diff_files` before this call
///
/// Returns a tuple of:
/// - `HeatmapConfig` with `since` set to the resolved epoch (used by `fetch_commits`)
/// - `ResolvedWindow` carrying window metadata (mode, dual fields) for `build_window_info`
pub(super) fn resolve_config(
    args: HeatmapArgs,
    source: &dyn GitDataSource,
    warnings: &mut Vec<String>,
    now_epoch: u64,
) -> anyhow::Result<(HeatmapConfig, ResolvedWindow)> {
    let preset_since = args
        .window_preset
        .as_deref()
        .map(|preset| {
            preset_days(preset).map(|days| days.map_or(0, |d| now_epoch.saturating_sub(d * 86400)))
        })
        .transpose()?;

    // Move window_preset and last_n into ResolvedWindow first so we can read
    // them from `window.*` rather than from `args` after partial move.
    let mut window = ResolvedWindow {
        dual_mode: false,
        dual_time_since: None,
        dual_count_since: None,
        window_preset: args.window_preset,
        last_n: args.last_n,
    };

    // Count explicit time-selection flags
    let explicit_count = usize::from(args.since.is_some())
        + usize::from(window.last_n.is_some())
        + usize::from(window.window_preset.is_some());

    if explicit_count > 1 {
        warnings.push(
            "Multiple window flags specified — using first (--since > --last > --window)."
                .to_string(),
        );
    }

    // Resolve the effective `since` epoch. The result is stored only in
    // `HeatmapConfig::since` — `ResolvedWindow` no longer carries a redundant
    // copy, eliminating a previously-unenforceable "always identical" invariant.
    //
    // The dual-default branch sets window.dual_* as side effects, so `since`
    // must be `mut` here rather than a pure expression.
    let mut since: Option<u64> = None;

    if let Some(s) = args.since {
        since = Some(s);
    } else if let Some(n) = window.last_n {
        // --last N: find the timestamp of the Nth commit
        match source.fetch_commit_count_since(n) {
            Ok(Some(ts)) => since = Some(ts),
            Ok(None) => warnings.push(format!(
                "Repository has fewer than {n} commits — analyzing all history."
            )),
            Err(e) => warnings.push(format!("Could not resolve --last {n}: {e}")),
        }
    } else if let Some(s) = preset_since {
        since = Some(s);
    } else {
        // Dual default: max(last 90 days, last 200 commits)
        let time_since = now_epoch.saturating_sub(90 * 86400);
        let count_since = match source.fetch_commit_count_since(200) {
            Ok(Some(ts)) => ts,
            _ => time_since, // fallback to time-based if lookup fails
        };
        // Lower epoch = more history; pick whichever window captures more.
        since = Some(time_since.min(count_since));
        window.dual_mode = true;
        window.dual_time_since = Some(time_since);
        window.dual_count_since = Some(count_since);
    }

    // `parse_args` refuses `--diff` with file arguments. The presence of
    // `files` selects cards even if the list has no targets.
    let targets = if !args.diff_files.is_empty() {
        FileTargets::Diff(args.diff_files)
    } else if let Some(files) = args.files {
        FileTargets::Cards(files.into_iter().map(|arg| arg.path).collect())
    } else {
        FileTargets::All
    };

    // Build the resolved, immutable HeatmapConfig. Fields are moved from args
    // (heap allocations) or copied (scalars). `window_preset`, `last_n`, and
    // `diff_base` are intentionally absent — they were consumed above.
    let config = HeatmapConfig {
        since,
        path: args.path,
        format_json: args.format_json,
        top_n: args.top_n,
        no_exclude: args.no_exclude,
        include_docs: args.include_docs,
        extra_excludes: args.extra_excludes,
        coupling_threshold: args.coupling_threshold,
        fix_window: args.fix_window,
        debug: args.debug,
        targets,
        top_explicit: args.top_explicit,
        insights: args.insights,
        detail: args.detail,
        map: args
            .map
            .then_some(args.tokens.unwrap_or(DEFAULT_MAP_TOKENS)),
    };

    Ok((config, window))
}

// ============================================================================
// Window info construction
// ============================================================================

/// Convert a [`ResolvedWindow`] + runtime context into a [`WindowInfo`] for output.
///
/// `since` is passed explicitly rather than read from `window` — `ResolvedWindow`
/// no longer carries a `since` field (it was always identical to `HeatmapConfig::since`,
/// which the type system could not enforce). Callers pass `config.since` here.
pub(super) fn build_window_info(
    window: &ResolvedWindow,
    since: Option<u64>,
    commits_analyzed: usize,
    now_epoch: u64,
) -> WindowInfo {
    let mode = if window.dual_mode {
        "dual".to_string()
    } else if let Some(ref preset) = window.window_preset {
        preset.clone()
    } else if window.last_n.is_some() {
        "count".to_string()
    } else if since.is_some() {
        "time".to_string()
    } else {
        "dual".to_string()
    };

    let since_str = since.map(format_epoch).unwrap_or_else(|| "all".to_string());

    let effective_strategy = if window.dual_mode {
        let time_since = window.dual_time_since.unwrap_or(0);
        let count_since = window.dual_count_since.unwrap_or(0);
        let strategy = if time_since <= count_since {
            "time"
        } else {
            "count"
        };
        Some(strategy.to_string())
    } else {
        None
    };

    WindowInfo {
        mode,
        since: since_str,
        until: format_epoch(now_epoch),
        commits_analyzed,
        effective_strategy,
    }
}

// ============================================================================
// Formatting helpers
// ============================================================================

/// Format a Unix epoch as a simple date string (YYYY-MM-DD).
pub(super) fn format_epoch(epoch: u64) -> String {
    let (year, month, day) = days_to_ymd(epoch / 86400);
    format!("{year:04}-{month:02}-{day:02}")
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::super::git_source::ParsedLog;
    use super::super::types::{CardArg, DetailSection};
    use super::*;

    fn base_window() -> ResolvedWindow {
        ResolvedWindow {
            dual_mode: false,
            dual_time_since: None,
            dual_count_since: None,
            window_preset: None,
            last_n: None,
        }
    }

    const NOW: u64 = 1_704_067_200; // 2024-01-01

    #[test]
    fn test_format_epoch_known_date() {
        // 2024-01-01 = 1704067200
        assert_eq!(format_epoch(1_704_067_200), "2024-01-01");
    }

    #[test]
    fn test_format_epoch_unix_epoch() {
        assert_eq!(format_epoch(0), "1970-01-01");
    }

    #[test]
    fn test_build_window_info_dual_mode() {
        let window = ResolvedWindow {
            dual_mode: true,
            // time_since <= count_since → effective_strategy = "time"
            dual_time_since: Some(1_000_000),
            dual_count_since: Some(2_000_000),
            ..base_window()
        };

        let info = build_window_info(&window, None, 42, NOW);

        assert_eq!(info.mode, "dual");
        assert_eq!(info.commits_analyzed, 42);
        assert_eq!(info.effective_strategy.as_deref(), Some("time"));
    }

    #[test]
    fn test_build_window_info_dual_mode_count_wins() {
        let window = ResolvedWindow {
            dual_mode: true,
            // time_since > count_since → effective_strategy = "count"
            dual_time_since: Some(2_000_000),
            dual_count_since: Some(1_000_000),
            ..base_window()
        };

        let info = build_window_info(&window, None, 10, NOW);

        assert_eq!(info.mode, "dual");
        assert_eq!(info.effective_strategy.as_deref(), Some("count"));
    }

    #[test]
    fn test_build_window_info_preset_mode() {
        let window = ResolvedWindow {
            window_preset: Some("quarter".to_string()),
            ..base_window()
        };

        let info = build_window_info(&window, None, 50, NOW);

        assert_eq!(info.mode, "quarter");
        assert!(info.effective_strategy.is_none());
    }

    #[test]
    fn test_build_window_info_count_mode() {
        let window = ResolvedWindow {
            last_n: Some(200),
            ..base_window()
        };

        let info = build_window_info(&window, None, 200, NOW);

        assert_eq!(info.mode, "count");
        assert!(info.effective_strategy.is_none());
    }

    #[test]
    fn test_build_window_info_time_mode() {
        let window = base_window();

        let info = build_window_info(&window, Some(1_700_000_000), 77, NOW);

        assert_eq!(info.mode, "time");
        assert_eq!(info.since, "2023-11-14"); // epoch 1_700_000_000
        assert!(info.effective_strategy.is_none());
    }

    #[test]
    fn test_build_window_info_default_falls_back_to_dual() {
        // No flags set → falls through to the "dual" fallback mode string.
        // dual_mode=false, so effective_strategy is None (only set in the dual_mode branch).
        let window = base_window();

        let info = build_window_info(&window, None, 0, NOW);

        assert_eq!(info.mode, "dual");
        assert!(info.effective_strategy.is_none());
    }

    #[test]
    fn test_build_window_info_no_since_shows_all() {
        let window = base_window();

        let info = build_window_info(&window, None, 0, NOW);

        assert_eq!(info.since, "all");
    }

    #[test]
    fn test_build_window_info_commits_analyzed_passthrough() {
        let window = base_window();

        let info = build_window_info(&window, None, 999, NOW);

        assert_eq!(info.commits_analyzed, 999);
    }

    // -----------------------------------------------------------------------
    // resolve_config — type-state transition tests
    // -----------------------------------------------------------------------

    /// Minimal mock GitDataSource for unit-testing `resolve_config` without
    /// spawning a real git process.
    ///
    /// Set `commit_count_since` to control the `Ok(Some(ts))` / `Ok(None)` path.
    /// Set `error_mode = true` to simulate a git error (`Err`) from
    /// `fetch_commit_count_since`, exercising the graceful-degradation path.
    struct MockGitSource {
        commit_count_since: Option<u64>,
        error_mode: bool,
    }

    impl MockGitSource {
        fn ok(commit_count_since: Option<u64>) -> Self {
            Self {
                commit_count_since,
                error_mode: false,
            }
        }

        fn err() -> Self {
            Self {
                commit_count_since: None,
                error_mode: true,
            }
        }
    }

    impl GitDataSource for MockGitSource {
        fn is_git_repo(&self) -> bool {
            true
        }
        fn get_repo_root(&self) -> anyhow::Result<String> {
            Ok("/mock/repo".to_string())
        }
        fn detect_shallow_clone(&self) -> bool {
            false
        }
        fn fetch_commit_count_since(&self, _n: usize) -> anyhow::Result<Option<u64>> {
            if self.error_mode {
                Err(anyhow::anyhow!("simulated git error"))
            } else {
                Ok(self.commit_count_since)
            }
        }
        fn fetch_commits(&self, _config: &HeatmapConfig) -> anyhow::Result<ParsedLog> {
            Ok(ParsedLog::default())
        }
        fn detect_partial_clone(&self, _repo_root: &str) -> bool {
            false
        }
        fn list_tracked_files(
            &self,
            _repo_root: &str,
            _no_lazy_fetch: bool,
        ) -> anyhow::Result<super::super::git_source::HeadTree> {
            Ok(Default::default())
        }
        fn count_head_lines(
            &self,
            _repo_root: &str,
            _path: Option<&str>,
            _no_lazy_fetch: bool,
        ) -> anyhow::Result<super::super::git_source::HeadCounts> {
            Ok(Vec::new())
        }
        fn read_blob(&self, _oid: &str, _size: u64, _no_lazy_fetch: bool) -> Option<String> {
            None
        }
        fn show_prefix(&self) -> anyhow::Result<String> {
            Ok(String::new())
        }
        fn off_tree_target(
            &self,
            _repo_root: &str,
            _path: &str,
            _no_lazy_fetch: bool,
        ) -> super::super::git_source::OffTreeTarget {
            super::super::git_source::OffTreeTarget::InHistory
        }
    }

    fn base_args() -> HeatmapArgs {
        HeatmapArgs::default()
    }

    /// `window_preset` and `last_n` must appear in `ResolvedWindow`, not in
    /// `HeatmapConfig`. `HeatmapConfig` has neither field.
    ///
    /// Note: this test intentionally covers two independent fields in one pass
    /// (`window_preset` move and `last_n` copy) because both are consumed at the
    /// same point in `resolve_config`. A failure here implicates the
    /// `ResolvedWindow` construction block, not a single field. If one of them
    /// fails in isolation, add a targeted test for that field specifically.
    #[test]
    fn test_resolve_config_consumed_fields_go_to_window() {
        let source = MockGitSource::ok(Some(1_700_000_000));
        let mut args = base_args();
        args.window_preset = Some("sprint".to_string());
        args.last_n = Some(50);
        let mut warnings = Vec::new();

        let (config, window) = resolve_config(args, &source, &mut warnings, NOW).unwrap();

        // `window_preset` moved into ResolvedWindow (independent of last_n)
        assert_eq!(window.window_preset.as_deref(), Some("sprint"));
        // `last_n` copied into ResolvedWindow (independent of window_preset)
        assert_eq!(window.last_n, Some(50));
        // With both --last and --window set, --last wins (--since > --last > --window).
        // The mock returns Some(1_700_000_000) for fetch_commit_count_since, so since
        // resolves from the --last branch.
        assert_eq!(
            config.since,
            Some(1_700_000_000),
            "expected config.since from --last branch, got {:?}",
            config.since
        );
        // Both --last and --window set → multiple-flag warning emitted
        assert!(
            !warnings.is_empty(),
            "expected multiple-flag warning, got none"
        );
    }

    /// When `fetch_commit_count_since` returns `Err` during `--last N` resolution,
    /// `resolve_config` must degrade gracefully: `since` stays `None` (all history)
    /// and a warning is emitted. The function must not return `Err` itself.
    #[test]
    fn test_resolve_config_last_n_git_error_degrades_to_all_history() {
        let source = MockGitSource::err();
        let mut args = base_args();
        args.last_n = Some(50);
        let mut warnings = Vec::new();

        let (config, _window) = resolve_config(args, &source, &mut warnings, NOW).unwrap();

        // Graceful degradation: since is None (analyze all history)
        assert!(
            config.since.is_none(),
            "expected since=None (all history) on git error, got {:?}",
            config.since
        );
        // Warning must be emitted so the user knows why the fallback occurred
        assert!(
            !warnings.is_empty(),
            "expected at least one warning on git error"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("Could not resolve --last")),
            "warning must mention 'Could not resolve --last', got: {:?}",
            warnings
        );
    }

    /// Passthrough scalar and heap fields carry over unchanged from args to config.
    #[test]
    fn test_resolve_config_passthrough_fields() {
        let source = MockGitSource::ok(None);
        let mut args = base_args();
        args.top_n = 42;
        args.format_json = true;
        args.no_exclude = true;
        args.coupling_threshold = 0.7;
        args.fix_window = 10;
        args.debug = true;
        args.top_explicit = true;
        args.insights = true;
        args.detail = Some(DetailSection::FixRisk);
        args.path = Some("src/".to_string());
        let extra = globset::Glob::new("*.generated.ts").unwrap();
        args.extra_excludes = vec![extra.clone()];
        args.files = Some(CardArg::list(["src/main.rs".into()]));
        let mut warnings = Vec::new();

        let (config, _window) = resolve_config(args, &source, &mut warnings, NOW).unwrap();

        assert_eq!(config.top_n, 42);
        assert!(config.format_json);
        assert!(config.no_exclude);
        assert!((config.coupling_threshold - 0.7).abs() < 1e-9);
        assert_eq!(config.fix_window, 10);
        assert!(config.debug);
        assert!(config.top_explicit);
        assert!(config.insights);
        assert_eq!(config.detail, Some(DetailSection::FixRisk));
        assert_eq!(config.path.as_deref(), Some("src/"));
        assert_eq!(config.extra_excludes, vec![extra]);
        assert_eq!(
            config.targets,
            FileTargets::Cards(vec!["src/main.rs".to_string()])
        );
    }

    /// The `--diff` files scope the default view; no file argument gives
    /// the full view.
    #[test]
    fn test_resolve_config_targets_follow_their_source() {
        let source = MockGitSource::ok(None);
        let mut warnings = Vec::new();
        let mut diff = base_args();
        diff.diff_files = vec!["src/lib.rs".to_string()];
        let (config, _) = resolve_config(diff, &source, &mut warnings, NOW).unwrap();
        assert_eq!(
            config.targets,
            FileTargets::Diff(vec!["src/lib.rs".to_string()])
        );

        let (config, _) = resolve_config(base_args(), &source, &mut warnings, NOW).unwrap();
        assert_eq!(config.targets, FileTargets::All);
    }

    #[test]
    fn test_resolve_config_with_an_empty_file_list_gives_cards() {
        let source = MockGitSource::ok(None);
        let args = HeatmapArgs {
            files: Some(Vec::new()),
            ..base_args()
        };

        let (config, _) = resolve_config(args, &source, &mut Vec::new(), NOW).unwrap();

        assert_eq!(config.targets, FileTargets::Cards(Vec::new()));
    }

    /// When `--since` is set, it wins regardless of preset/last_n.
    #[test]
    fn test_resolve_config_since_takes_precedence() {
        let source = MockGitSource::ok(Some(999_999));
        let mut args = base_args();
        args.since = Some(1_700_000_000);
        args.window_preset = Some("sprint".to_string());
        args.last_n = Some(100);
        let mut warnings = Vec::new();

        let (config, _window) = resolve_config(args, &source, &mut warnings, NOW).unwrap();

        assert_eq!(config.since, Some(1_700_000_000));
        // Multiple flags → warning emitted
        assert!(!warnings.is_empty());
    }

    /// When no window flags are set, dual-mode default is applied.
    #[test]
    fn test_resolve_config_dual_default() {
        let source = MockGitSource::ok(Some(1_680_000_000));
        let args = base_args();
        let mut warnings = Vec::new();

        let (config, window) = resolve_config(args, &source, &mut warnings, NOW).unwrap();

        assert!(config.since.is_some());
        assert!(window.dual_mode);
        assert!(window.dual_time_since.is_some());
        assert!(window.dual_count_since.is_some());
    }

    /// When `fetch_commit_count_since` returns `Ok(None)` (repo has fewer than N
    /// commits), `resolve_config` must emit a warning and leave `config.since` as
    /// `None` (analyze all history). The function must not return `Err`.
    #[test]
    fn test_resolve_config_last_n_ok_none_degrades_to_all_history() {
        let source = MockGitSource::ok(None); // Ok(None): fewer commits than requested
        let mut args = base_args();
        args.last_n = Some(50);
        let mut warnings = Vec::new();

        let (config, _window) = resolve_config(args, &source, &mut warnings, NOW).unwrap();

        assert!(
            config.since.is_none(),
            "expected since=None (all history) when repo has fewer than 50 commits, got {:?}",
            config.since
        );
        assert!(
            !warnings.is_empty(),
            "expected a warning about fewer commits, got none"
        );
        assert!(
            warnings.iter().any(|w| w.contains("fewer than 50 commits")),
            "warning must mention 'fewer than 50 commits', got: {:?}",
            warnings
        );
    }

    /// When a known preset is supplied, `config.since` is set to the expected epoch.
    ///
    /// NOW = 1_704_067_200 (2024-01-01). "sprint" = NOW − 14 × 86400 = 1_702_857_600.
    #[test]
    fn test_resolve_config_known_preset_resolves_epoch() {
        let source = MockGitSource::ok(None); // fetch_commit_count_since not called in preset branch
        let mut args = base_args();
        args.window_preset = Some("sprint".to_string());
        let mut warnings = Vec::new();

        let (config, window) = resolve_config(args, &source, &mut warnings, NOW).unwrap();

        let expected_since = NOW - 14 * 86400; // 1_702_857_600
        assert_eq!(
            config.since,
            Some(expected_since),
            "expected config.since={expected_since} for 'sprint' preset, got {:?}",
            config.since
        );
        assert_eq!(
            window.window_preset.as_deref(),
            Some("sprint"),
            "preset must be preserved in ResolvedWindow for display logic"
        );
        assert!(
            warnings.is_empty(),
            "expected no warnings for a known preset, got: {:?}",
            warnings
        );
    }

    #[test]
    fn test_resolve_config_unknown_preset_returns_error() {
        let source = MockGitSource::ok(None);
        let mut args = base_args();
        args.window_preset = Some("biweekly".to_string());
        let mut warnings = Vec::new();

        let result = resolve_config(args, &source, &mut warnings, NOW);
        assert_eq!(
            result.err().map(|err| err.to_string()).as_deref(),
            Some("--window must be one of sprint, month, quarter, half, year, all; got: biweekly")
        );
        assert!(warnings.is_empty());
    }
}
