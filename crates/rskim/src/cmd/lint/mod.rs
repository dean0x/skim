//! Lint handler — dispatches to linter parsers (#104, #116, #118, #133)
//!
//! Called via flat dispatch: `skim <linter> [args...]`. Supported linters:
//! `biome`, `black`, `dprint`, `eslint`, `gofmt`, `golangci-lint`, `mypy`,
//! `oxlint`, `prettier`, `rubocop`, `ruff`, `rustfmt`, `swiftlint`.

pub(crate) mod biome;
pub(crate) mod black;
pub(crate) mod dprint;
pub(crate) mod eslint;
pub(crate) mod gofmt;
pub(crate) mod golangci;
pub(crate) mod mypy;
pub(crate) mod oxlint;
pub(crate) mod prettier;
pub(crate) mod rubocop;
pub(crate) mod ruff;
pub(crate) mod rustfmt;
pub(crate) mod swiftlint;

use std::collections::BTreeMap;
use std::process::ExitCode;

use super::execution::{adds_json_format, own_failure_text, raw_unless_failure_is_shown};
use super::{RunContext, ToolRunConfig, extract_show_stats, run_tool};
use crate::output::ParseResult;
use crate::output::canonical::{LintGroup, LintIssue, LintResult, LintSeverity};
use crate::runner::CommandOutput;

/// Run a linter through the shared pipeline. A lint result with no issues
/// cannot explain a failed run, so the tool's diagnostics replace it.
fn run_linter(
    config: ToolRunConfig<'_>,
    args: &[String],
    ctx: &RunContext,
    prepare_args: impl Fn(&mut Vec<String>),
    parse: impl FnOnce(&CommandOutput) -> ParseResult<LintResult>,
) -> anyhow::Result<ExitCode> {
    let mut prepared = args.to_vec();
    prepare_args(&mut prepared);
    let json_added = adds_json_format(args, &prepared);
    let config = ToolRunConfig {
        // The reader did not ask for this JSON, so it never replaces the summary.
        skip_net_savings_guard: config.skip_net_savings_guard || json_added,
        ..config
    };
    run_tool(config, args, ctx, prepare_args, |output| {
        raw_unless_failure_is_shown(parse(output), output.exit_code != Some(0), || {
            own_failure_text(output, json_added)
        })
    })
}

/// Known linters that the lint handler can dispatch to.
pub(crate) const KNOWN_LINTERS: &[&str] = &[
    "biome",
    "black",
    "dprint",
    "eslint",
    "gofmt",
    "golangci-lint",
    "mypy",
    "oxlint",
    "prettier",
    "rubocop",
    "ruff",
    "rustfmt",
    "swiftlint",
];

/// Leave unparsed subcommands and subcommands after leading flags intact.
/// Stop at `--`: a name after it can be a path rather than a subcommand.
pub(crate) fn needs_raw_subcommand(
    args: &[impl AsRef<str>],
    parsed: &[&str],
    unparsed: &[&str],
) -> bool {
    let Some((first, rest)) = args.split_first() else {
        return false;
    };
    let first = first.as_ref();
    if !first.starts_with('-') {
        // `skim ruff src` is short for `ruff check src`. A word that is neither
        // a parsed subcommand nor a path is a subcommand that skim does not know.
        let is_path = first.contains(['/', '.', '*']) || std::path::Path::new(first).exists();
        return unparsed.contains(&first) || !(parsed.contains(&first) || is_path);
    }
    first != "--"
        && rest
            .iter()
            .map(AsRef::as_ref)
            .take_while(|&arg| arg != "--")
            .any(|arg| parsed.contains(&arg) || unparsed.contains(&arg))
}

/// Run the typed command when it selects none of the `modes` that have a
/// parser. Without a mode flag a formatter writes files or prints source text.
fn raw_without_mode(
    program: &str,
    args: &[String],
    modes: &[&str],
) -> Option<anyhow::Result<ExitCode>> {
    let typed = args.iter().any(|arg| arg != "--json");
    (typed && !super::user_has_flag(args, modes))
        .then(|| super::run_raw_passthrough(program, args, &[]))
}

/// Entry point for `skim <linter> [args...]` (lint handler).
///
/// If no linter is specified or `--help` / `-h` is passed, prints usage
/// and exits. Otherwise dispatches to the linter-specific handler.
pub(crate) fn run(
    args: &[String],
    analytics: &crate::analytics::AnalyticsConfig,
) -> anyhow::Result<ExitCode> {
    if args.is_empty() || crate::cmd::wants_skim_help(args) {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }

    let (filtered_args, show_stats) = extract_show_stats(args);

    let (filtered_args, json_output) = super::extract_json_flag(&filtered_args);

    let Some((linter_name, linter_args)) = filtered_args.split_first() else {
        print_help();
        return Ok(ExitCode::SUCCESS);
    };

    let ctx = super::RunContext {
        show_stats,
        json_output,
        analytics_enabled: analytics.enabled,
        session_id: analytics.session_id.clone(),
    };

    match linter_name.as_str() {
        "biome" => biome::run(linter_args, &ctx),
        "black" => black::run(linter_args, &ctx),
        "dprint" => dprint::run(linter_args, &ctx),
        "eslint" => eslint::run(linter_args, &ctx),
        "gofmt" => gofmt::run(linter_args, &ctx),
        "golangci-lint" => golangci::run(linter_args, &ctx),
        "mypy" => mypy::run(linter_args, &ctx),
        "oxlint" => oxlint::run(linter_args, &ctx),
        "prettier" => prettier::run(linter_args, &ctx),
        "rubocop" => rubocop::run(linter_args, &ctx),
        "ruff" => ruff::run(linter_args, &ctx),
        "rustfmt" => rustfmt::run(linter_args, &ctx),
        "swiftlint" => swiftlint::run(linter_args, &ctx),
        linter => {
            let safe_linter = crate::cmd::sanitize_for_display(linter);
            eprintln!(
                "skim: unknown linter '{safe_linter}'\n\
                 Available linters: {}\n\
                 Run 'skim <linter> --help' for usage information",
                KNOWN_LINTERS.join(", ")
            );
            Ok(ExitCode::FAILURE)
        }
    }
}

fn print_help() {
    println!("skim <linter> [args...]");
    println!();
    println!("  Run linters and parse the output for AI context windows.");
    println!();
    println!("Available linters:");
    for linter in KNOWN_LINTERS {
        println!("  {linter}");
    }
    println!();
    println!("Flags:");
    println!("  --json          Emit structured JSON output");
    println!("  --show-stats    Show token statistics");
    println!();
    println!("Examples:");
    println!("  skim biome check .        Run biome check");
    println!("  skim black src/           Run black --check");
    println!("  skim dprint check .       Run dprint check");
    println!("  skim eslint .             Run eslint");
    println!("  skim gofmt ./...          Run gofmt -l");
    println!("  skim golangci-lint run ./...   Run golangci-lint");
    println!("  skim mypy src/            Run mypy");
    println!("  skim oxlint src/          Run oxlint");
    println!("  skim prettier .           Run prettier --check");
    println!("  skim ruff check .         Run ruff check");
    println!("  skim rustfmt src/         Run rustfmt --check");
    println!("  eslint . 2>&1 | skim eslint  Pipe eslint output");
}

/// Re-export the shared `combine_output` under the name callers expect.
pub(crate) use super::combine_output as combine_stdout_stderr;

/// Group individual lint issues by rule into a `LintResult`.
///
/// Uses `BTreeMap` for deterministic ordering of rule groups.
pub(crate) fn group_issues(tool: &str, issues: Vec<LintIssue>) -> LintResult {
    let mut groups: BTreeMap<String, LintGroup> = BTreeMap::new();
    let mut errors = 0usize;
    let mut warnings = 0usize;
    for issue in issues {
        match issue.severity {
            LintSeverity::Error => errors += 1,
            LintSeverity::Warning => warnings += 1,
            LintSeverity::Info => {}
        }
        let location = format!("{}:{}", issue.file, issue.line);
        let group = groups
            .entry(issue.rule.clone())
            .or_insert_with(|| LintGroup {
                rule: issue.rule,
                count: 0,
                severity: issue.severity,
                locations: Vec::new(),
            });
        group.count += 1;
        group.locations.push(location);
    }
    LintResult::new(
        tool.to_string(),
        errors,
        warnings,
        groups.into_values().collect(),
    )
}

// ============================================================================
// Shared test helpers
// ============================================================================

/// Shared fixture loader for lint parser unit tests.
///
/// Delegates to `test_utils::load_fixture` with the `"lint"` subdir
/// pre-applied, consistent with the pattern used by `gh::test_helpers`.
#[cfg(test)]
pub(crate) fn load_lint_fixture(name: &str) -> String {
    crate::cmd::test_utils::load_fixture("lint", name)
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;
    use crate::cmd::test_utils::{make_output, make_output_full};
    use crate::output::canonical::{LintIssue, LintSeverity};

    #[test]
    fn test_group_issues_info_severity_not_counted() {
        let issues = vec![
            LintIssue {
                file: "a.ts".to_string(),
                line: 1,
                rule: "info-rule".to_string(),
                message: "informational".to_string(),
                severity: LintSeverity::Info,
            },
            LintIssue {
                file: "a.ts".to_string(),
                line: 2,
                rule: "err-rule".to_string(),
                message: "real error".to_string(),
                severity: LintSeverity::Error,
            },
        ];
        let result = group_issues("test", issues);
        assert_eq!(result.errors, 1);
        assert_eq!(result.warnings, 0);
        // Info issue is grouped but not counted as error or warning
        assert_eq!(result.groups.len(), 2);
    }

    #[test]
    fn test_group_issues_empty() {
        let result = group_issues("test", vec![]);
        assert_eq!(result.errors, 0);
        assert_eq!(result.warnings, 0);
        assert!(result.groups.is_empty());
        assert!(result.as_ref().contains(" OK"));
    }

    #[test]
    fn test_combine_stdout_stderr_empty_stderr() {
        let output = make_output("hello world");
        let combined = combine_stdout_stderr(&output);
        assert_eq!(&*combined, "hello world");
        // When stderr is empty, should borrow (Cow::Borrowed)
        assert!(matches!(combined, Cow::Borrowed(_)));
    }

    #[test]
    fn test_combine_stdout_stderr_with_stderr() {
        let output = make_output_full("out", "err", Some(1));
        let combined = combine_stdout_stderr(&output);
        assert_eq!(&*combined, "out\nerr");
        // When stderr is non-empty, should own (Cow::Owned)
        assert!(matches!(combined, Cow::Owned(_)));
    }

    #[test]
    fn test_combine_stdout_stderr_both_empty() {
        let output = make_output("");
        let combined = combine_stdout_stderr(&output);
        assert_eq!(&*combined, "");
        assert!(matches!(combined, Cow::Borrowed(_)));
    }

    // ========================================================================
    // architecture-12: KNOWN_LINTERS drift guards
    // ========================================================================

    /// Every entry in `KNOWN_LINTERS` must also be registered in
    /// `KNOWN_SUBCOMMANDS` (cmd/registry.rs).  A linter name absent from
    /// `KNOWN_SUBCOMMANDS` would route to the generic passthrough at runtime —
    /// failing with "No such file or directory" — rather than reaching the lint
    /// handler.  This guard catches the drift at compile/test time.
    #[test]
    fn test_known_linters_are_subset_of_known_subcommands() {
        for &linter in KNOWN_LINTERS {
            assert!(
                crate::cmd::is_known_subcommand(linter),
                "KNOWN_LINTERS entry '{linter}' is not in KNOWN_SUBCOMMANDS — \
                 add it to cmd/registry.rs so dispatch routes to the lint handler"
            );
        }
    }

    /// The `lint::run` dispatch match arms must stay in sync with
    /// `KNOWN_LINTERS`.  Adding a linter to only one of the two causes silent
    /// routing failures.  Update `LINT_DISPATCH_KEYS` below every time a new
    /// linter is added or removed.
    #[test]
    fn test_lint_dispatch_keys_equal_known_linters() {
        // Mirror of the match arms in `lint::run`. Keep this list sorted.
        let dispatch_keys = &[
            "biome",
            "black",
            "dprint",
            "eslint",
            "gofmt",
            "golangci-lint",
            "mypy",
            "oxlint",
            "prettier",
            "rubocop",
            "ruff",
            "rustfmt",
            "swiftlint",
        ];
        let mut sorted_dispatch = dispatch_keys.to_vec();
        let mut sorted_known = KNOWN_LINTERS.to_vec();
        sorted_dispatch.sort_unstable();
        sorted_known.sort_unstable();
        assert_eq!(
            sorted_dispatch, sorted_known,
            "lint::run dispatch keys and KNOWN_LINTERS are out of sync — \
             add the new linter to both the match statement and KNOWN_LINTERS"
        );
    }
}
