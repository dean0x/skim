//! TypeScript compiler output compression (#51)
//!
//! Two-tier parser for `tsc` output:
//!
//! - **Tier 1 (regex on stdout):** Parse tsc error format
//!   `file(line,col): error TSxxxx: message` or `error TSxxxx: message` from
//!   stdout, where tsc writes its errors.
//!
//! - **Tier 2 (passthrough):** Return raw output when nothing can be parsed.

use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use super::run_parsed_command;
use crate::output::ParseResult;
use crate::output::canonical::{BuildResult, ReportsFailure};
use crate::runner::CommandOutput;

// ============================================================================
// Public entry point
// ============================================================================

/// Run `tsc` with output compression.
///
/// tsc writes errors to stdout in its standard format. No flag injection
/// is needed (unlike cargo).
pub(crate) fn run(
    args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    run_parsed_command(
        "tsc",
        args,
        &[],
        "npm install -g typescript",
        show_stats,
        rec,
        parse_tsc,
    )
}

// ============================================================================
// Two-tier parser
// ============================================================================

/// Parse tsc output through two degradation tiers.
pub(crate) fn parse_tsc(output: &CommandOutput) -> ParseResult<BuildResult> {
    // Tier 1: Regex on stdout
    if let Some(result) = parse_errors(&output.stdout) {
        return ParseResult::Full(result);
    }

    // If both stdout and stderr are empty/whitespace, reflect the exit code.
    // exit_code == Some(0) → success; None (signal-killed) → failure.
    if output.stdout.trim().is_empty() && output.stderr.trim().is_empty() {
        let success = output.exit_code == Some(0);
        let result = BuildResult::new(success, 0, 0, None, vec![]);
        return ParseResult::Full(result);
    }

    // Tier 2: Passthrough
    ParseResult::Passthrough(crate::cmd::combine_output(output).into_owned())
}

/// Compiled tsc error line pattern: `file(line,col): error TSxxxx: message`.
/// An error about the configuration or a missing file has no position.
static TSC_ERROR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(.+)\((\d+),\d+\): )?error (TS\d+): (.+)$").expect("valid regex")
});

/// Parse tsc errors with the regex. Returns `None` if no line is an error.
///
/// The summary is complete if each line is an error, an indented detail of the
/// error above it, or blank.
fn parse_errors(text: &str) -> Option<BuildResult> {
    let mut error_messages: Vec<String> = Vec::new();
    let mut complete = true;

    for line in text.lines() {
        if let Some(caps) = TSC_ERROR_RE.captures(line) {
            let position = match (caps.get(1), caps.get(2)) {
                (Some(file), Some(line)) => format!(" ({}:{})", file.as_str(), line.as_str()),
                _ => String::new(),
            };
            error_messages.push(format!("{}: {}{position}", &caps[3], &caps[4]));
        } else if !line.trim().is_empty() {
            complete &= line.starts_with("  ") && !error_messages.is_empty();
        }
    }

    if error_messages.is_empty() {
        return None;
    }
    Some(
        BuildResult::new(false, 0, error_messages.len(), None, error_messages)
            .complete_if(complete),
    )
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::{load_fixture, make_output_full};

    // ========================================================================
    // Tier 1: Regex on stdout
    // ========================================================================

    #[test]
    fn test_tier1_tsc_errors() {
        let stdout = load_fixture("build", "tsc_errors.txt");
        let output = make_output_full(&stdout, "", Some(2));
        let result = parse_tsc(&output);

        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(build_result) = &result {
            assert_eq!(build_result.errors, 3, "expected 3 errors");
            assert!(!build_result.success, "expected failure");
        }
    }

    #[test]
    fn test_tier1_tsc_success() {
        // Empty stdout+stderr means successful compilation
        let output = make_output_full("", "", Some(0));
        let result = parse_tsc(&output);

        assert!(
            result.is_full(),
            "expected Full for empty output, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(build_result) = &result {
            assert!(build_result.success, "expected success");
            assert_eq!(build_result.errors, 0, "expected 0 errors");
        }
    }

    #[test]
    fn test_signal_killed_tsc_is_failure() {
        // exit_code: None means the process was killed by a signal (e.g. SIGKILL).
        // Empty output + None exit code must be treated as failure, not success.
        let output = make_output_full("", "", None);
        let result = parse_tsc(&output);

        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(build_result) = &result {
            assert!(
                !build_result.success,
                "signal-killed process must not be success"
            );
        }
    }

    #[test]
    fn test_tsc_group_by_file() {
        let stdout = load_fixture("build", "tsc_errors.txt");
        let output = make_output_full(&stdout, "", Some(2));
        let result = parse_tsc(&output);

        if let ParseResult::Full(build_result) = &result {
            // Verify errors reference different files
            let src_index_errors: Vec<_> = build_result
                .error_messages
                .iter()
                .filter(|m| m.contains("src/index.ts"))
                .collect();
            let src_utils_errors: Vec<_> = build_result
                .error_messages
                .iter()
                .filter(|m| m.contains("src/utils.ts"))
                .collect();

            assert_eq!(
                src_index_errors.len(),
                2,
                "expected 2 errors from src/index.ts"
            );
            assert_eq!(
                src_utils_errors.len(),
                1,
                "expected 1 error from src/utils.ts"
            );
        } else {
            panic!("expected Full result");
        }
    }

    #[test]
    fn test_tsc_error_without_a_position_is_an_error() {
        let text = "error TS6053: File 'a.ts' not found.\n  \
                    The file is in the program because:\n    Root file specified\n\
                    src/main.ts(5,1): error TS2304: Cannot find name 'x'.\n";
        let result = parse_errors(text).expect("two errors");
        assert_eq!(
            result.error_messages,
            [
                "TS6053: File 'a.ts' not found.",
                "TS2304: Cannot find name 'x'. (src/main.ts:5)",
            ]
        );
        assert!(result.is_complete());
    }

    #[test]
    fn test_tsc_unknown_line_makes_the_summary_incomplete() {
        let error = "src/main.ts(5,1): error TS2304: Cannot find name 'x'.\n";
        for text in [
            format!("{error}Error: Debug Failure.\n"),
            format!("  no error above\n{error}"),
        ] {
            let result = parse_errors(&text).expect("one error");
            assert!(!result.is_complete(), "{text}");
        }
    }

    // ========================================================================
    // Tier 2: Passthrough
    // ========================================================================

    #[test]
    fn test_tier2_passthrough() {
        // Non-tsc output that doesn't match any pattern
        let output = make_output_full("", "some random error text\n", Some(1));
        let result = parse_tsc(&output);

        assert!(
            result.is_passthrough(),
            "expected Passthrough, got {:?}",
            result.tier_name()
        );
    }
}
