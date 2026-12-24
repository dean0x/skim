//! Pytest parser with three-tier degradation (#47)
//!
//! Parses pytest text output into structured [`TestResult`] using a three-tier
//! strategy:
//!
//! - **Tier 1 (text state machine):** Scans all output lines, counting PASSED/FAILED/
//!   SKIPPED/ERROR outcomes and extracting individual test names. Requires the summary
//!   line to produce a `Full` result.
//! - **Tier 2 (passthrough):** Returns raw output unmodified when no summary can be
//!   found at all.
//!
//! ## Usage
//!
//! ```text
//! skim pytest [args...]          # Execute pytest, parse output
//! pytest ... | skim pytest       # Parse piped stdin
//! ```

use std::collections::HashSet;
use std::io;
use std::process::ExitCode;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

use crate::cmd::execution::{ExitSource, emit_signal_notice_if_due, raw_unless_failure_is_shown};
use crate::cmd::user_has_flag;
use crate::output::ParseResult;
use crate::output::canonical::{ReportsFailure, TestEntry, TestOutcome, TestResult, TestSummary};
use crate::runner::{CommandOutput, CommandRunner};

use super::shared::{self, TestKind, has_each_failure, piped_text_failed, try_read_stdin};

// ============================================================================
// Public entry point
// ============================================================================

/// Run pytest and parse its output, or parse piped stdin.
///
/// Detection logic (via [`try_read_stdin`]):
/// - If args are present OR stdin is a terminal → run pytest (execution mode)
/// - If args are empty AND stdin is piped → read stdin; if empty, fall back
///   to running pytest (handles test harness environments where stdin is a
///   pipe with no data)
pub(crate) fn run(
    args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    // Passthrough mode: bypass compression and forward raw output unchanged.
    if crate::cmd::is_passthrough_mode() {
        return shared::run_passthrough(
            "pytest",
            args,
            try_read_stdin(args)?,
            <[String]>::to_vec,
            run_pytest,
        );
    }

    // For --help/-h before --, show skim's help, then start pytest
    // so the user sees both skim's flags and pytest's own options.
    if crate::cmd::wants_skim_help(args) {
        print_pytest_help();
    }

    let (output, exit_source) = if let Some(raw) = try_read_stdin(args)? {
        // Piped stdin with non-empty content: wrap in a synthetic CommandOutput
        // so the rest of the function can treat it uniformly with spawned output.
        let output = CommandOutput {
            stdout: raw,
            stderr: String::new(),
            exit_code: None,
            duration: Duration::ZERO,
        };
        (output, ExitSource::Stdin)
    } else {
        // Terminal, args present, or empty pipe: always run pytest.
        let final_args = build_args(args);
        let arg_refs: Vec<&str> = final_args.iter().map(String::as_str).collect();
        let output = run_pytest(&arg_refs)?;
        let exit_source = ExitSource::Process(output.exit_code);
        (output, exit_source)
    };

    emit_signal_notice_if_due(true, "pytest", exit_source);

    // The text has no ANSI escape codes, so color sequences (e.g.,
    // `pytest --color=yes`) do not interfere with string matching.
    let cleaned = shared::text_to_parse(&output);
    let parsed = parse(&cleaned, exit_source);
    // Piped text that is not pytest output says nothing about the run, so it is
    // no success.
    let failed = exit_source.failed(|| {
        parsed.is_passthrough() || piped_text_failed(&parsed, TestKind::Pytest, &cleaned)
    });
    let result = raw_unless_failure_is_shown(parsed, failed, || cleaned.clone());

    if emit_result(&result, &output, &cleaned)? == crate::cmd::execution::StdoutStatus::PipeClosed {
        return Ok(crate::cmd::execution::pipe_closed_exit());
    }

    if show_stats {
        let (orig, comp) = crate::tokens::count_token_pair(&cleaned, result.content());
        crate::process::report_token_stats(orig, comp, "");
    }

    // Record analytics (fire-and-forget, non-blocking).
    crate::analytics::try_record_command(
        rec.with_tier(result.tier_name()),
        cleaned,
        result.content().to_string(),
        crate::cmd::format_analytics_label("test", "pytest", &args.join(" ")),
        output.duration,
    );

    Ok(ExitCode::from(exit_source.code(failed)))
}

/// Print skim's pytest-specific help to stdout.
///
/// This is shown before forwarding `--help` to real pytest so the user
/// sees both skim's behavior and pytest's own flags.
fn print_pytest_help() {
    println!("skim pytest [ARGS...]");
    println!();
    println!("  Run pytest and parse its output into a structured summary.");
    println!();
    println!("  BEHAVIOR:");
    println!("    - Injects --tb=short and -q unless you override them");
    println!("    - Parses output into PASS/FAIL/SKIP counts with failure details");
    println!("    - Supports piped input: pytest ... | skim pytest");
    println!();
    println!("  FLAGS MANAGED BY SKIM:");
    println!("    --tb=short     Injected unless --tb is already set");
    println!("    -q             Injected unless -q/-v/--quiet/--verbose is set");
    println!();
    println!("--- pytest native help follows ---");
    println!();
}

// ============================================================================
// Arg building
// ============================================================================

/// Build the final argument list for pytest.
///
/// If the user hasn't set `--tb` or `-q`/`--quiet` or `-v`/`--verbose`,
/// inject `--tb=short` and `-q` for cleaner parseable output.
fn build_args(user_args: &[String]) -> Vec<String> {
    let mut args: Vec<String> = user_args.to_vec();

    if !user_has_flag(user_args, &["--tb"]) {
        args.push("--tb=short".to_string());
    }

    if !user_has_flag(user_args, &["-q", "--quiet", "-v", "--verbose"]) {
        args.push("-q".to_string());
    }

    args
}

// ============================================================================
// Command execution
// ============================================================================

/// Execute pytest with the given arguments.
fn run_pytest(args: &[&str]) -> anyhow::Result<CommandOutput> {
    let runner = CommandRunner::new();
    runner
        .run("pytest", args)
        .map_err(|e| anyhow::anyhow!("{e}\n\nHint: Is pytest installed? Try: pip install pytest"))
}

// ============================================================================
// Three-tier parser
// ============================================================================

/// Parse pytest output using three-tier degradation.
///
/// Returns `Full` if tier 1 succeeds, or `Passthrough` if no summary line is found.
pub(crate) fn parse(output: &str, source: ExitSource) -> ParseResult<TestResult> {
    // Tier 1: full text state machine
    if let Some(result) = tier1_parse(output, source) {
        return ParseResult::Full(result);
    }

    // Tier 2: passthrough
    ParseResult::Passthrough(output.to_string())
}

/// Regex matching the pytest summary line structure.
///
/// Matches lines like:
/// - `============================== 5 passed in 0.12s ===============================`
/// - `=== 3 failed in 0.15s ===`
/// - `============== 4 passed, 1 failed, 1 skipped in 0.20s =============`
/// - `1 failed, 2 errors in 0.30s`
/// - `5 passed, 2 warnings in 0.10s`
///
/// The pattern matches `in <duration>s` at the end, with optional `=` padding.
/// Individual counts (passed/failed/skipped/error) are extracted by a separate
/// per-pair regex so that "passed" is not required. The line must have only
/// known counts, because the summary has no place for the others. After 60 seconds
/// the duration has a second form: `in 65.32s (0:01:05)`.
static SUMMARY_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^=*\s*(?:\d+\s+(?:passed|failed|skipped|errors?|warnings?)(?:,\s+)?)+\s+",
        r"in\s+([\d.]+)s(?: \([^()]*\d:\d\d:\d\d\))?\s*=*$",
    ))
    .expect("summary line regex is valid")
});

/// Regex extracting individual `N category` pairs from a summary line.
static SUMMARY_PAIR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d+)\s+(passed|failed|skipped|error)").expect("summary pair regex is valid")
});

/// The lines between the header `test session starts` and the first test. A test can
/// print such a line too (`pytest -s`), so they count only there.
static SESSION_LINE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:platform \S+ -- Python |",
        r"(?:asyncio|cachedir|configfile|plugins|rootdir|testpaths): |collecting \.\.\.)",
    ))
    .expect("valid regex")
});

/// The last line before the first test.
static COLLECTED_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:collecting \.\.\. *)?collected \d+ items?(?: / .*)?$").expect("valid regex")
});

/// The lines outside the failed tests that never tell a cause: the progress, the
/// result of a test, and the stop after a failure. A test can print a line with the
/// same first word and another text.
static RE_NO_CAUSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:(?:\S+\.\w+ )?[.FEsxX]+\s*(?:\[ *\d+%\])?|",
        r"\S+::[^\s\[]+(?:\[.*\])? (?:PASSED|FAILED|ERROR|SKIPPED|XFAIL|XPASS)",
        r"(?: \(.*\))?\s*(?:\[ *\d+%\])?|",
        r"!+ (?:stopping after \d+ failures|Interrupted: \d+ errors? during collection) !+)$",
    ))
    .expect("valid regex")
});

/// A line of the short test summary. The result has an entry for each `FAILED` and
/// `ERROR` line, and the other tests did not fail.
static LISTED_TEST_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:FAILED|ERROR|SKIPPED|XFAIL|XPASS) \S").expect("valid regex"));

/// The section headers of pytest and pytest-cov. The text of a header is a closed
/// set, because a test can print a line of the same form.
static SECTION_HEADER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^=+ (test session starts|FAILURES|ERRORS|PASSES|XFAILURES|XPASSES|",
        r"warnings summary(?: \(final\))?|short test summary info|",
        r"slowest (?:\d+ )?durations|Sending information to Paste Service|",
        r"tests coverage) =+$",
    ))
    .expect("valid regex")
});

/// Parsed summary counts extracted from a pytest summary line.
struct SummaryCounts {
    pass: usize,
    fail: usize,
    skip: usize,
    duration_ms: Option<u64>,
}

impl SummaryCounts {
    /// The counts of two runs.
    fn add(self, next: Self) -> Self {
        Self {
            pass: self.pass + next.pass,
            fail: self.fail + next.fail,
            skip: self.skip + next.skip,
            duration_ms: self
                .duration_ms
                .zip(next.duration_ms)
                .map(|(a, b)| a.saturating_add(b)),
        }
    }
}

/// Try to parse the pytest summary line, extracting counts and duration.
///
/// Returns `None` if the line does not match the summary pattern.
fn parse_summary_line(line: &str) -> Option<SummaryCounts> {
    let line_caps = SUMMARY_LINE_RE.captures(line)?;

    // Extract duration from the capture group
    let duration_ms = line_caps.get(1).and_then(|m| {
        let secs: f64 = m.as_str().parse().ok()?;
        Some((secs * 1000.0) as u64)
    });

    let mut pass: usize = 0;
    let mut fail: usize = 0;
    let mut skip: usize = 0;

    for caps in SUMMARY_PAIR_RE.captures_iter(line) {
        let count: usize = caps[1].parse().unwrap_or(0);
        match &caps[2] {
            "passed" => pass = count,
            "failed" => fail += count,
            "skipped" => skip = count,
            "error" => fail += count,
            _ => {}
        }
    }

    Some(SummaryCounts {
        pass,
        fail,
        skip,
        duration_ms,
    })
}

// ============================================================================
// Tier 1: Text state machine
// ============================================================================

/// Extract `(name, outcome)` from a verbose pytest marker line.
///
/// Matches lines that end with ` PASSED`, ` FAILED`, or ` SKIPPED` (verbose
/// mode output). Returns `None` for all other lines.
fn parse_verbose_marker(line: &str) -> Option<(String, TestOutcome)> {
    let (suffix, outcome) = if line.ends_with(" PASSED") {
        (" PASSED", TestOutcome::Pass)
    } else if line.ends_with(" FAILED") {
        (" FAILED", TestOutcome::Fail)
    } else if line.ends_with(" SKIPPED") {
        (" SKIPPED", TestOutcome::Skip)
    } else {
        return None;
    };
    Some((line.strip_suffix(suffix).unwrap().to_string(), outcome))
}

/// Tracks which section of pytest output the parser is currently inside.
///
/// The two section booleans (`in_failures`, `in_summary_info`) were mutually
/// exclusive — exactly one was true at any time, or both were false (Normal).
/// An enum makes all three states explicit and eliminates the illegal state
/// where both would be true simultaneously.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PytestSection {
    /// Outside any special section.
    Normal,
    /// Inside the `=== FAILURES ===` or the `=== ERRORS ===` block.
    Failures,
    /// Inside the `=== short test summary info ===` block.
    SummaryInfo,
}

/// Classify a `=== ... ===` section-header line.
///
/// Returns `Some(PytestSection)` when `trimmed` is a pytest section header
/// ([`SECTION_HEADER_RE`]), or `None` when it is not (allowing the caller to fall
/// through to other processing). So another `=== text ===` line stays in the detail
/// of an open failure.
fn detect_section_header(trimmed: &str) -> Option<PytestSection> {
    match &SECTION_HEADER_RE.captures(trimmed)?[1] {
        "FAILURES" | "ERRORS" => Some(PytestSection::Failures),
        "short test summary info" => Some(PytestSection::SummaryInfo),
        _ => Some(PytestSection::Normal),
    }
}

/// Tier 1: Full text state machine parse.
///
/// Scans every line for PASSED/FAILED/SKIPPED/ERROR markers, extracts test names
/// from "short test summary" lines, collects failure output, and validates against
/// the summary line.
///
/// Piped text can hold more than one run, so its summary lines are added. In the
/// output of a child, the last one counts: the ones before it come from a pytest
/// that a test started.
fn tier1_parse(output: &str, source: ExitSource) -> Option<TestResult> {
    let mut entries: Vec<TestEntry> = Vec::new();
    // The failed tests as the FAILURES section and the short summary give them.
    let mut blocks: Vec<TestEntry> = Vec::new();
    let mut listed: Vec<TestEntry> = Vec::new();
    let mut section = PytestSection::Normal;
    let mut current_failure_name: Option<String> = None;
    let mut current_failure_detail: Vec<String> = Vec::new();

    // Track summary values
    let mut summary_counts: Option<SummaryCounts> = None;

    // For each line, whether the summary holds it or it never tells a cause.
    let mut known_lines: Vec<bool> = Vec::new();
    let mut summary_at: Option<usize> = None;
    let mut in_warnings = false;
    let mut before_tests = false;

    for line in output.lines() {
        let trimmed = line.trim();
        let header = detect_section_header(trimmed);
        if trimmed.starts_with("===") {
            in_warnings = header.is_some() && trimmed.contains(" warnings summary ");
            before_tests = header.is_some() && trimmed.contains(" test session starts ");
        } else if in_warnings && trimmed.starts_with("-- Docs: ") {
            in_warnings = false;
            known_lines.push(true);
            continue;
        }
        // The coverage report has no `===` header in each version.
        if section == PytestSection::Failures && trimmed.contains(" coverage: platform ") {
            flush_failure(
                &mut blocks,
                &mut current_failure_name,
                &mut current_failure_detail,
            );
            section = PytestSection::Normal;
        }
        let in_failure = section == PytestSection::Failures && current_failure_name.is_some();
        let collected = before_tests && COLLECTED_RE.is_match(trimmed);
        known_lines.push(
            in_warnings
                || in_failure
                || header.is_some()
                || collected
                || (before_tests && SESSION_LINE_RE.is_match(trimmed))
                || RE_NO_CAUSE.is_match(trimmed)
                || (section == PytestSection::SummaryInfo && LISTED_TEST_RE.is_match(trimmed))
                || SUMMARY_LINE_RE.is_match(trimmed),
        );
        before_tests &= !collected;

        // Detect summary line
        if let Some(counts) = parse_summary_line(trimmed) {
            summary_counts = Some(match (source, summary_counts) {
                (ExitSource::Stdin, Some(before)) => before.add(counts),
                _ => counts,
            });
            // The summary holds only the last of these lines of a child.
            if let (ExitSource::Process(_), Some(at)) = (source, summary_at) {
                known_lines[at] = false;
            }
            summary_at = (!in_failure).then_some(known_lines.len() - 1);
            // The failed test can have printed the line.
            if in_failure {
                current_failure_detail.push(line.to_string());
            }
            continue;
        }

        // Detect section headers (=== ... ===)
        if let Some(new_section) = header {
            // Flush any pending failure when leaving Failures or entering SummaryInfo.
            if section == PytestSection::Failures || new_section == PytestSection::SummaryInfo {
                flush_failure(
                    &mut blocks,
                    &mut current_failure_name,
                    &mut current_failure_detail,
                );
            }
            section = new_section;
            continue;
        }

        // Inside FAILURES section: extract individual test failure blocks
        if section == PytestSection::Failures {
            // Test failure headers look like: "________ test_name ________". A line
            // `_ _ _ _` stands between the frames of one failure.
            let between_frames = trimmed.contains("_ _ _");
            if trimmed.starts_with('_') && trimmed.ends_with('_') && !between_frames {
                // Flush previous failure
                flush_failure(
                    &mut blocks,
                    &mut current_failure_name,
                    &mut current_failure_detail,
                );
                // Extract test name from between underscores
                let name = trimmed.trim_matches('_').trim().to_string();
                if !name.is_empty() {
                    current_failure_name = Some(name);
                }
                known_lines.pop();
                known_lines.push(true);
            } else if current_failure_name.is_some() {
                current_failure_detail.push(line.to_string());
            }
            continue;
        }

        // Inside "short test summary info": parse FAILED/ERROR lines
        if section == PytestSection::SummaryInfo {
            let rest = trimmed
                .strip_prefix("FAILED ")
                .or_else(|| trimmed.strip_prefix("ERROR "));
            if let Some(rest) = rest {
                // Format: "FAILED tests/test_b.py::test_two - assert 1 == 2"
                let (name, detail) = if let Some(dash_pos) = rest.find(" - ") {
                    (
                        rest[..dash_pos].to_string(),
                        Some(rest[dash_pos + 3..].to_string()),
                    )
                } else {
                    (rest.to_string(), None)
                };
                listed.push(TestEntry {
                    name,
                    outcome: TestOutcome::Fail,
                    detail,
                });
            }
            continue;
        }

        // Outside special sections: look for per-line PASSED/FAILED/SKIPPED markers.
        // These appear in verbose mode output like:
        //   tests/test_a.py::test_one PASSED
        //   tests/test_a.py::test_two FAILED
        if let Some((name, outcome)) = parse_verbose_marker(trimmed) {
            entries.push(TestEntry {
                name,
                outcome,
                detail: None,
            });
        }
    }

    // Flush any remaining failure
    flush_failure(
        &mut blocks,
        &mut current_failure_name,
        &mut current_failure_detail,
    );

    // Must have found a summary line to be a tier 1 result
    let counts = summary_counts?;

    // One entry for each failed test. The short summary has its full name, and
    // the FAILURES section has all its details.
    for entry in &mut listed {
        if let Some(at) = blocks
            .iter()
            .position(|b| is_block_of(&b.name, &entry.name))
        {
            entry.detail = blocks.remove(at).detail.or(entry.detail.take());
        }
    }
    let failed: Vec<TestEntry> = listed.into_iter().chain(blocks).collect();

    // Verbose mode has a line for each test too. A test that passed in one run and
    // failed in the next one has two entries.
    let mut seen: HashSet<_> = failed.iter().map(|e| (e.name.clone(), e.outcome)).collect();
    entries.retain(|e| seen.insert((e.name.clone(), e.outcome)));
    entries.extend(failed);

    let summary = TestSummary {
        pass: counts.pass,
        fail: counts.fail,
        skip: counts.skip,
        duration_ms: counts.duration_ms,
    };

    let mut known_lines = known_lines.into_iter();
    let each_line_shows =
        shared::context_shows_the_rest(output, |_| known_lines.next().unwrap_or(false));
    let complete = each_line_shows && has_each_failure(&summary, &entries);
    Some(TestResult::new(summary, entries).complete_if(complete))
}

/// Whether the header of a failure block (`TestA.test_x`, `ERROR at setup of
/// test_x`, `ERROR collecting a.py`) is for a test of the short summary
/// (`a.py::TestA::test_x`, `a.py`).
fn is_block_of(header: &str, listed: &str) -> bool {
    let name = match listed.split_once("::") {
        Some((_, test)) => test.replace("::", "."),
        None => listed.to_string(),
    };
    let header = [
        "ERROR at setup of ",
        "ERROR at teardown of ",
        "ERROR collecting ",
    ]
    .iter()
    .find_map(|kind| header.strip_prefix(kind))
    .unwrap_or(header);
    header == name
}

/// Flush a pending failure entry from the FAILURES section.
fn flush_failure(
    entries: &mut Vec<TestEntry>,
    name: &mut Option<String>,
    detail_lines: &mut Vec<String>,
) {
    if let Some(test_name) = name.take() {
        let detail = if detail_lines.is_empty() {
            None
        } else {
            // Take only non-empty trimmed lines for concise detail
            let trimmed: Vec<&str> = detail_lines
                .iter()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.join("\n"))
            }
        };
        entries.push(TestEntry {
            name: test_name,
            outcome: TestOutcome::Fail,
            detail,
        });
        detail_lines.clear();
    }
}

// ============================================================================
// Output emission
// ============================================================================

/// Emit the parsed result to stdout/stderr.
///
/// When failures are present, delegates to [`shared::emit_failure_context`]
/// to append the last [`shared::MAX_FAILURE_CONTEXT_LINES`] lines of
/// `cleaned_output` so the agent can read error details without re-running
/// with `SKIM_PASSTHROUGH=1`.
///
/// Returns [`StdoutStatus::PipeClosed`] when the downstream reader went away, so
/// the caller can stop and return `pipe_closed_exit()` instead of continuing to
/// produce output.
// No #[allow(clippy::disallowed_methods)] here: stdout writes go through
// `write_line_to_stdout` / `write_to_stdout` (the classifying sinks), so
// `io::stdout()` is never called directly (architecture-17).  The `io::stderr()`
// call below is not a disallowed method.
fn emit_result(
    result: &ParseResult<TestResult>,
    output: &CommandOutput,
    cleaned_output: &str,
) -> anyhow::Result<crate::cmd::execution::StdoutStatus> {
    use crate::cmd::execution::{StdoutStatus, write_line_to_stdout, write_to_stdout};
    use std::io::Write;

    // Stdout writes go through the classifying sinks so that `EPIPE` (downstream
    // reader gone) is returned as `StdoutStatus::PipeClosed` and the caller can
    // stop gracefully (architecture-17).  A raw `writeln!(io::stdout().lock(), …)?`
    // would propagate `BrokenPipe` as an `anyhow::Error`, bypassing the
    // `PipeClosed` path entirely and leaving the analytics derivation unreached.
    //
    // Stderr is acquired directly: `std::io::stderr` is not a disallowed method,
    // and `emit_markers` requires a concrete `Write` handle.
    let stderr = io::stderr();
    let mut err = stderr.lock();

    match result {
        ParseResult::Full(tr) | ParseResult::Degraded(tr, _) => {
            // The hint goes before the summary and the failure context, so a
            // harness that shows only the start of a large output still shows it.
            if tr.summary.fail > 0 {
                shared::emit_failure_hint(output.exit_code.unwrap_or(1));
            }
            if write_line_to_stdout(tr.as_ref())? == StdoutStatus::PipeClosed {
                return Ok(StdoutStatus::PipeClosed);
            }
            result.emit_markers(&mut err)?;

            if tr.summary.fail > 0
                && shared::emit_failure_context(cleaned_output)? == StdoutStatus::PipeClosed
            {
                return Ok(StdoutStatus::PipeClosed);
            }
        }
        ParseResult::Passthrough(raw) => {
            if write_to_stdout(raw)? == StdoutStatus::PipeClosed {
                return Ok(StdoutStatus::PipeClosed);
            }
            result.emit_markers(&mut err)?;
        }
        ParseResult::RawPassthrough => {
            unreachable!("pytest local parser never returns RawPassthrough")
        }
    }

    // Stderr is a part of the raw text only if pytest passed.
    if output.exit_code != Some(0) || !result.is_passthrough() {
        write!(err, "{}", output.stderr)?;
    }

    Ok(StdoutStatus::Written)
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// The output of a child.
    fn parse(output: &str) -> ParseResult<TestResult> {
        super::parse(output, ExitSource::Process(Some(0)))
    }
    use crate::cmd::test_utils::load_fixture;

    // ========================================================================
    // Tier 1 tests
    // ========================================================================

    #[test]
    fn test_tier1_all_pass() {
        let input = load_fixture("test", "pytest_pass.txt");
        let result = parse(&input);

        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );

        if let ParseResult::Full(tr) = &result {
            assert_eq!(tr.summary.pass, 5, "expected 5 passed");
            assert_eq!(tr.summary.fail, 0, "expected 0 failed");
            assert_eq!(tr.summary.skip, 0, "expected 0 skipped");
        }
    }

    #[test]
    fn test_tier1_with_failures() {
        let input = load_fixture("test", "pytest_fail.txt");
        let result = parse(&input);

        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );

        if let ParseResult::Full(tr) = &result {
            assert_eq!(tr.summary.pass, 2, "expected 2 passed");
            assert!(tr.summary.fail > 0, "expected failures");
            assert_eq!(tr.summary.fail, 1, "expected 1 failed");

            // Should have at least one failure entry
            let fail_entries: Vec<_> = tr
                .entries
                .iter()
                .filter(|e| e.outcome == TestOutcome::Fail)
                .collect();
            assert!(
                !fail_entries.is_empty(),
                "expected at least one FAIL entry, got none"
            );
        }
    }

    #[test]
    fn test_tier1_mixed() {
        let input = load_fixture("test", "pytest_mixed.txt");
        let result = parse(&input);

        assert!(
            result.is_full(),
            "expected Full, got {:?}",
            result.tier_name()
        );

        if let ParseResult::Full(tr) = &result {
            assert_eq!(tr.summary.pass, 4, "expected 4 passed");
            assert_eq!(tr.summary.fail, 1, "expected 1 failed");
            assert_eq!(tr.summary.skip, 1, "expected 1 skipped");
        }
    }

    #[test]
    fn test_passthrough() {
        let input = "totally unrelated output\nno pytest here";
        let result = parse(input);
        assert!(
            result.is_passthrough(),
            "expected Passthrough, got {:?}",
            result.tier_name()
        );
    }

    // ========================================================================
    // Flag injection tests
    // ========================================================================

    #[test]
    fn test_flag_injection_skipped_with_verbose() {
        let user_args: Vec<String> = vec!["-v".to_string(), "tests/".to_string()];
        let built = build_args(&user_args);

        // Should NOT inject -q (because -v is present)
        assert!(
            !built.contains(&"-q".to_string()),
            "-q should not be injected when -v is present: {built:?}"
        );
        // Should still inject --tb=short (no --tb present)
        assert!(
            built.contains(&"--tb=short".to_string()),
            "--tb=short should be injected: {built:?}"
        );
    }

    #[test]
    fn test_flag_injection_skipped_with_tb() {
        let user_args: Vec<String> = vec!["--tb=long".to_string()];
        let built = build_args(&user_args);

        // Should NOT inject --tb=short (because --tb=long is present)
        assert!(
            !built.contains(&"--tb=short".to_string()),
            "--tb=short should not be injected when --tb=long is present: {built:?}"
        );
        // Should inject -q (no -q/-v/--quiet/--verbose present)
        assert!(
            built.contains(&"-q".to_string()),
            "-q should be injected: {built:?}"
        );
    }

    #[test]
    fn test_flag_injection_default() {
        let user_args: Vec<String> = vec!["tests/".to_string()];
        let built = build_args(&user_args);

        assert!(
            built.contains(&"--tb=short".to_string()),
            "--tb=short should be injected by default: {built:?}"
        );
        assert!(
            built.contains(&"-q".to_string()),
            "-q should be injected by default: {built:?}"
        );
    }

    #[test]
    fn test_flag_injection_skipped_with_quiet() {
        let user_args: Vec<String> = vec!["--quiet".to_string()];
        let built = build_args(&user_args);

        assert!(
            !built.contains(&"-q".to_string()),
            "-q should not be injected when --quiet is present: {built:?}"
        );
    }

    // ========================================================================
    // user_has_flag tests
    // ========================================================================

    #[test]
    fn test_user_has_flag_exact_match() {
        let args = vec!["-v".to_string(), "tests/".to_string()];
        assert!(user_has_flag(&args, &["-v"]));
    }

    #[test]
    fn test_user_has_flag_with_equals() {
        let args = vec!["--tb=long".to_string()];
        assert!(user_has_flag(&args, &["--tb"]));
    }

    #[test]
    fn test_user_has_flag_not_present() {
        let args = vec!["tests/".to_string()];
        assert!(!user_has_flag(&args, &["-v", "--verbose"]));
    }

    // ========================================================================
    // Summary parsing edge cases
    // ========================================================================

    #[test]
    fn test_summary_passed_only() {
        let line =
            "============================== 5 passed in 0.12s ===============================";
        let counts = parse_summary_line(line).expect("should match");
        assert_eq!(counts.pass, 5);
        assert_eq!(counts.fail, 0);
        assert_eq!(counts.skip, 0);
        assert_eq!(counts.duration_ms, Some(120));
    }

    #[test]
    fn test_summary_all_groups() {
        let line = "======= 10 passed, 2 failed, 3 skipped, 1 error in 1.50s =======";
        let counts = parse_summary_line(line).expect("should match");
        assert_eq!(counts.pass, 10);
        assert_eq!(counts.fail, 3); // 2 failed + 1 error
        assert_eq!(counts.skip, 3);
        assert_eq!(counts.duration_ms, Some(1500));
    }

    #[test]
    fn test_summary_no_match_on_garbage() {
        assert!(parse_summary_line("hello world").is_none());
    }

    #[test]
    fn test_summary_failed_only_no_passed() {
        let line = "=== 3 failed in 0.15s ===";
        let counts = parse_summary_line(line).expect("should match failed-only summary");
        assert_eq!(counts.pass, 0, "no passed tests");
        assert_eq!(counts.fail, 3, "3 failed tests");
        assert_eq!(counts.skip, 0, "no skipped tests");
        assert_eq!(counts.duration_ms, Some(150));
    }

    #[test]
    fn test_summary_failed_and_error_no_passed() {
        let line = "=== 1 failed, 2 error in 0.30s ===";
        let counts = parse_summary_line(line).expect("should match failed+error summary");
        assert_eq!(counts.pass, 0);
        assert_eq!(counts.fail, 3); // 1 failed + 2 error
        assert_eq!(counts.skip, 0);
        assert_eq!(counts.duration_ms, Some(300));
    }

    #[test]
    fn test_summary_duration_extraction() {
        let line = "============== 4 passed, 1 failed, 1 skipped in 0.20s =============";
        let counts = parse_summary_line(line).expect("should match");
        assert_eq!(counts.duration_ms, Some(200));
    }

    #[test]
    fn test_summary_quiet_mode_no_equals() {
        // Quiet mode can produce summary without === padding
        let line = "2 passed in 0.00s";
        let counts = parse_summary_line(line).expect("should match quiet mode");
        assert_eq!(counts.pass, 2);
        assert_eq!(counts.fail, 0);
        assert_eq!(counts.duration_ms, Some(0));
    }

    // ========================================================================
    // All-failures fixture test
    // ========================================================================

    #[test]
    fn test_tier1_all_failures() {
        let input = load_fixture("test", "pytest_all_fail.txt");
        let result = parse(&input);

        assert!(
            result.is_full(),
            "expected Full for all-failures output, got {:?}",
            result.tier_name()
        );

        if let ParseResult::Full(tr) = &result {
            assert_eq!(tr.summary.pass, 0, "expected 0 passed");
            assert_eq!(tr.summary.fail, 3, "expected 3 failed");
            assert_eq!(tr.summary.skip, 0, "expected 0 skipped");
            assert!(
                tr.summary.duration_ms.is_some(),
                "duration should be extracted"
            );

            // Should have failure entries
            let fail_entries: Vec<_> = tr
                .entries
                .iter()
                .filter(|e| e.outcome == TestOutcome::Fail)
                .collect();
            assert!(
                !fail_entries.is_empty(),
                "expected at least one FAIL entry for all-failures fixture"
            );
        }
    }

    // ========================================================================
    // Duration extraction tests
    // ========================================================================

    #[test]
    fn test_tier1_extracts_duration() {
        let input = load_fixture("test", "pytest_pass.txt");
        let result = parse(&input);

        if let ParseResult::Full(tr) = &result {
            assert!(
                tr.summary.duration_ms.is_some(),
                "duration_ms should be populated from summary line"
            );
            assert_eq!(tr.summary.duration_ms, Some(120));
        }
    }

    #[test]
    fn test_summary_line_extracts_duration() {
        let input = "============== 4 passed, 1 failed, 1 skipped in 0.20s ==============";
        let counts = parse_summary_line(input);
        assert!(counts.is_some());
        let counts = counts.unwrap();
        assert_eq!(counts.duration_ms, Some(200));
    }

    #[test]
    fn test_summary_line_with_another_text_is_no_summary() {
        let long = "=== 1 failed, 2 passed in 90061.40s (1 day, 1:01:01) ===";
        let counts = parse_summary_line(long).expect("should match");
        assert_eq!((counts.pass, counts.fail), (2, 1));
        assert!(parse_summary_line("1 error in 0.30s: no answer from db").is_none());
    }

    // ========================================================================
    // The proof that the summary holds each cause
    // ========================================================================

    /// The parser knows each line of the first report. The others have one more line,
    /// that a test printed (`pytest -s`).
    #[test]
    fn test_a_printed_line_is_not_known() {
        // The failure context starts at the `FAILED` line.
        let report = |printed: &str| {
            format!(
                "============================= test session starts ==============================\n\
                 platform darwin -- Python 3.12.1, pytest-8.0.0, pluggy-1.4.0\n\
                 cachedir: .pytest_cache\nrootdir: /w\nconfigfile: pyproject.toml\n\
                 plugins: cov-6.0.0, asyncio-0.25.0\n\
                 asyncio: mode=strict, asyncio_default_fixture_loop_scope=None\n\
                 collecting ... collected 9 items / 1 deselected / 8 selected\n\n\
                 tests/test_b.py::TestB::test_c[a b] PASSED                    [ 10%]\n\
                 tests/test_b.py::test_d SKIPPED (no db)                       [ 20%]\n\
                 {printed}\
                 =================================== FAILURES ===================================\n\
                 ____________________________________ test_x ____________________________________\n\
                 E   KeyError: 'user'\n\
                 =========================== short test summary info ============================\n\
                 SKIPPED [1] tests/test_b.py:3: no db\n\
                 FAILED tests/test_a.py::test_x - KeyError: 'user'\n\
                 =============== 1 failed, 1 passed, 1 skipped in 0.10s ================\n"
            )
        };
        let is_complete = |printed: &str| match parse(&report(printed)) {
            ParseResult::Full(result) => result.is_complete(),
            other => panic!("expected Full, got {}", other.tier_name()),
        };
        assert!(is_complete(""));
        for printed in [
            "platform service is down",
            "configfile: no database",
            "collected 3 items",
            "timeout ...",
            "ERROR db:5432 refused the connection",
            "a::b the server is in state ERROR",
            "-- Docs: see the server log",
            "=== ERRORS of db:5432 ===",
            "1 error in 0.30s",
        ] {
            assert!(!is_complete(&format!("{printed}\n")), "{printed}");
        }
    }

    // ========================================================================
    // Deduplication tests
    // ========================================================================

    #[test]
    fn test_tier1_deduplicates_entries() {
        // Simulate verbose output with short test summary where the same
        // fully-qualified test name appears both as a verbose FAILED line
        // and in the "short test summary info" section.
        let input = "\
tests/test_a.py::test_one PASSED
tests/test_b.py::test_two FAILED
=========================== short test summary info ============================
FAILED tests/test_b.py::test_two - assert 1 == 2
========================= 1 passed, 1 failed in 0.10s =========================";

        let result = parse(input);
        if let ParseResult::Full(tr) = &result {
            // tests/test_b.py::test_two should appear exactly once despite
            // being in both the verbose output and the short summary.
            let fail_entries: Vec<_> = tr
                .entries
                .iter()
                .filter(|e| e.outcome == TestOutcome::Fail)
                .collect();
            assert_eq!(
                fail_entries.len(),
                1,
                "test_two should be deduplicated to a single entry, got {}",
                fail_entries.len()
            );
            // The first occurrence (from verbose line) should be kept
            assert_eq!(fail_entries[0].name, "tests/test_b.py::test_two");
        }
    }

    // ========================================================================
    // parse_verbose_marker unit tests
    // ========================================================================

    #[test]
    fn test_parse_verbose_marker_passed() {
        let (name, outcome) =
            parse_verbose_marker("tests/test_a.py::test_one PASSED").expect("should match PASSED");
        assert_eq!(name, "tests/test_a.py::test_one");
        assert_eq!(outcome, TestOutcome::Pass);
    }

    #[test]
    fn test_parse_verbose_marker_failed() {
        let (name, outcome) =
            parse_verbose_marker("tests/test_b.py::test_two FAILED").expect("should match FAILED");
        assert_eq!(name, "tests/test_b.py::test_two");
        assert_eq!(outcome, TestOutcome::Fail);
    }

    #[test]
    fn test_parse_verbose_marker_skipped() {
        let (name, outcome) = parse_verbose_marker("tests/test_c.py::test_three SKIPPED")
            .expect("should match SKIPPED");
        assert_eq!(name, "tests/test_c.py::test_three");
        assert_eq!(outcome, TestOutcome::Skip);
    }

    #[test]
    fn test_parse_verbose_marker_no_suffix_returns_none() {
        assert!(
            parse_verbose_marker("tests/test_a.py::test_one").is_none(),
            "line with no outcome marker should return None"
        );
    }

    #[test]
    fn test_parse_verbose_marker_pathological_name_containing_marker_word() {
        // A test whose name itself contains "FAILED" should still parse correctly
        // as long as the line ends with the real suffix.
        let (name, outcome) = parse_verbose_marker("tests/test_FAILED_case.py::test_x PASSED")
            .expect("should match PASSED suffix");
        assert_eq!(name, "tests/test_FAILED_case.py::test_x");
        assert_eq!(outcome, TestOutcome::Pass);
    }

    // ========================================================================
    // detect_section_header unit tests
    // ========================================================================

    #[test]
    fn test_detect_section_header_failures() {
        assert_eq!(
            detect_section_header("=== FAILURES ==="),
            Some(PytestSection::Failures)
        );
    }

    #[test]
    fn test_detect_section_header_summary_info() {
        assert_eq!(
            detect_section_header("=== short test summary info ==="),
            Some(PytestSection::SummaryInfo)
        );
    }

    #[test]
    fn test_detect_section_header_normal_catch_all() {
        assert_eq!(
            detect_section_header("=== warnings summary ==="),
            Some(PytestSection::Normal)
        );
    }

    #[test]
    fn test_detect_section_header_non_header_returns_none() {
        assert!(
            detect_section_header("some regular output line").is_none(),
            "non-header line should return None"
        );
    }

    /// A test can print a line in the form of a section header.
    #[test]
    fn test_detect_section_header_with_another_text_returns_none() {
        for line in [
            "===== server log: connection refused =====",
            "=== FAILURES of the last run ===",
            "=== ERRORS of db:5432 ===",
        ] {
            assert_eq!(detect_section_header(line), None, "{line}");
        }
    }

    #[test]
    fn test_detect_section_header_incomplete_banner_returns_none() {
        // A line that starts with === but does not end with === and is neither
        // FAILURES nor "short test summary info" — treat as non-header.
        assert!(
            detect_section_header("=== warnings summary").is_none(),
            "=== prefix without === suffix should return None"
        );
    }

    // ========================================================================
    // architecture-17: emit_result uses the classifying sink (write_line_to_stdout)
    // ========================================================================

    /// Verify that emit_result returns StdoutStatus::Written for a Passthrough
    /// result (empty raw content), proving that the function correctly uses
    /// the classifying sink and returns the right status when the pipe is open.
    ///
    /// The PipeClosed path (exit 141) is exercised by the E2E test in
    /// `tests/cli_stdout_destination.rs` which drives the subprocess against
    /// `| head -0` to force EPIPE.
    #[test]
    fn test_emit_result_passthrough_returns_written() {
        use crate::cmd::execution::StdoutStatus;

        let result = ParseResult::Passthrough("".to_string());
        let output = CommandOutput {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: Some(0),
            duration: Duration::ZERO,
        };
        let status = emit_result(&result, &output, "")
            .expect("emit_result must not error when pipe is open");
        assert_eq!(
            status,
            StdoutStatus::Written,
            "emit_result must return Written when stdout is open (architecture-17)"
        );
    }

    /// Verify that emit_result returns StdoutStatus::Written for a Full result,
    /// proving the write_line_to_stdout path is reached and returns correctly.
    #[test]
    fn test_emit_result_full_returns_written() {
        use crate::cmd::execution::StdoutStatus;
        use std::time::Duration;

        let input = load_fixture("test", "pytest_pass.txt");
        let parsed = parse(&input);
        let output = CommandOutput {
            stdout: input.clone(),
            stderr: String::new(),
            exit_code: Some(0),
            duration: Duration::ZERO,
        };
        let status = emit_result(&parsed, &output, &input)
            .expect("emit_result must not error when pipe is open");
        assert_eq!(
            status,
            StdoutStatus::Written,
            "emit_result must return Written for Full result when stdout is open (architecture-17)"
        );
    }
}
