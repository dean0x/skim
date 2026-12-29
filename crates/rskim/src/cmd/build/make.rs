//! GNU Make build output compression (#167)
//!
//! Three-tier parser for `make` output:
//!
//! - **Tier 1 (regex on combined):** Parse GCC/Clang diagnostics
//!   (`file:line:col: error|warning|note: message`), make failure lines
//!   (`make: *** [target] Error N`), and linker errors from combined
//!   stdout+stderr.
//!
//! - **Tier 2 (noise-stripped):** Strip compiler/linker invocation lines,
//!   directory-change messages, CMake progress indicators, and BSD make
//!   markers, returning remaining lines.
//!
//! - **Tier 3 (passthrough):** Return raw output when no make patterns detected.
//!
//! # Why regex, not JSON
//!
//! GNU make has no native JSON or structured output mode. Introspection
//! modes (`-p`, `-d`, `-n`, `--trace`) all produce unstructured text.
//! Regex on combined stdout+stderr is the best available strategy.

use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use super::{BuildParser, run_parsed_command};
use crate::output::ParseResult;
use crate::output::canonical::{BuildResult, ReportsFailure, WarningChannel};
use crate::output::kept_lines::{Line, lines_of_view};
use crate::runner::CommandOutput;

// ============================================================================
// Public entry point
// ============================================================================

/// Run `make` with output compression.
///
/// make writes diagnostics to both stdout and stderr depending on the compiler
/// invoked. No flag injection is needed.
pub(crate) fn run(
    args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    run_parsed_command(
        "make",
        args,
        &[],
        "install GNU make (apt install make / brew install make)",
        show_stats,
        rec,
        BuildParser::of(if asks_for_the_text(args) {
            the_text_of_make
        } else {
            parse_make
        }),
    )
}

/// Whether the user asks for the commands (`-n`) or the rules (`-p`) and not for a
/// build. Short options can be one word: `-Bn`.
fn asks_for_the_text(args: &[String]) -> bool {
    const LONG: &[&str] = &["--just-print", "--dry-run", "--recon", "--print-data-base"];
    // An option after one of these letters is its value: `-Cnew`, `-fplan.mk`.
    const TAKES_A_VALUE: &[char] = &['C', 'E', 'I', 'W', 'f', 'j', 'l', 'o'];
    args.iter().any(|arg| {
        let short = arg.strip_prefix('-').filter(|name| !name.starts_with('-'));
        LONG.contains(&arg.as_str())
            || short.is_some_and(|letters| {
                let mut own = letters.chars().take_while(|c| !TAKES_A_VALUE.contains(c));
                own.any(|letter| matches!(letter, 'n' | 'p'))
            })
    })
}

fn the_text_of_make(output: &CommandOutput) -> ParseResult<BuildResult> {
    ParseResult::Passthrough(crate::cmd::combine_output(output).into_owned())
}

// ============================================================================
// Regex patterns (compiled once via LazyLock)
// ============================================================================

/// GCC/Clang diagnostic: `file:line:col: (fatal )?error|warning|note: message`
static GCC_DIAGNOSTIC_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(.+):(\d+):(\d+): ((?:fatal )?error|warning|note): (.+)$").expect("valid regex")
});

/// Make failure: `make[N]: *** [target] Error N`, `Stop`, or a missing rule or
/// target (`make: *** No rule to make target 'x'.  Stop.`)
static MAKE_FAILURE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^make(?:\[\d+\])?: \*\*\* (?:\[.+\] (?:Error \d+|Stop)|No .+Stop\.)")
        .expect("valid regex")
});

/// Makefile syntax error: `Makefile:5: *** missing separator.  Stop.`
static MAKEFILE_ERROR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^.+:\d+: \*\*\* .+\. +Stop\.$").expect("valid regex"));

/// Nothing-to-do / up-to-date noop messages
static MAKE_NOOP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^make(?:\[\d+\])?: (?:Nothing to be done for|'.+' is up to date)")
        .expect("valid regex")
});

/// Linker errors (GNU ld and macOS ld)
static LINKER_ERROR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:undefined reference to|cannot find -l|multiple definition of|symbol\(s\) not found|duplicate symbol|library not found for -l|ld: )").expect("valid regex")
});

/// Compiler/linker invocation lines (noise)
static COMPILER_INVOCATION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[\w.\-]+-)?(?:gcc|g\+\+|cc|c\+\+|clang|clang\+\+)\s+").expect("valid regex")
});

/// Directory-change messages, section markers, and archiver lines (noise)
static DIR_NOISE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:make\[\d+\]: (?:Entering|Leaving) directory|--- .+ ---|(?:ar|ranlib|strip)\s+)",
    )
    .expect("valid regex")
});

/// CMake-style progress indicators: `[ 25%] Building ...`
static CMAKE_PROGRESS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\[\s*\d+%\] (?:Building|Linking|Scanning|Generating)").expect("valid regex")
});

/// A line of a build that tells nothing to act on: a folder change, a compiler or
/// archiver command and a CMake progress line. A program that a recipe starts can
/// print each other line.
static BUILD_STEP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:make(?:\[\d+\])?: (?:Entering|Leaving) directory '.*'|",
        r"(?:[\w./-]*/)?(?:[\w.-]+-)?(?:gcc|g\+\+|cc|c\+\+|clang|clang\+\+)",
        r"(?: \S+)* -(?:c|o)(?: \S+)+|",
        r"(?:ar|ranlib) [-\w]+(?: \S+)+|",
        r"\[\s*\d+%\] (?:Building|Linking|Scanning|Generating|Built target) .*)$",
    ))
    .expect("valid regex")
});

/// The view of a run that passed: each line of both streams that is no build step, up
/// to the bound of [`lines_of_view`]. A line of a failure gives `None`: make can ignore
/// the failure of a command.
fn passed_run(output: &CommandOutput) -> Option<BuildResult> {
    if output.exit_code != Some(0) {
        return None;
    }
    let mut steps = false;
    let lines = output.stdout.lines().chain(output.stderr.lines());
    let kept = lines_of_view(lines, |line| {
        if BUILD_STEP_RE.is_match(line) {
            steps = true;
            Line::Known
        } else {
            Line::Unknown
        }
    })?;
    let severity = |line: &str| {
        let found = GCC_DIAGNOSTIC_RE.captures(line)?;
        found.get(4).map(|word| word.as_str().to_string())
    };
    let fails = |line: &String| {
        severity(line).is_some_and(|word| word.ends_with("error"))
            || line.contains(" *** ")
            || LINKER_ERROR_RE.is_match(line)
    };
    if !steps || kept.iter().any(fails) {
        return None;
    }
    let warnings = kept.iter().filter(|line| line.contains(": warning: "));
    let result = BuildResult::new(true, warnings.count(), 0, None, vec![]);
    let result = result.with_warnings(WarningChannel::Detail(kept));
    Some(result.complete_if(true))
}

// ============================================================================
// Three-tier parser
// ============================================================================

/// Parse make output through three degradation tiers.
fn parse_make(output: &CommandOutput) -> ParseResult<BuildResult> {
    // Empty output → reflect exit code (`make -s` silent mode, signal-killed process)
    if output.stdout.trim().is_empty() && output.stderr.trim().is_empty() {
        let success = output.exit_code == Some(0);
        return ParseResult::Full(BuildResult::new(success, 0, 0, None, vec![]));
    }

    let combined = format!("{}\n{}", output.stdout, output.stderr);

    if let Some(result) = passed_run(output) {
        return ParseResult::Full(result);
    }

    // Tier 1: Diagnostics
    if let Some(result) = try_tier1_diagnostics(&combined, output.exit_code) {
        return result;
    }

    // Tier 2: Noise stripping
    if let Some(result) = try_tier2_noise_strip(&combined, output.exit_code) {
        return result;
    }

    // Tier 3: Passthrough
    ParseResult::Passthrough(combined)
}

/// Tier 1: Extract GCC/Clang diagnostics, make failure lines, and linker errors.
///
/// Returns `Some(Full(...))` when any diagnostic pattern matches. A noop line
/// ("up to date") gives a success only when no diagnostic matches and make
/// exited 0: a recursive make can print it for one folder and fail in the next.
/// Returns `None` if no make-related patterns are detected.
fn try_tier1_diagnostics(
    combined: &str,
    exit_code: Option<i32>,
) -> Option<ParseResult<BuildResult>> {
    let mut errors: usize = 0;
    let mut warnings: usize = 0;
    let mut error_messages = Vec::with_capacity(16);
    let mut any_match = false;
    let mut noop = false;

    for line in combined.lines() {
        if let Some(caps) = GCC_DIAGNOSTIC_RE.captures(line) {
            any_match = true;
            let severity = caps.get(4).map_or("", |m| m.as_str());
            let file = caps.get(1).map_or("", |m| m.as_str());
            let line_num = caps.get(2).map_or("", |m| m.as_str());
            let message = caps.get(5).map_or("", |m| m.as_str());

            if severity == "warning" {
                warnings += 1;
            } else if severity != "note" {
                // "error" and "fatal error" count as errors; "note" does not
                errors += 1;
            }
            error_messages.push(format!("{severity}: {message} ({file}:{line_num})"));
        } else if MAKE_FAILURE_RE.is_match(line)
            || MAKEFILE_ERROR_RE.is_match(line)
            || LINKER_ERROR_RE.is_match(line)
        {
            any_match = true;
            errors += 1;
            error_messages.push(line.to_string());
        } else if MAKE_NOOP_RE.is_match(line) {
            noop = true;
        }
    }

    let nothing_to_do = noop && exit_code == Some(0);
    if !any_match && !nothing_to_do {
        return None;
    }

    let success = exit_code == Some(0) && errors == 0;
    Some(ParseResult::Full(BuildResult::new(
        success,
        warnings,
        errors,
        None,
        error_messages,
    )))
}

/// Tier 2: Strip compiler invocations, directory-change messages, CMake progress
/// indicators, and archiver lines, returning any remaining significant lines.
///
/// Returns `Some(Degraded(...))` when at least one noise line was stripped.
/// Returns `None` if nothing matched (caller falls through to passthrough).
fn try_tier2_noise_strip(
    combined: &str,
    exit_code: Option<i32>,
) -> Option<ParseResult<BuildResult>> {
    let mut remaining_lines: Vec<&str> = Vec::new();
    let mut any_stripped = false;

    for line in combined.lines() {
        if COMPILER_INVOCATION_RE.is_match(line)
            || DIR_NOISE_RE.is_match(line)
            || CMAKE_PROGRESS_RE.is_match(line)
            || line.starts_with("compilation terminated.")
        {
            any_stripped = true;
        } else if !line.trim().is_empty() {
            remaining_lines.push(line);
        }
    }

    if !any_stripped {
        return None;
    }

    let success = exit_code == Some(0);
    let error_messages: Vec<String> = remaining_lines.iter().map(|l| l.to_string()).collect();
    Some(ParseResult::Degraded(
        BuildResult::new(success, 0, 0, None, error_messages),
        vec!["make: no diagnostics found, noise-stripped".to_string()],
    ))
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::{load_fixture, make_output_full};

    // ========================================================================
    // Tier 1: GCC/Clang diagnostics, make failures, linker errors, noops
    // ========================================================================

    #[test]
    fn test_tier1_errors() {
        // Compiler errors come through combined stderr (compiler + make)
        let fixture = load_fixture("build", "make_errors.txt");
        let output = make_output_full("", &fixture, Some(1));
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(!br.success, "expected failure");
            assert_eq!(br.errors, 3, "error + fatal error + make failure = 3");
            assert_eq!(br.warnings, 1, "1 warning");
        }
    }

    #[test]
    fn test_tier1_warnings_only() {
        let fixture = load_fixture("build", "make_warnings_only.txt");
        let output = make_output_full(&fixture, "", Some(0));
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(br.success, "warnings-only with exit 0 = success");
            assert_eq!(br.errors, 0);
            assert_eq!(br.warnings, 2);
        }
    }

    #[test]
    fn test_tier1_nothing_to_do() {
        let fixture = load_fixture("build", "make_nothing.txt");
        let output = make_output_full("", &fixture, Some(0));
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(br.success);
            assert_eq!(br.errors, 0);
            assert_eq!(br.warnings, 0);
        }
    }

    #[test]
    fn test_tier1_up_to_date() {
        let output = make_output_full("", "make: 'app' is up to date.", Some(0));
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(br.success);
        }
    }

    #[test]
    fn test_tier1_make_failure_line() {
        let output = make_output_full("", "make: *** [Makefile:10: all] Error 1", Some(2));
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(br.errors >= 1);
            assert!(!br.success);
        }
    }

    #[test]
    fn test_tier1_makefile_syntax_error() {
        let output = make_output_full("", "Makefile:5: *** missing separator.  Stop.", Some(2));
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(br.errors >= 1);
            assert!(!br.success);
        }
    }

    #[test]
    fn test_tier1_fatal_error() {
        let output = make_output_full(
            "",
            "foo.c:1:10: fatal error: bar.h: No such file or directory",
            Some(1),
        );
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(br.errors >= 1);
            assert!(br.error_messages.iter().any(|m| m.contains("fatal error")));
        }
    }

    #[test]
    fn test_tier1_linker_error_gnu() {
        let output = make_output_full("", "main.o: undefined reference to 'foo'", Some(1));
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(br.errors >= 1);
        }
    }

    #[test]
    fn test_tier1_linker_error_macos() {
        let output = make_output_full(
            "",
            "ld: symbol(s) not found for architecture arm64",
            Some(1),
        );
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(br.errors >= 1);
        }
    }

    #[test]
    fn test_tier1_note_not_counted() {
        let input =
            "main.c:10:5: error: undeclared identifier\nmain.c:10:5: note: did you mean 'x'?\n";
        let output = make_output_full("", input, Some(1));
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert_eq!(br.errors, 1, "note should not be counted as error");
            assert_eq!(
                br.error_messages.len(),
                2,
                "both error and note in messages"
            );
        }
    }

    // ========================================================================
    // Tier 2: Noise stripping
    // ========================================================================

    #[test]
    fn a_passed_run_of_known_steps_is_proven() {
        for name in ["make_recursive.txt", "make_success.txt"] {
            let output = make_output_full(&load_fixture("build", name), "", Some(0));
            let ParseResult::Full(view) = parse_make(&output) else {
                panic!("{name}: no Full result");
            };
            assert!(view.success && view.is_complete(), "{name}");
        }
    }

    /// A failed run without a known error keeps its lines, and is not proven.
    #[test]
    fn a_failed_run_of_known_steps_is_not_proven() {
        for name in ["make_recursive.txt", "make_success.txt"] {
            let output = make_output_full(&load_fixture("build", name), "", Some(2));
            let ParseResult::Degraded(view, markers) = parse_make(&output) else {
                panic!("{name}: no Degraded result");
            };
            assert!(
                markers.iter().any(|m| m.contains("noise-stripped")),
                "{name}"
            );
            assert!(!view.success && !view.is_complete(), "{name}");
        }
    }

    // ========================================================================
    // Tier 3: Passthrough
    // ========================================================================

    #[test]
    fn test_tier3_passthrough() {
        let output = make_output_full("some random unrecognized output\n", "", Some(1));
        let result = parse_make(&output);
        assert!(
            result.is_passthrough(),
            "expected Passthrough, got {:?}",
            result.tier_name()
        );
    }

    // ========================================================================
    // Edge cases
    // ========================================================================

    #[test]
    fn test_empty_output_is_success() {
        let output = make_output_full("", "", Some(0));
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(br.success);
            assert_eq!(br.errors, 0);
            assert_eq!(br.warnings, 0);
        }
    }

    #[test]
    fn test_signal_killed_make_is_failure() {
        // exit_code: None means the process was killed by a signal (e.g. SIGKILL).
        // Empty output + None exit code must be treated as failure, not success.
        let output = make_output_full("", "", None);
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(!br.success, "signal-killed process must not be success");
        }
    }

    #[test]
    fn test_noop_after_errors_preserves_diagnostics() {
        // A trailing noop line must not discard previously-accumulated diagnostics.
        // Regression test for the noop-early-return bug (make.rs:176).
        let input = "main.c:1:1: error: use of undeclared identifier 'x'\nmake: Nothing to be done for 'all'\n";
        let output = make_output_full("", input, Some(1));
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(!br.success, "errors must not be discarded by trailing noop");
            assert_eq!(br.errors, 1, "error line must be counted");
        }
    }

    #[test]
    fn test_tier1_recursive_noop() {
        // MAKE_NOOP_RE handles make[N]: prefix; verify it fires on recursive make.
        let output = make_output_full("", "make[1]: Nothing to be done for 'target'\n", Some(0));
        let result = parse_make(&output);
        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );
        if let ParseResult::Full(br) = &result {
            assert!(br.success, "recursive noop must be success");
            assert_eq!(br.errors, 0);
            assert_eq!(br.warnings, 0);
        }
    }
}
