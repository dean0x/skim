//! Data structures for the `skim heatmap` subcommand.
//!
//! # Lifecycle
//!
//! ```text
//! CLI args  ──parse_args()──►  HeatmapArgs
//!                                  │
//!                 resolve_diff_files() mutates diff_base/diff_files
//!                                  │
//!                         resolve_config()  (consumes HeatmapArgs)
//!                                  │
//!                     HeatmapConfig (resolved, immutable)
//! ```
//!
//! `HeatmapArgs` is the raw parse output and is mutable until resolution.
//! `HeatmapConfig` is the resolved, immutable form passed to all downstream
//! functions. Three fields from `HeatmapArgs` are consumed during resolution
//! and do NOT appear in `HeatmapConfig`:
//!
//! - `window_preset` — moved into [`ResolvedWindow`]
//! - `last_n` — copied into [`ResolvedWindow`]
//! - `diff_base` — consumed by `resolve_diff_files` via `.take()`
//!
//! No logic, no I/O. Pure data model.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub(crate) use crate::cmd::report_view::Count;

// ============================================================================
// Git history records
// ============================================================================

/// A single file touched in a commit, with line-change counts.
///
/// Both `additions` and `deletions` use `u64` to accommodate large generated
/// files without overflow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileChangeInfo {
    /// Repo-root-relative path of the file.
    pub(crate) path: PathBuf,
    /// Number of lines added.
    pub(crate) additions: u64,
    /// Number of lines deleted.
    pub(crate) deletions: u64,
}

impl FileChangeInfo {
    /// Returns the path as a string slice, using lossy UTF-8 conversion.
    ///
    /// Git paths are always valid UTF-8 in practice, so lossy conversion is
    /// safe and consistent with the rest of the codebase. Returns a `Cow<str>`
    /// to avoid an unnecessary allocation when the path is already valid UTF-8.
    #[must_use]
    #[inline]
    pub(crate) fn path_str(&self) -> std::borrow::Cow<'_, str> {
        self.path.to_string_lossy()
    }
}

/// Metadata extracted from a single git commit.
///
/// Free of git-library types: the values are converted when `git log` output
/// is parsed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CommitInfo {
    /// Full 40-character hex SHA of the commit.
    pub(crate) hash: String,
    /// Unix timestamp of the commit's **author** date (seconds since epoch, UTC).
    pub(crate) timestamp: i64,
    /// Author name (from git `author.name`).
    pub(crate) author: String,
    /// First line of the commit message.
    pub(crate) message: String,
    /// Files touched by this commit.
    pub(crate) changed_files: Vec<FileChangeInfo>,
}

// ============================================================================
// CLI configuration
// ============================================================================

/// Raw CLI parse output for `skim heatmap`.
///
/// Populated by [`super::args::parse_args`] from the raw `&[String]` argv slice.
/// Fields represent CLI input with only flag-level defaults.
///
/// After `parse_args` returns:
/// 1. `resolve_diff_files` borrows `&mut HeatmapArgs` to fill `diff_files` from a
///    three-dot diff when `diff_base` is set.
/// 2. [`super::window::resolve_config`] consumes this struct by value, applies
///    presets and dual-window logic, and produces the immutable [`HeatmapConfig`].
#[derive(Debug)]
pub(crate) struct HeatmapArgs {
    /// Epoch seconds — only analyze commits since this timestamp.
    pub(crate) since: Option<u64>,
    /// Scope analysis to files under this path.
    pub(crate) path: Option<String>,
    /// Emit JSON output instead of text.
    pub(crate) format_json: bool,
    /// The `--top` value (20 when not given; see `top_explicit`).
    pub(crate) top_n: usize,
    /// Skip default exclude patterns.
    pub(crate) no_exclude: bool,
    /// Keep doc files and non-code folders in hotspots, fix risk, modules
    /// and insights (`--include-docs`).
    pub(crate) include_docs: bool,
    /// Additional glob patterns to exclude.
    pub(crate) extra_excludes: Vec<globset::Glob>,
    /// Coupling confidence threshold (default 0.5).
    pub(crate) coupling_threshold: f64,
    /// Fix-after-touch proximity window in commits (default 5).
    pub(crate) fix_window: usize,
    /// Enable debug output.
    pub(crate) debug: bool,
    /// Named window preset (e.g., "sprint", "quarter").
    ///
    /// Consumed by `resolve_config` — moved into [`ResolvedWindow`].
    pub(crate) window_preset: Option<String>,
    /// Limit analysis to last N commits.
    ///
    /// Consumed by `resolve_config` — copied into [`ResolvedWindow`].
    pub(crate) last_n: Option<usize>,
    /// Positional file arguments, or `None` if the caller gave none.
    /// A present list selects cards even if it has no targets.
    pub(crate) files: Option<Vec<CardArg>>,
    /// Every argument as typed, for the command that a card error prints.
    /// Empty when the cards come from a repository other than the cwd one:
    /// the error then has no command.
    pub(crate) typed: Vec<String>,
    /// Base branch/ref for `--diff` three-dot diff.
    ///
    /// Consumed by `resolve_diff_files` via `.take()`.
    pub(crate) diff_base: Option<String>,
    /// The files that `--diff` names, repo-relative as git reports them.
    /// Set by `resolve_diff_files`; they scope the default view.
    pub(crate) diff_files: Vec<String>,
    /// True when `--top` was explicitly passed (vs. implied by file targeting).
    pub(crate) top_explicit: bool,
    /// Show only threshold-filtered one-liner insights.
    pub(crate) insights: bool,
    /// Show a repository map instead of the ranked view.
    pub(super) map: bool,
    /// Explicit token budget for the map.
    pub(super) tokens: Option<usize>,
    /// The one section that `--detail` names, if given.
    pub(crate) detail: Option<DetailSection>,
}

impl Default for HeatmapArgs {
    fn default() -> Self {
        Self {
            since: None,
            path: None,
            format_json: false,
            top_n: 20,
            no_exclude: false,
            include_docs: false,
            extra_excludes: Vec::new(),
            coupling_threshold: 0.5,
            fix_window: 5,
            debug: false,
            window_preset: None,
            last_n: None,
            files: None,
            typed: Vec::new(),
            diff_base: None,
            diff_files: Vec::new(),
            top_explicit: false,
            insights: false,
            detail: None,
            map: false,
            tokens: None,
        }
    }
}

/// One explicit file argument and its path for repository lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CardArg {
    /// Zero-based position among file arguments. Flags do not count.
    pub(crate) index: usize,
    /// The original argument, exactly as the caller gave it.
    pub(crate) typed: String,
    /// Starts equal to `typed`. Repository lookup and normalization can change it.
    pub(crate) path: String,
}

impl CardArg {
    /// Assign indices in file argument order.
    pub(super) fn list(typed: impl IntoIterator<Item = String>) -> Vec<Self> {
        typed
            .into_iter()
            .enumerate()
            .map(|(index, typed)| Self {
                index,
                path: typed.clone(),
                typed,
            })
            .collect()
    }
}

/// A section of the heatmap view that `--detail` can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DetailSection {
    Hotspots,
    Coupling,
    FixRisk,
    Modules,
    BusFactor,
}

impl DetailSection {
    /// Every section, in display order.
    pub(crate) const ALL: [Self; 5] = [
        Self::Hotspots,
        Self::Coupling,
        Self::FixRisk,
        Self::Modules,
        Self::BusFactor,
    ];

    /// The name of the section on the command line.
    #[must_use]
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Hotspots => "hotspots",
            Self::Coupling => "coupling",
            Self::FixRisk => "fix-risk",
            Self::Modules => "modules",
            Self::BusFactor => "bus-factor",
        }
    }

    /// The section whose command-line name is `name`, if one has it.
    #[must_use]
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }
}

/// Resolved, immutable configuration for the `skim heatmap` pipeline.
///
/// Produced by [`super::window::resolve_config`] from [`HeatmapArgs`]. The three
/// fields that are "consumed" during resolution (`window_preset`, `last_n`,
/// `diff_base`) are intentionally absent here — they live in [`ResolvedWindow`]
/// or are handled before resolution completes.
///
/// This type does not implement `Clone` or `Default` to enforce the invariant
/// that it can only be constructed through `resolve_config` (the type-state
/// transition), not by arbitrary callers.
#[derive(Debug)]
pub(crate) struct HeatmapConfig {
    /// Resolved epoch seconds — only analyze commits since this timestamp.
    /// Set by preset, `--last`, `--since`, or dual-default resolution.
    pub(crate) since: Option<u64>,
    /// Scope analysis to files under this path (passed through from args).
    pub(crate) path: Option<String>,
    /// Emit JSON output instead of text.
    pub(crate) format_json: bool,
    /// The `--top` value (20 when not given). The ranked view reads it only
    /// when `top_explicit` is set; without `--top`, each list has its own
    /// default cap (see `view.rs`).
    pub(crate) top_n: usize,
    /// Skip default exclude patterns.
    pub(crate) no_exclude: bool,
    /// Keep doc files and non-code folders in hotspots, fix risk, modules
    /// and insights (`--include-docs`).
    pub(crate) include_docs: bool,
    /// Additional glob patterns to exclude.
    pub(crate) extra_excludes: Vec<globset::Glob>,
    /// Coupling confidence threshold (default 0.5).
    pub(crate) coupling_threshold: f64,
    /// Fix-after-touch proximity window in commits (default 5).
    pub(crate) fix_window: usize,
    /// Enable debug output.
    pub(crate) debug: bool,
    /// The file targets of the run, by source.
    pub(crate) targets: FileTargets,
    /// True when `--top` was explicitly passed (vs. implied by file targeting).
    pub(crate) top_explicit: bool,
    /// Show only threshold-filtered one-liner insights.
    pub(crate) insights: bool,
    /// The one section that `--detail` names, if given.
    pub(crate) detail: Option<DetailSection>,
    /// The map token budget, or `None` for other views.
    pub(super) map: Option<usize>,
}

/// The file targets of a run. The source decides the view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileTargets {
    /// No file targets: the full view.
    All,
    /// The files that `--diff` names: the default view, scoped to them.
    Diff(Vec<String>),
    /// Positional file arguments, as repo-relative paths: one card each.
    Cards(Vec<String>),
}

/// Resolved window metadata produced by [`super::window::resolve_config`].
///
/// Separates derived window state from raw CLI input (`HeatmapArgs`), so
/// `HeatmapArgs` remains a pure user-input struct and window metadata is
/// never confused with CLI flags.
///
/// The effective `since` epoch is NOT stored here — it lives exclusively in
/// [`HeatmapConfig::since`]. This eliminates the previously-redundant
/// `ResolvedWindow::since` field whose invariant ("always identical to
/// `HeatmapConfig::since`") could not be enforced by the type system. Callers
/// that need the epoch for display pass it explicitly via [`super::window::build_window_info`].
#[derive(Debug, Clone)]
pub(crate) struct ResolvedWindow {
    /// True when using dual default windowing (no explicit flag was set).
    pub(crate) dual_mode: bool,
    /// Epoch of the 90-day time window (populated in dual mode only).
    pub(crate) dual_time_since: Option<u64>,
    /// Epoch of the 200-commit window (populated in dual mode only).
    pub(crate) dual_count_since: Option<u64>,
    /// Named window preset string (e.g. "sprint"), if one was used.
    pub(crate) window_preset: Option<String>,
    /// Last-N commit count, if `--last` was used.
    pub(crate) last_n: Option<usize>,
}

// ============================================================================
// Heatmap output
// ============================================================================

/// The computed metrics of one `skim heatmap` run, before the view.
///
/// The outputs never serialize it directly: the ranked view (`view.rs`)
/// and the insight engine give the text and the JSON shapes.
#[derive(Debug, Clone)]
pub(crate) struct HeatmapResult {
    pub(crate) generated_at: String,
    /// The repository root as git gives it. The outputs show only its name.
    pub(crate) repository: String,
    pub(crate) window: WindowInfo,
    pub(crate) files: Vec<FileMetrics>,
    /// History paths with no regular file at HEAD, before file scope.
    pub(crate) not_at_head: usize,
    pub(crate) modules: Vec<ModuleHealth>,
    pub(crate) coupling_graph: Vec<CouplingEdge>,
    pub(crate) excluded_patterns: Vec<String>,
    pub(crate) warnings: Vec<String>,
    /// Files targeted by `--diff` or positional args (present only when
    /// scoped), in the path form of the history.
    pub(crate) file_targets: Option<Vec<String>>,
    /// Fix commits in the window after exclusion: the numerator of the
    /// fix-risk base rate. The ranked view reads it; JSON v2 gives the rate.
    pub(crate) fix_commits_total: usize,
    /// Distinct author names in the window after exclusion, for the
    /// bus-factor gate. The ranked view reads it.
    pub(crate) window_authors: usize,
}

/// Information about the analysis window.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct WindowInfo {
    pub(crate) mode: String,
    pub(crate) since: String,
    pub(crate) until: String,
    pub(crate) commits_analyzed: usize,
    pub(crate) effective_strategy: Option<String>,
}

/// Risk and coupling metrics for a single file.
#[derive(Debug, Clone)]
pub(crate) struct FileMetrics {
    pub(crate) path: String,
    pub(crate) churn: ChurnMetrics,
    /// Text lines at HEAD, or zero when no count is available.
    pub(crate) lines: u64,
    pub(crate) stability_score: u8,
    pub(crate) authors: AuthorMetrics,
    pub(crate) fix_risk: FixRiskMetrics,
    pub(crate) blast_radius: Vec<CouplingEntry>,
}

impl FileMetrics {
    #[must_use]
    pub(crate) fn score(&self) -> u64 {
        (self.churn.commits as u64).saturating_mul(self.lines)
    }
}

/// Churn metrics for a file.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ChurnMetrics {
    /// Number of commits touching this file.
    pub(crate) commits: usize,
    /// Ratio of this file's commits to total commits (0.0–1.0).
    pub(crate) rate: f64,
}

/// Author diversity metrics for a file.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct AuthorMetrics {
    /// Unique author count (authors with >5% of commits).
    pub(crate) count: usize,
    /// Percentage of commits by the top author (0.0–100.0).
    pub(crate) top_author_pct: f64,
    /// True when a single author holds >80% of commits.
    pub(crate) single_owner_risk: bool,
}

/// Fix-after-touch risk metrics for a file.
///
/// The rates are raw: they are filled for every file, also below the file
/// support minimum.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct FixRiskMetrics {
    /// Percentage of commits with fix keywords.
    pub(crate) keyword_pct: f64,
    /// Percentage of commits followed by a later fix within the window.
    pub(crate) proximity_pct: f64,
    /// Union of keyword and proximity signals.
    pub(crate) combined_pct: f64,
    /// Number of fix commits that touch this file.
    pub(crate) fix_commits: usize,
    /// True when the file has fewer commits than the file support minimum (5).
    pub(crate) insufficient_data: bool,
}

impl Default for FixRiskMetrics {
    fn default() -> Self {
        Self {
            keyword_pct: 0.0,
            proximity_pct: 0.0,
            combined_pct: 0.0,
            fix_commits: 0,
            // Default to `true` so callers that skip the lookup (no history) are
            // marked as having insufficient data rather than misleadingly showing
            // zero-risk metrics.
            insufficient_data: true,
        }
    }
}

/// A coupling entry in a file's blast radius.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CouplingEntry {
    #[serde(serialize_with = "super::card::serialize_path")]
    pub(crate) path: String,
    /// Confidence score (0.0–1.0).
    pub(crate) confidence: f64,
    /// Number of commits where both files changed together.
    pub(crate) support: usize,
}

/// A directed coupling edge in the global graph.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CouplingEdge {
    #[serde(serialize_with = "super::card::serialize_path")]
    pub(crate) a: String,
    #[serde(serialize_with = "super::card::serialize_path")]
    pub(crate) b: String,
    pub(crate) confidence: f64,
    pub(crate) support: usize,
}

/// Encapsulation health for a module directory.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ModuleHealth {
    #[serde(serialize_with = "super::card::serialize_path")]
    pub(crate) path: String,
    /// Percentage of `total_commits` touching only this module, where tests,
    /// non-code files and package files of another module do not count
    /// (0.0–100.0).
    pub(crate) encapsulation_pct: f64,
    pub(crate) files_count: usize,
    /// Commits that change more of this module than its package file.
    pub(crate) total_commits: usize,
    pub(crate) cross_boundary_commits: usize,
}

// ============================================================================
// Insights types
// ============================================================================

/// Insight severity level for threshold-filtered findings.
///
/// Ord is derived so Critical < Warning (sorts critical first when ascending).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) enum Severity {
    /// Highest severity — file meets critical threshold.
    Critical,
    /// Moderate severity — file meets warning threshold.
    Warning,
}

/// Category of a threshold-filtered finding.
///
/// Using an enum (instead of `String`) gives compile-time exhaustiveness and
/// eliminates `.to_string()` allocations at each insight push. Ord is derived
/// so the insight rank order can break its last ties on the category.
/// Serialized as kebab-case so JSON output matches the documented schema
/// (`"fix-risk"`, `"bus-factor"`, etc.).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum InsightCategory {
    Stability,
    FixRisk,
    BusFactor,
    Coupling,
    Encapsulation,
}

/// A single threshold-filtered finding.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Insight {
    pub(crate) severity: Severity,
    pub(crate) category: InsightCategory,
    #[serde(skip)]
    pub(crate) file: String,
    #[serde(rename = "file")]
    pub(crate) shown_file: String,
    pub(crate) message: String,
    pub(crate) metric_value: f64,
    /// Commits behind the finding: commits of the file or the module, or the
    /// shared commits of a coupled pair.
    pub(crate) support: usize,
    /// How bad the finding is, `0.0..=1.0`, for the rank order: stability
    /// `(100 - score) / 100`, fix risk the Wilson lower bound of the fix
    /// rate, bus factor the top-author share, coupling the confidence,
    /// encapsulation `(100 - pct) / 100`.
    pub(crate) score: f64,
}

/// True when `n` is zero (a serde `skip_serializing_if` predicate).
#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// The [`Count`] of the insights list, for insights JSON `counts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct InsightCounts {
    pub(crate) insights: Count,
    /// Findings left out because their file or module is not product code
    /// (absent at zero; see `--include-docs`).
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) left_out: usize,
}

/// The `--insights` result: the shown findings in rank order, their count,
/// the files and modules of the shown findings, and the run warnings.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct InsightsResult {
    pub(crate) version: u8,
    /// The repository name, the same as the text header (never the path).
    pub(crate) repository: String,
    pub(crate) window: WindowInfo,
    pub(crate) counts: InsightCounts,
    pub(crate) insights: Vec<Insight>,
    pub(crate) top_files: Vec<CompactFileEntry>,
    pub(crate) flagged_modules: Vec<CompactModuleEntry>,
    /// Every warning of the run: the same list as the default JSON
    /// `warnings`.
    pub(crate) warnings: Vec<String>,
}

/// Condensed file entry for [`InsightsResult`].
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CompactFileEntry {
    #[serde(serialize_with = "super::card::serialize_path")]
    pub(crate) path: String,
    pub(crate) stability: u8,
    pub(crate) churn_commits: usize,
    pub(crate) fix_risk_pct: f64,
    pub(crate) bus_factor_risk: bool,
}

/// Flagged module entry for [`InsightsResult`].
#[derive(Debug, Clone, Serialize)]
pub(crate) struct CompactModuleEntry {
    #[serde(serialize_with = "super::card::serialize_path")]
    pub(crate) path: String,
    pub(crate) encapsulation_pct: f64,
    pub(crate) cross_boundary: usize,
}
