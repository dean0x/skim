//! Cargo test parser with three-tier degradation (#46).
//!
//! Executes `cargo test` and parses the output into a structured `TestResult`.
//! Also supports cargo-nextest output via text state machine parsing.
//!
//! Three tiers:
//! - **Tier 1 (Full)**: JSON NDJSON parsing (nightly `--format json` or piped) or
//!   text state machine (nextest)
//! - **Tier 2 (Degraded)**: Regex on plain text `test result:` summary line
//! - **Tier 3 (Passthrough)**: Raw stdout+stderr concatenation
//!
//! NOTE: The libtest JSON format (`{"type":"test",...}`) requires nightly Rust with
//! `-Z unstable-options --format json`. On stable Rust, `cargo test` emits plain text
//! which we parse via tier 2. The JSON tier exists for piped nightly output and future
//! compatibility when libtest stabilizes the JSON format.

use std::collections::{HashMap, HashSet};
use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use crate::cmd::build::cargo::only_cargo_steps;
use crate::cmd::execution::{ExitSource, knows_fields, raw_unless_view_is_proven};
use crate::cmd::{OutputFormat, ParsedCommandConfig, run_parsed_command_with_exit};
use crate::output::ParseResult;
use crate::output::canonical::{ReportsFailure, TestEntry, TestOutcome, TestResult, TestSummary};
use crate::output::kept_lines::{Line, lines_of_view};
use crate::runner::CommandOutput;

use super::shared::{
    TestKind, context_shows_the_rest, failure_context_body, has_each_failure, piped_text_failed,
    scrape_failures, skip_lines,
};

// Static regex patterns compiled once via LazyLock (avoids per-call compilation).
static RE_PASSED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)\s+passed").unwrap());
static RE_FAILED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)\s+failed").unwrap());
static RE_SKIPPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+)\s+skipped").unwrap());
static RE_CARGO_SUMMARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"test result: \w+\.\s+(\d+)\s+passed;\s+(\d+)\s+failed;\s+(\d+)\s+ignored").unwrap()
});

/// Header of a libtest failure-output block on stable toolchains:
/// `---- module::test_name stdout ----`. Lazy `.+?` because doctest names
/// contain spaces (e.g. `src/lib.rs - module (line 10)`).
static RE_FAILURE_BLOCK_HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^---- (.+?) (?:stdout|stderr) ----$").expect("valid regex"));

/// The lines of a libtest run that never tell a cause: the steps of cargo, the
/// start and the counts of a test binary, the result of a test, the list of the
/// failed tests, and the lines of cargo that repeat that tests failed.
static RE_CARGO_NO_CAUSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?: *(?:Blocking|Compiling|Downloaded|Downloading|Finished|Locking|Running|",
        r"Updating|Doc-tests) .*|running \d+ tests?|test result: .*|failures:|",
        r"test .* \.\.\. (?:ok|FAILED|ignored.*)|test .* has been running for over .*|",
        r"error: test failed, to rerun .*|error: \d+ targets? failed:|    `.*`)$",
    ))
    .expect("valid regex")
});

/// Build the cargo command arguments for a test run.
///
/// For nextest, the args already lead with `"nextest run …"` so no prefix is
/// needed.  For standard cargo test, `"test"` is prepended so the final
/// command is `cargo test [args…]`.
///
/// This is a pure helper extracted from `run()` to make nextest routing
/// unit-testable without spawning a process.  A2 contract: the `is_nextest`
/// flag is threaded explicitly from `dispatch_cargo` — never sniffed from args.
/// `dispatch_cargo`'s "test" arm always passes `false`; its "nextest" arm
/// always passes `true`; no positional-first-arg re-derivation occurs.
pub(crate) fn build_cargo_args(args: &[String], is_nextest: bool) -> Vec<String> {
    let mut cmd = if is_nextest {
        Vec::new()
    } else {
        vec!["test".to_string()]
    };
    cmd.extend(args.iter().cloned());
    cmd
}

/// Exit codes the cargo handler treats as "tests failed" (compressible) rather
/// than "program error" (forward raw).
///
/// - Standard `cargo test` (libtest): **101**. libtest writes its results to
///   stdout — exactly where the parser and the net-savings guard operate — so a
///   failure compresses cleanly.
/// - `cargo nextest`: **none**. nextest writes its ENTIRE report (summary
///   included) to *stderr*, leaving stdout empty. Routing a nextest failure
///   (exit 100) into the compress path would either blank it (the net-savings
///   guard baselines against the empty stdout, so any compressed body looks
///   "bigger than raw" and falls back to the empty stdout) or mis-summarise it
///   (the embedded per-process libtest line counts a single test binary, not the
///   whole run, so passes are undercounted). Declaring no expected codes makes
///   every non-zero nextest exit forward raw — the full, accurate report reaches
///   stderr, never blanked or mis-counted. (#317 compress-never-truncate; the
///   ADR-001 net-savings guard stays intact for the exit-0 passthrough path.)
///
/// Pure helper extracted from `run()` so the contract is unit-testable without
/// spawning cargo (which the nextest path always does — it cannot use stdin).
pub(crate) fn cargo_expected_exit_codes(is_nextest: bool) -> &'static [i32] {
    if is_nextest { &[] } else { &[101] }
}

/// Run `skim cargo test [args...]` or `skim cargo nextest run [args...]`.
///
/// Builds the cargo command, executes it, and parses the output using
/// three-tier degradation. No format flag is added: libtest writes its results
/// to stdout as text, and cargo keeps its compiler text on stderr. With
/// `--message-format=json` a compile error reached the reader as cargo's JSON.
///
/// `is_nextest` is threaded explicitly from `dispatch_cargo` directly — the
/// "test" and "nextest" dispatch arms call this function without going through
/// `test::run`.  The old positional-first-arg sniff (`runner_args.first()==
/// Some("nextest")`) is gone: it misfired when "nextest" was a bare test-name
/// filter (`cargo test nextest`), not the nextest subcommand (A1/A2 contract).
pub(crate) fn run(
    args: &[String],
    is_nextest: bool,
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    let cmd_args = build_cargo_args(args, is_nextest);

    // Determine whether to read from stdin or execute the command.
    // Delegates to cmd::should_read_stdin for the same guard used by all
    // test parsers: stdin must be piped AND no user args provided.
    let stdin = crate::cmd::stdin_wait::StdinRead::ToEof.for_args(args);

    // Which non-zero exits mean "tests failed" (compress) vs "program error"
    // (forward raw). nextest writes to stderr, so its failures must forward raw
    // rather than blank/mis-summarise — see `cargo_expected_exit_codes`.
    let expected_exit_codes = cargo_expected_exit_codes(is_nextest);

    run_parsed_command_with_exit(
        ParsedCommandConfig {
            program: "cargo",
            args: &cmd_args,
            env_overrides: &[("CARGO_TERM_COLOR", "never")],
            install_hint: "Install Rust via https://rustup.rs",
            stdin,
            show_stats,
            output_format: OutputFormat::default(),
            family: "test",
            skip_ansi_strip: false,
            rec,
            expected_exit_codes,
            forward_stderr: false,
            skip_net_savings_guard: false,
            // cargo test success parses to Full with test counts in the summary — never empty.
            synthesize_success_line: None,
            raw_override: None,
            never_passthrough: false,
        },
        move |output, source| {
            let parsed = parse_impl(output, is_nextest);
            let failed =
                source.failed(|| piped_text_failed(&parsed, TestKind::Cargo, &output.stdout));
            let passed = (!failed)
                .then(|| passed_view(output, source, args, is_nextest))
                .flatten();
            let shown = match passed {
                // nextest has no other form than text. For libtest, text is tier 2.
                Some(view) if is_nextest => ParseResult::Full(view),
                Some(view) => {
                    let note = "cargo test: no libtest JSON events found, using regex";
                    ParseResult::Degraded(view, vec![note.to_string()])
                }
                None => {
                    // The text of the tool keeps each stream on its own side.
                    let parsed = match parsed {
                        ParseResult::Passthrough(_) => {
                            ParseResult::Passthrough(output.stdout.clone())
                        }
                        // For a passed run in text, only `passed_view` is a proof:
                        // it also reads the arguments and stderr.
                        ParseResult::Degraded(result, notes) if !failed => {
                            ParseResult::Degraded(result.complete_if(false), notes)
                        }
                        other => other,
                    };
                    raw_unless_view_is_proven(parsed, failed, || output.stdout.clone()).map(
                        |result| CargoView {
                            result,
                            knows_stderr: false,
                        },
                    )
                }
            };
            (shown, failed)
        },
    )
}

// ============================================================================
// Passed runs
// ============================================================================

/// A test view, with what its parser proved about stderr.
#[derive(serde::Serialize)]
#[serde(transparent)]
struct CargoView {
    result: TestResult,
    #[serde(skip)]
    knows_stderr: bool,
}

impl AsRef<str> for CargoView {
    fn as_ref(&self) -> &str {
        self.result.as_ref()
    }
}

impl ReportsFailure for CargoView {
    fn reports_failure(&self) -> bool {
        self.result.reports_failure()
    }

    fn reads_as_failed_run(&self) -> bool {
        self.result.reads_as_failed_run()
    }

    fn is_complete(&self) -> bool {
        self.result.is_complete()
    }

    fn complete_if(mut self, proof: bool) -> Self {
        self.result = self.result.complete_if(proof);
        self
    }

    fn knows_stderr(&self) -> bool {
        self.knows_stderr
    }
}

/// The view of a run that passed, only if each line that it leaves out has a known
/// form. A printed line of a test, a slow or flaky test and each other line that no
/// form matches give `None`: then the reader gets the text of the tool.
///
/// cargo test writes its results to stdout and the steps of cargo to stderr.
/// nextest writes all of its report to stderr. Piped text holds both.
fn passed_view(
    output: &CommandOutput,
    source: ExitSource,
    args: &[String],
    is_nextest: bool,
) -> Option<CargoView> {
    let has = |flags: &[&str]| args.iter().any(|arg| flags.contains(&arg.as_str()));
    // The user asked for the text that the tests print.
    if has(&["--nocapture", "--no-capture", "--show-output"]) {
        return None;
    }
    let piped = matches!(source, ExitSource::Stdin);
    if !piped && output.exit_code != Some(0) {
        return None;
    }
    let (result, knows_stderr) = if !is_nextest {
        let result = passed_libtest(&output.stdout, piped, has(&["-q", "--quiet"]))?;
        (result, only_cargo_steps(&output.stderr))
    } else {
        (passed_nextest(&combined_text(output))?, true)
    };
    Some(CargoView {
        result: result.complete_if(true),
        knows_stderr,
    })
}

/// The proof of a passed libtest run from the text of stdout alone, for a caller
/// with no exit code and no stderr. A line of a failed run gives `None`.
fn passed_from_text(output: &CommandOutput) -> Option<TestResult> {
    let no_parse = ParseResult::Passthrough(String::new());
    let may_have_passed = matches!(output.exit_code, None | Some(0))
        && !piped_text_failed(&no_parse, TestKind::Cargo, &output.stdout);
    let result = may_have_passed.then(|| passed_libtest(&output.stdout, true, false))?;
    result.map(|result| result.complete_if(true))
}

/// The count line of a libtest binary that passed.
static RE_LIBTEST_OK_RESULT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored; \d+ measured",
        r"(?:; (\d+) filtered out)?(?:; finished in [\d.]+s)?$",
    ))
    .expect("valid regex")
});

/// A test that did not run, with its reason if it has one.
static RE_LIBTEST_IGNORED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^test (.+?) \.\.\. ignored((?:, .*)?)$").expect("valid regex"));

/// The other lines of a libtest run that passed.
static RE_LIBTEST_PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:running \d+ tests?|test .+ \.\.\. ok|",
        r"all doctests ran in [\d.]+s; merged doctests compilation took [\d.]+s)$",
    ))
    .expect("valid regex")
});

/// The progress of `cargo test --quiet`: one dot for a passed test, `i` for an
/// ignored one.
static RE_LIBTEST_DOTS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[.i]+(?: \d+/\d+)?$").expect("valid regex"));

fn passed_libtest(text: &str, piped: bool, quiet: bool) -> Option<TestResult> {
    let (mut pass, mut skip, mut filtered, mut binaries) = (0, 0, 0, 0);
    let mut entries = Vec::new();
    let other = lines_of_view(text.lines(), |line| {
        if let Some(counts) = RE_LIBTEST_OK_RESULT.captures(line) {
            let count = |at: usize| {
                let found = counts.get(at);
                found.map_or(Some(0), |number| number.as_str().parse::<usize>().ok())
            };
            let (Some(passed), Some(ignored), Some(out)) = (count(1), count(2), count(3)) else {
                return Line::Unknown;
            };
            pass += passed;
            skip += ignored;
            filtered += out;
            binaries += 1;
        } else if let Some(ignored) = RE_LIBTEST_IGNORED.captures(line) {
            entries.push(TestEntry {
                name: ignored[1].to_string(),
                outcome: TestOutcome::Skip,
                detail: ignored[2].strip_prefix(", ").map(str::to_string),
            });
        } else if !(RE_LIBTEST_PROGRESS.is_match(line)
            || quiet && RE_LIBTEST_DOTS.is_match(line)
            || piped && only_cargo_steps(line))
        {
            return Line::Unknown;
        }
        Line::Known
    })?;
    if binaries == 0 {
        return None;
    }
    let summary = TestSummary {
        pass,
        fail: 0,
        skip,
        duration_ms: None,
    };
    let mut lines = skip_lines(&entries);
    if filtered > 0 {
        lines.push(format!(" filtered out: {filtered}"));
    }
    lines.extend(other);
    Some(TestResult::new(summary, entries).with_lines(&lines.join("\n")))
}

/// The last line of a nextest run that passed. A slow, flaky or leaky test adds a
/// part in parentheses, so such a run has no match.
static RE_NEXTEST_PASSED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^ *Summary \[ *([\d.]+)s\] (\d+) tests? run: (\d+) passed",
        r"(?:, (\d+) skipped)?$",
    ))
    .expect("valid regex")
});

/// The other lines of a nextest run that passed: the header and one line for each
/// passed test.
static RE_NEXTEST_PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:─+|",
        r" *Nextest run ID \S+ with nextest profile: \S+|",
        r" *Starting \d+ tests? across \d+ (?:test )?binar(?:y|ies)(?: \(.*\))?|",
        r" *PASS \[ *[\d.]+s\] (?:\( *\d+/\d+\) )?\S.*)$",
    ))
    .expect("valid regex")
});

fn passed_nextest(text: &str) -> Option<TestResult> {
    let mut summary = None;
    let mut bad_summary = false;
    let other = lines_of_view(text.lines(), |line| {
        if let Some(counts) = RE_NEXTEST_PASSED.captures(line) {
            let count = |at: usize| counts.get(at)?.as_str().parse::<usize>().ok();
            let seconds = counts[1].parse::<f64>().ok();
            match (count(2), count(3), seconds) {
                (Some(run), Some(pass), Some(seconds)) if run == pass && summary.is_none() => {
                    summary = Some(TestSummary {
                        pass,
                        fail: 0,
                        skip: count(4).unwrap_or(0),
                        duration_ms: Some((seconds * 1000.0) as u64),
                    });
                }
                _ => bad_summary = true,
            }
        } else if !(RE_NEXTEST_PROGRESS.is_match(line) || only_cargo_steps(line)) {
            return Line::Unknown;
        }
        Line::Known
    })?;
    if bad_summary {
        return None;
    }
    summary.map(|summary| TestResult::new(summary, Vec::new()).with_lines(&other.join("\n")))
}

/// Stdout, then stderr. A newline joins them only if stdout has no final one,
/// so the raw text gets no added byte.
fn combined_text(output: &CommandOutput) -> String {
    let joint = if output.stdout.is_empty() || output.stdout.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{}{joint}{}", output.stdout, output.stderr)
}

/// Three-tier parse function.
///
/// Receives the `CommandOutput` and a pre-computed `is_nextest` flag (captured
/// from the original user args in `run()` to avoid re-detecting from modified args).
pub(crate) fn parse_impl(output: &CommandOutput, is_nextest: bool) -> ParseResult<TestResult> {
    if is_nextest {
        // Tier 1: nextest text state machine
        if let Some(result) = try_parse_nextest(&output.stdout) {
            return ParseResult::Full(result);
        }
    } else {
        // Tier 1: JSON NDJSON parsing
        if let Some(result) = try_parse_json(&output.stdout) {
            return ParseResult::Full(result);
        }
    }

    if !is_nextest && let Some(result) = passed_from_text(output) {
        let note = "cargo test: no libtest JSON events found, using regex";
        return ParseResult::Degraded(result, vec![note.to_string()]);
    }

    // Tier 2: regex fallback on combined output. The stderr of a failed run shows
    // apart from the summary, so it is not a part of the text.
    let combined = if ExitSource::Process(output.exit_code).child_failed() {
        output.stdout.clone()
    } else {
        combined_text(output)
    };

    if let Some(result) = try_parse_regex(&combined) {
        return ParseResult::Degraded(
            result,
            vec!["cargo test: no libtest JSON events found, using regex".to_string()],
        );
    }

    // Tier 3: passthrough
    ParseResult::Passthrough(combined)
}

// ============================================================================
// Tier 1: JSON NDJSON parsing (libtest `--format json`)
// ============================================================================

/// The fields of the libtest events.
const LIBTEST_FIELDS: &[&str] = &[
    "type",
    "event",
    "name",
    "stdout",
    "exec_time",
    "test_count",
    "shuffle_seed",
    "passed",
    "failed",
    "ignored",
    "measured",
    "filtered_out",
];

/// Whether an event of libtest says nothing that the summary does not hold. A passed
/// test can have a `stdout`: that is printed text, and no view holds it.
fn summary_holds_event(value: &serde_json::Value) -> bool {
    let field = |key| value.get(key).and_then(serde_json::Value::as_str);
    let prints = value.get("stdout").is_some();
    matches!(
        (field("type"), field("event")),
        (Some("suite"), Some("started" | "ok" | "failed")) | (Some("test"), Some("failed"))
    ) || !prints
        && matches!(
            (field("type"), field("event")),
            (Some("test"), Some("started" | "ok" | "ignored"))
        )
}

/// Attempt to parse cargo test JSON (NDJSON) output.
///
/// Looks for lines with `"type": "test"` and `"type": "suite"` events.
/// Returns `None` if no suite summary event is found.
fn try_parse_json(stdout: &str) -> Option<TestResult> {
    let mut entries: Vec<TestEntry> = Vec::new();
    let mut suite_found = false;
    let mut passed: usize = 0;
    let mut failed: usize = 0;
    let mut ignored: usize = 0;
    let mut exec_time_ms: Option<u64> = None;
    // Whether each line is an event of a test or a suite, with known fields.
    let mut only_events = true;

    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            only_events &= line.trim().is_empty();
            continue;
        };
        only_events &= knows_fields(&value, LIBTEST_FIELDS) && summary_holds_event(&value);

        let Some(type_field) = value.get("type").and_then(|v| v.as_str()) else {
            continue;
        };

        match type_field {
            "test" => {
                let Some(event) = value.get("event").and_then(|v| v.as_str()) else {
                    continue;
                };
                let name = value
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<unknown>")
                    .to_string();

                let outcome = match event {
                    "ok" => TestOutcome::Pass,
                    "failed" => TestOutcome::Fail,
                    "ignored" => TestOutcome::Skip,
                    _ => continue,
                };

                let detail = if outcome == TestOutcome::Fail {
                    value
                        .get("stdout")
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                } else {
                    None
                };

                entries.push(TestEntry {
                    name,
                    outcome,
                    detail,
                });
            }
            "suite" => {
                let Some(event) = value.get("event").and_then(|v| v.as_str()) else {
                    continue;
                };

                // Only process terminal suite events (ok/failed), not "started"
                if event != "ok" && event != "failed" {
                    continue;
                }

                // One event for each test binary: add them, or a last suite that
                // passes hides an earlier one that failed.
                let count = |key| value.get(key).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                suite_found = true;
                passed += count("passed");
                failed += count("failed");
                ignored += count("ignored");
                if let Some(secs) = value.get("exec_time").and_then(|v| v.as_f64()) {
                    exec_time_ms = Some(exec_time_ms.unwrap_or(0) + (secs * 1000.0) as u64);
                }
            }
            _ => {}
        }
    }

    if !suite_found {
        return None;
    }

    let summary = TestSummary {
        pass: passed,
        fail: failed,
        skip: ignored,
        duration_ms: exec_time_ms,
    };

    let complete = only_events && has_each_failure(&summary, &entries);
    let lines = skip_lines(&entries).join("\n");
    let result = TestResult::new(summary, entries).with_lines(&lines);
    Some(result.complete_if(complete))
}

// ============================================================================
// Tier 1: nextest text state machine
// ============================================================================

/// Tracks whether the nextest parser is accumulating a STDOUT capture block.
///
/// Replaces the `in_stdout_block: bool` + `current_stdout_capture: Option<(String, String)>`
/// pair.  Both were semantically coupled — accumulation only happened when the
/// Option was `Some` and the bool was `true` — so a single enum expresses the
/// invariant directly.  The `flush` method centralises the three duplicated
/// "drain-and-attach" blocks into one location.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CaptureState {
    /// No active capture block.
    Idle,
    /// Accumulating lines for the named test's STDOUT output.
    Capturing { test_name: String, output: String },
}

impl CaptureState {
    /// Flush accumulated output onto the matching entry, then return `Idle`.
    ///
    /// If `self` is `Idle`, or the accumulated output is blank, this is a
    /// no-op (returns `Idle` without modifying `entries`).
    fn flush(self, entries: &mut [TestEntry]) -> Self {
        if let CaptureState::Capturing { test_name, output } = self {
            let detail = output.trim().to_string();
            if !detail.is_empty() {
                for entry in entries.iter_mut() {
                    if entry.name == test_name && entry.detail.is_none() {
                        entry.detail = Some(detail);
                        break;
                    }
                }
            }
        }
        CaptureState::Idle
    }
}

/// Attempt to parse cargo-nextest text output.
///
/// Nextest output format:
/// ```text
///     Starting N tests across M test binaries
///         PASS [0.003s] crate::tests::test_name
///         FAIL [0.006s] crate::tests::test_name
///      Summary [0.010s] N tests run: N passed, N failed, N skipped
/// ```
///
/// Nextest prints failures both inline and in a recap section. We deduplicate
/// by tracking `(name, outcome)` pairs.
fn try_parse_nextest(stdout: &str) -> Option<TestResult> {
    let mut entries: Vec<TestEntry> = Vec::new();
    let mut seen: HashSet<(String, TestOutcome)> = HashSet::new();
    let mut summary_found = false;
    let mut total_passed: usize = 0;
    let mut total_failed: usize = 0;
    let mut total_skipped: usize = 0;
    let mut duration_ms: Option<u64> = None;

    // Track stdout capture blocks for failure detail.
    let mut capture = CaptureState::Idle;
    // Whether each line has a known form. The stderr of a test is not in the
    // summary, so a line of it is an unknown one.
    let mut only_known_lines = true;

    for line in stdout.lines() {
        let trimmed = line.trim();

        // Check for STDOUT capture block start: "--- STDOUT:              crate::tests::test_name ---"
        if trimmed.starts_with("--- STDOUT:") && trimmed.ends_with("---") {
            let inner = trimmed
                .strip_prefix("--- STDOUT:")
                .unwrap_or("")
                .strip_suffix("---")
                .unwrap_or("")
                .trim();
            if !inner.is_empty() {
                capture = CaptureState::Capturing {
                    test_name: inner.to_string(),
                    output: String::new(),
                };
                continue;
            }
        }

        // Check for STDERR capture block start (ends the STDOUT block)
        if trimmed.starts_with("--- STDERR:") && trimmed.ends_with("---") {
            // Finalize any pending STDOUT capture.
            capture = capture.flush(&mut entries);
            continue;
        }

        // If we're in a STDOUT capture block, accumulate lines.
        // Use trim_end() instead of trim() to preserve leading whitespace
        // in assertion messages and formatted output.
        if let CaptureState::Capturing { ref mut output, .. } = capture {
            if !output.is_empty() {
                output.push('\n');
            }
            output.push_str(line.trim_end());
            continue;
        }

        // Parse test result lines: "PASS [0.003s] crate::tests::test_name"
        if let Some(rest) = trimmed.strip_prefix("PASS") {
            push_nextest_entry(rest, TestOutcome::Pass, &mut seen, &mut entries);
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("FAIL") {
            push_nextest_entry(rest, TestOutcome::Fail, &mut seen, &mut entries);
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("SKIP") {
            push_nextest_entry(rest, TestOutcome::Skip, &mut seen, &mut entries);
            continue;
        }

        // Parse summary line: "Summary [0.010s] N tests run: N passed, N failed, N skipped"
        if trimmed.starts_with("Summary")
            && let Some(summary) = parse_nextest_summary(trimmed)
        {
            summary_found = true;
            total_passed = summary.0;
            total_failed = summary.1;
            total_skipped = summary.2;
            duration_ms = summary.3;
            continue;
        }

        only_known_lines &= trimmed.is_empty()
            || trimmed.starts_with("Starting ")
            || trimmed.starts_with("Finished ");
    }

    // Finalize any pending stdout capture.
    capture.flush(&mut entries);

    if !summary_found {
        return None;
    }

    let summary = TestSummary {
        pass: total_passed,
        fail: total_failed,
        skip: total_skipped,
        duration_ms,
    };

    // A passed run has its proof in `passed_nextest`.
    let complete = summary.fail > 0 && only_known_lines && has_each_failure(&summary, &entries);
    Some(TestResult::new(summary, entries).complete_if(complete))
}

/// Push a deduplicated nextest entry into `entries`.
///
/// Called for PASS, FAIL, and SKIP lines; the `outcome` discriminates the
/// variant. Duplicate `(name, outcome)` pairs are silently dropped via `seen`.
fn push_nextest_entry(
    rest: &str,
    outcome: TestOutcome,
    seen: &mut HashSet<(String, TestOutcome)>,
    entries: &mut Vec<TestEntry>,
) {
    if let Some(name) = extract_nextest_name(rest) {
        let key = (name.clone(), outcome);
        if seen.insert(key) {
            entries.push(TestEntry {
                name,
                outcome,
                detail: None,
            });
        }
    }
}

/// Extract the test name from a nextest result line remainder.
///
/// Input: ` [0.003s] rskim lib::tests::test_a`
/// Output: `Some("rskim lib::tests::test_a")`
fn extract_nextest_name(rest: &str) -> Option<String> {
    let rest = rest.trim();
    // Skip the duration bracket: [0.003s]
    if let Some(after_bracket) = rest.strip_prefix('[')
        && let Some(pos) = after_bracket.find(']')
    {
        let name = after_bracket[pos + 1..].trim();
        if !name.is_empty() {
            return Some(name.to_string());
        }
    }
    None
}

/// Parse a nextest summary line.
///
/// Input: `Summary [   0.010s] 3 tests run: 3 passed, 0 skipped`
/// Returns: `(passed, failed, skipped, duration_ms)`
fn parse_nextest_summary(line: &str) -> Option<(usize, usize, usize, Option<u64>)> {
    let mut passed: usize = 0;
    let mut failed: usize = 0;
    let mut skipped: usize = 0;
    let mut duration_ms: Option<u64> = None;

    // Extract duration from brackets
    if let Some(start) = line.find('[')
        && let Some(end) = line.find(']')
        && start < end
    {
        let dur_str = line[start + 1..end].trim();
        if let Some(secs_str) = dur_str.strip_suffix('s')
            && let Ok(secs) = secs_str.trim().parse::<f64>()
        {
            duration_ms = Some((secs * 1000.0) as u64);
        }
    }

    // Parse "N passed", "N failed", "N skipped" from the summary.
    // Uses static LazyLock regexes to avoid per-call compilation.
    let mut any_matched = false;

    if let Some(caps) = RE_PASSED.captures(line) {
        any_matched = true;
        passed = caps[1].parse().unwrap_or(0);
    }
    if let Some(caps) = RE_FAILED.captures(line) {
        any_matched = true;
        failed = caps[1].parse().unwrap_or(0);
    }
    if let Some(caps) = RE_SKIPPED.captures(line) {
        any_matched = true;
        skipped = caps[1].parse().unwrap_or(0);
    }

    // At least one count field must have matched for a valid summary.
    // This correctly handles zero-count summaries (e.g., "0 passed, 0 skipped"
    // when all tests are filtered out) by tracking regex matches, not values.
    if any_matched {
        Some((passed, failed, skipped, duration_ms))
    } else {
        None
    }
}

// ============================================================================
// Tier 2: regex fallback
// ============================================================================

/// Extract per-test failure output from stable-toolchain libtest text (#317).
///
/// Stable `cargo test` prints each failing test's captured output as:
///
/// ```text
/// ---- module::test_name stdout ----
/// thread 'module::test_name' panicked at src/lib.rs:5:9:
/// assertion failed: …
/// ```
///
/// A block ends at the next block header, a bare `failures:` recap line, or a
/// `test result:` summary line. The ENTIRE block is kept — the
/// `panicked at <file:line:col>` diagnostic always survives.
fn parse_failure_details(text: &str) -> HashMap<String, String> {
    let mut details: HashMap<String, String> = HashMap::new();
    let mut current: Option<(String, Vec<&str>)> = None;

    let mut flush = |cur: &mut Option<(String, Vec<&str>)>| {
        if let Some((name, lines)) = cur.take() {
            let body = lines.join("\n").trim().to_string();
            if !body.is_empty() {
                // First block wins; a later stderr block appends.
                details
                    .entry(name)
                    .and_modify(|d| {
                        d.push('\n');
                        d.push_str(&body);
                    })
                    .or_insert(body);
            }
        }
    };

    for line in text.lines() {
        if let Some(caps) = RE_FAILURE_BLOCK_HEADER.captures(line) {
            flush(&mut current);
            current = Some((caps[1].to_string(), Vec::new()));
            continue;
        }
        if line.trim_end() == "failures:" || line.starts_with("test result:") {
            flush(&mut current);
            continue;
        }
        if let Some((_, lines)) = current.as_mut() {
            lines.push(line);
        }
    }
    flush(&mut current);

    details
}

/// Attempt to parse standard cargo test summary lines using regex.
///
/// Cargo runs multiple test binaries, each producing its own summary line:
/// `test result: ok. N passed; N failed; N ignored`
///
/// This function finds ALL such lines and aggregates the totals. When failures
/// are present, individual test names are scraped via [`scrape_failures`] and
/// each entry's `detail` is filled from its `---- name stdout ----` block so
/// panic messages survive compression on stable toolchains (#317).
fn try_parse_regex(text: &str) -> Option<TestResult> {
    let mut total_passed: usize = 0;
    let mut total_failed: usize = 0;
    let mut total_ignored: usize = 0;
    let mut found = false;

    for caps in RE_CARGO_SUMMARY.captures_iter(text) {
        found = true;
        total_passed += caps[1].parse::<usize>().unwrap_or(0);
        total_failed += caps[2].parse::<usize>().unwrap_or(0);
        total_ignored += caps[3].parse::<usize>().unwrap_or(0);
    }

    if !found {
        return None;
    }

    let summary = TestSummary {
        pass: total_passed,
        fail: total_failed,
        skip: total_ignored,
        duration_ms: None,
    };

    if total_failed == 0 {
        return Some(TestResult::new(summary, vec![]));
    }

    // Scrape failing test names, then attach each test's captured output block.
    let mut entries = scrape_failures(text, TestKind::Cargo);
    let mut details = parse_failure_details(text);
    for entry in &mut entries {
        if entry.detail.is_none() {
            entry.detail = details.remove(&entry.name);
        }
    }

    // Safety net: when block parsing produced no per-test details, attach the
    // raw failure section as context so the diagnostic is never dropped.
    // (Skipped when details exist — avoids printing the same panic twice.)
    let context = if entries.iter().all(|e| e.detail.is_none()) {
        failure_context_body(text)
    } else {
        None
    };

    // Each block of a failed test went to an entry, or the context shows it.
    let known = known_cargo_lines();
    let each_line_shows = match context {
        Some(_) => context_shows_the_rest(text, known),
        None => details.is_empty() && text.lines().all(known),
    };
    let complete = each_line_shows && has_each_failure(&summary, &entries);
    Some(TestResult::with_context(summary, entries, context).complete_if(complete))
}

/// Accepts the lines of a libtest run that hold no cause, and the lines of a
/// block: the output of a failed test, and a compiler warning.
fn known_cargo_lines() -> impl FnMut(&str) -> bool {
    let mut in_failed_test = false;
    let mut in_list = false;
    let mut in_warning = false;
    move |line| {
        if RE_FAILURE_BLOCK_HEADER.is_match(line) {
            in_failed_test = true;
        } else if line == "failures:" || line.starts_with("test result:") {
            in_failed_test = false;
            in_list = line == "failures:";
        }
        let blank = line.trim().is_empty();
        in_warning = !blank && (in_warning || line.starts_with("warning: "));
        in_failed_test
            || in_warning
            || blank
            || (in_list && line.starts_with("    "))
            || RE_CARGO_NO_CAUSE.is_match(line)
    }
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::{load_fixture, make_output, make_output_full};

    // ========================================================================
    // Tier 1: JSON parsing
    // ========================================================================

    #[test]
    fn test_tier1_all_pass() {
        let input = load_fixture("test", "cargo_pass.json");
        let result = try_parse_json(&input);
        assert!(result.is_some(), "Expected Tier 1 JSON parse to succeed");
        let result = result.unwrap();
        assert!(result.summary.pass > 0, "Expected at least one pass");
        assert_eq!(result.summary.fail, 0, "Expected zero failures");
    }

    #[test]
    fn a_later_suite_that_passes_does_not_hide_a_failed_one() {
        let suites = r#"{"type":"test","event":"failed","name":"a::x","stdout":"boom"}
{"type":"suite","event":"failed","passed":2,"failed":1,"ignored":1,"exec_time":0.25}
{"type":"test","event":"ok","name":"b::y"}
{"type":"suite","event":"ok","passed":3,"failed":0,"ignored":0,"exec_time":0.5}
"#;
        let summary = try_parse_json(suites).unwrap().summary;
        assert_eq!((summary.pass, summary.fail, summary.skip), (5, 1, 1));
        assert_eq!(summary.duration_ms, Some(750));
    }

    #[test]
    fn test_tier1_with_failures() {
        let input = load_fixture("test", "cargo_fail.json");
        let result = try_parse_json(&input);
        assert!(result.is_some(), "Expected Tier 1 JSON parse to succeed");
        let result = result.unwrap();
        assert!(result.summary.fail > 0, "Expected at least one failure");

        // Check that failure entries have detail
        let fail_entries: Vec<&TestEntry> = result
            .entries
            .iter()
            .filter(|e| e.outcome == TestOutcome::Fail)
            .collect();
        assert!(!fail_entries.is_empty(), "Expected failure entries");
        assert!(
            fail_entries[0].detail.is_some(),
            "Expected failure detail (stdout capture)"
        );
    }

    // ========================================================================
    // Tier 1: nextest parsing
    // ========================================================================

    #[test]
    fn test_tier1_nextest_pass() {
        let input = load_fixture("test", "cargo_nextest_pass.txt");
        let result = try_parse_nextest(&input);
        assert!(result.is_some(), "Expected Tier 1 nextest parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.summary.pass, 3);
        assert_eq!(result.summary.fail, 0);
    }

    #[test]
    fn test_tier1_nextest_dedup() {
        let input = load_fixture("test", "cargo_nextest_fail.txt");
        let result = try_parse_nextest(&input);
        assert!(result.is_some(), "Expected Tier 1 nextest parse to succeed");
        let result = result.unwrap();

        // The fixture has test_b listed twice (inline + recap). Should be deduped.
        let fail_entries: Vec<&TestEntry> = result
            .entries
            .iter()
            .filter(|e| e.outcome == TestOutcome::Fail)
            .collect();
        assert_eq!(
            fail_entries.len(),
            1,
            "Expected exactly 1 failure entry (deduped), got {}",
            fail_entries.len()
        );
    }

    #[test]
    fn test_tier1_nextest_failure_detail_populated() {
        // Verify that CaptureState::flush attaches the STDOUT block to the
        // matching failure entry. The fixture's STDOUT block is delimited by:
        //   --- STDOUT: rskim lib::tests::test_b ---
        //   <content>
        //   --- STDERR: rskim lib::tests::test_b ---
        // Capture runs until the STDERR marker, which triggers the flush.
        let input = load_fixture("test", "cargo_nextest_fail.txt");
        let result = try_parse_nextest(&input).expect("nextest parse must succeed");

        let fail_entries: Vec<&TestEntry> = result
            .entries
            .iter()
            .filter(|e| e.outcome == TestOutcome::Fail)
            .collect();
        assert_eq!(fail_entries.len(), 1, "Expected exactly 1 failure entry");
        assert!(
            fail_entries[0].detail.is_some(),
            "Expected failure entry to have detail populated from STDOUT capture block"
        );
    }

    // ========================================================================
    // CaptureState::flush unit tests
    // ========================================================================

    #[test]
    fn test_capture_flush_idle_is_noop() {
        // Flush on Idle returns Idle and does not mutate entries.
        let mut entries = vec![TestEntry {
            name: "a::test".to_string(),
            outcome: TestOutcome::Fail,
            detail: None,
        }];
        let state = CaptureState::Idle.flush(&mut entries);
        assert!(
            matches!(state, CaptureState::Idle),
            "flush on Idle must return Idle"
        );
        assert!(
            entries[0].detail.is_none(),
            "Idle flush must not set detail"
        );
    }

    #[test]
    fn test_capture_flush_attaches_content_to_matching_entry() {
        // Flush with non-blank output sets detail on the matching entry.
        let mut entries = vec![TestEntry {
            name: "a::test".to_string(),
            outcome: TestOutcome::Fail,
            detail: None,
        }];
        let state = CaptureState::Capturing {
            test_name: "a::test".to_string(),
            output: "assertion failed: expected 1, got 2".to_string(),
        }
        .flush(&mut entries);
        assert!(
            matches!(state, CaptureState::Idle),
            "flush must return Idle"
        );
        assert_eq!(
            entries[0].detail.as_deref(),
            Some("assertion failed: expected 1, got 2"),
            "flush must attach non-blank output as detail"
        );
    }

    #[test]
    fn test_capture_flush_blank_output_is_noop() {
        // Flush with whitespace-only output does not set detail.
        let mut entries = vec![TestEntry {
            name: "a::test".to_string(),
            outcome: TestOutcome::Fail,
            detail: None,
        }];
        let state = CaptureState::Capturing {
            test_name: "a::test".to_string(),
            output: "   \n  ".to_string(),
        }
        .flush(&mut entries);
        assert!(
            matches!(state, CaptureState::Idle),
            "flush must return Idle"
        );
        assert!(
            entries[0].detail.is_none(),
            "blank output must not set detail"
        );
    }

    #[test]
    fn test_capture_block_delimited_by_stderr_marker() {
        // Confirm that capture accumulation is bounded by the STDERR marker.
        // Lines between the STDOUT and STDERR markers are captured; lines
        // after the STDERR marker are not included in detail.
        let input = "\
    Starting 1 tests across 1 test binary
        FAIL [   0.001s] crate::tests::test_x
--- STDOUT:              crate::tests::test_x ---
captured line 1
captured line 2
--- STDERR:              crate::tests::test_x ---
this line is stderr, not captured in stdout detail
     Summary [   0.001s] 1 tests run: 0 passed, 1 failed, 0 skipped
";
        let result = try_parse_nextest(input).expect("must parse");
        let fail = result
            .entries
            .iter()
            .find(|e| e.outcome == TestOutcome::Fail)
            .expect("must have failure entry");
        let detail = fail.detail.as_deref().expect("detail must be populated");
        assert!(
            detail.contains("captured line 1"),
            "detail must include stdout content"
        );
        assert!(
            detail.contains("captured line 2"),
            "detail must include all stdout content"
        );
        assert!(
            !detail.contains("this line is stderr"),
            "detail must not include lines after STDERR marker"
        );
    }

    // ========================================================================
    // Tier 2: regex fallback
    // ========================================================================

    #[test]
    fn test_parse_nextest_summary_reversed_brackets_no_panic() {
        // Garbled summary line with ] before [ must degrade gracefully (returns
        // None for duration, but still parses count fields if present) rather
        // than panicking on a reversed slice range. Guards the start < end check
        // added in REL-1.
        let garbled = "Summary ] x [ 3 tests run: 2 passed, 1 failed, 0 skipped";
        // Must not panic — any return value is acceptable as long as we stay alive.
        let result = parse_nextest_summary(garbled);
        // The count regexes still match, so the summary is Some; duration is None.
        if let Some((passed, failed, skipped, duration)) = result {
            assert_eq!(duration, None, "reversed brackets must produce no duration");
            let _ = (passed, failed, skipped); // counts are tolerated as-is
        }
        // If it returns None that's also fine — the key assertion is no panic.
    }

    #[test]
    fn test_tier2_regex_fallback() {
        let text = "running 10 tests\ntest result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out";
        let result = try_parse_regex(text);
        assert!(result.is_some(), "Expected Tier 2 regex parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.summary.pass, 10);
        assert_eq!(result.summary.fail, 0);
        assert_eq!(result.summary.skip, 0);
    }

    #[test]
    fn test_tier2_regex_with_failures() {
        let text = "test result: FAILED. 8 passed; 2 failed; 1 ignored; 0 measured";
        let result = try_parse_regex(text);
        assert!(result.is_some(), "Expected Tier 2 regex parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.summary.pass, 8);
        assert_eq!(result.summary.fail, 2);
        assert_eq!(result.summary.skip, 1);
    }

    // ========================================================================
    // Three-tier integration via parse_impl()
    // ========================================================================

    #[test]
    fn test_parse_json_produces_full() {
        let input = load_fixture("test", "cargo_pass.json");
        let output = make_output(&input);
        let result = parse_impl(&output, false);
        assert!(
            result.is_full(),
            "Expected Full parse result, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_plain_text_produces_degraded() {
        let output = make_output("test result: ok. 5 passed; 0 failed; 0 ignored");
        let result = parse_impl(&output, false);
        assert!(
            result.is_degraded(),
            "Expected Degraded parse result, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_garbage_produces_passthrough() {
        let output = make_output_full(
            "completely unparseable output\nno json, no regex match",
            "",
            Some(1),
        );
        let result = parse_impl(&output, false);
        assert!(
            result.is_passthrough(),
            "Expected Passthrough, got {}",
            result.tier_name()
        );
    }

    // ========================================================================
    // Tier-2 scrape_failures integration (AD-Commit2)
    // ========================================================================

    #[test]
    fn test_tier2_regex_scrapes_failing_test_names() {
        let input = load_fixture("test", "cargo_regex_fail.txt");
        let result = try_parse_regex(&input);
        assert!(
            result.is_some(),
            "regex parse must succeed on failure fixture"
        );
        let result = result.unwrap();
        assert!(result.summary.fail > 0, "must have failures");
        // Tier-2 entries should now include failing test names.
        assert!(
            !result.entries.is_empty(),
            "Tier-2 must list failing test names, got empty entries"
        );
        assert!(
            result.entries.iter().any(|e| e.name.contains("test_foo")),
            "must contain test_foo: {:?}",
            result.entries
        );
    }

    // ========================================================================
    // Tier-2 failure-detail capture (#317 — stable toolchain panic loss)
    // ========================================================================

    #[test]
    fn test_parse_failure_details_extracts_block() {
        let input = load_fixture("test", "cargo_panic_char_boundary.txt");
        let details = parse_failure_details(&input);
        let block = details
            .get("output::tests::test_truncate_single_line_char_boundary")
            .expect("failure block must be keyed by test name");
        assert!(
            block.contains("panicked at crates/rskim/src/output/mod.rs:381:23"),
            "panic location must survive: {block}"
        );
        assert!(
            block.contains("byte index 5 is not a char boundary"),
            "panic message must survive: {block}"
        );
    }

    #[test]
    fn test_parse_failure_details_doctest_name_with_spaces() {
        // Doctest names contain spaces — the `.+?` in the header regex.
        let input = "\
---- src/lib.rs - module::func (line 42) stdout ----
thread 'main' panicked at src/lib.rs:44:5:
doctest assertion failed

failures:
    src/lib.rs - module::func (line 42)

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
";
        let details = parse_failure_details(input);
        let block = details
            .get("src/lib.rs - module::func (line 42)")
            .expect("doctest block must parse");
        assert!(block.contains("doctest assertion failed"), "{block}");
    }

    #[test]
    fn test_parse_failure_details_two_blocks_appended() {
        // A test emitting both stdout and stderr blocks: the second block's body
        // must be appended to the first under the same test-name key (and_modify
        // branch in parse_failure_details).
        let input = "\
---- module::test_append stdout ----
thread 'module::test_append' panicked at src/lib.rs:10:5:
stdout content here

---- module::test_append stderr ----
stderr content here

failures:
    module::test_append

test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
";
        let details = parse_failure_details(input);
        let block = details
            .get("module::test_append")
            .expect("block must be keyed by test name");
        assert!(
            block.contains("stdout content here"),
            "stdout body must be present: {block}"
        );
        assert!(
            block.contains("stderr content here"),
            "stderr body must be appended: {block}"
        );
    }

    #[test]
    fn test_parse_failure_details_multi_failure_transcript() {
        // Multiple distinct failing tests: each gets its own entry in the map.
        let input = "\
---- crate::tests::test_one stdout ----
panic in test_one

---- crate::tests::test_two stdout ----
panic in test_two

failures:
    crate::tests::test_one
    crate::tests::test_two

test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out
";
        let details = parse_failure_details(input);
        assert_eq!(details.len(), 2, "must have one entry per failing test");
        assert!(
            details
                .get("crate::tests::test_one")
                .is_some_and(|b| b.contains("panic in test_one")),
            "test_one detail must be populated"
        );
        assert!(
            details
                .get("crate::tests::test_two")
                .is_some_and(|b| b.contains("panic in test_two")),
            "test_two detail must be populated"
        );
    }

    #[test]
    fn test_tier2_panic_line_survives_rendering() {
        // The exact Addendum-2 repro: stable cargo test output piped through
        // the Tier-2 regex path must keep the panic diagnostic in the render.
        let input = load_fixture("test", "cargo_panic_char_boundary.txt");
        let result = try_parse_regex(&input).expect("Tier-2 parse must succeed");
        assert_eq!(result.summary.fail, 1);
        let rendered = format!("{result}");
        assert!(
            rendered.contains("panicked at"),
            "panic line must be visible in compressed output: {rendered}"
        );
        assert!(
            rendered.contains("char boundary"),
            "panic message must be visible: {rendered}"
        );
    }

    #[test]
    fn test_tier2_context_safety_net_when_no_blocks() {
        // Failures present but no `---- name stdout ----` blocks: the raw
        // failure section is attached as context instead of being dropped.
        let input = "\
running 2 tests
test a::t1 ... ok
test a::t2 ... FAILED

error: something went wrong without a capture block

test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out
";
        let result = try_parse_regex(input).expect("Tier-2 parse must succeed");
        assert!(result.context.is_some(), "context safety net must engage");
        let rendered = format!("{result}");
        assert!(
            rendered.contains("--- failure context ---"),
            "context banner must render: {rendered}"
        );
    }

    #[test]
    fn test_tier2_no_double_print_when_details_exist() {
        let input = load_fixture("test", "cargo_panic_char_boundary.txt");
        let result = try_parse_regex(&input).expect("Tier-2 parse must succeed");
        assert!(
            result.context.is_none(),
            "context must be skipped when per-test details parsed"
        );
        let rendered = format!("{result}");
        assert_eq!(
            rendered
                .matches("byte index 5 is not a char boundary")
                .count(),
            1,
            "panic must appear exactly once: {rendered}"
        );
    }

    #[test]
    fn test_tier2_regression_tier1_json_still_populates_entries() {
        // Tier-1 JSON path must still populate entries (regression guard).
        let input = load_fixture("test", "cargo_fail.json");
        let result = try_parse_json(&input);
        assert!(result.is_some(), "Tier-1 JSON parse must succeed");
        let result = result.unwrap();
        assert!(
            !result.entries.is_empty(),
            "Tier-1 entries must not be empty after Tier-2 changes"
        );
    }

    // ========================================================================
    // build_cargo_args (A2 contract — pure helper, no process spawning)
    // ========================================================================

    #[test]
    fn test_build_cargo_args_nextest_no_test_prefix() {
        // For nextest, args already lead with "nextest run …" — no "test" prefix.
        let args = vec![
            "nextest".to_string(),
            "run".to_string(),
            "-p".to_string(),
            "x".to_string(),
        ];
        let result = build_cargo_args(&args, true);
        assert_eq!(
            result,
            vec!["nextest", "run", "-p", "x"],
            "nextest must not prepend 'test'"
        );
    }

    #[test]
    fn test_build_cargo_args_standard_prepends_test() {
        // For standard cargo test, "test" is prepended.
        let args = vec!["-p".to_string(), "x".to_string()];
        let result = build_cargo_args(&args, false);
        assert_eq!(
            result,
            vec!["test", "-p", "x"],
            "standard cargo test must prepend 'test'"
        );
    }

    #[test]
    fn test_build_cargo_args_nextest_empty_args() {
        // Edge case: bare "skim cargo nextest" → cargo gets no sub-command →
        // nextest's own error message (visible, not blank — #317 fail-loud).
        let args: Vec<String> = vec![];
        let result = build_cargo_args(&args, true);
        assert!(result.is_empty(), "empty nextest args must stay empty");
    }

    #[test]
    fn test_build_cargo_args_standard_empty_args() {
        // Edge case: bare "skim cargo test" → cargo test with no filter.
        let args: Vec<String> = vec![];
        let result = build_cargo_args(&args, false);
        assert_eq!(
            result,
            vec!["test"],
            "empty standard args must just be 'test'"
        );
    }

    // ========================================================================
    // F2c regression guard — `cargo test --test nextest` must not misroute
    // ========================================================================

    #[test]
    fn test_cargo_test_dash_test_nextest_is_not_nextest_path() {
        // Regression guard (F2c / A2 contract): `cargo test --test nextest` must
        // NOT be treated as a nextest invocation.
        //
        // After the A1 fix, `dispatch_cargo`'s "test" arm always threads
        // is_nextest=false directly into cargo::run — no positional-arg sniff
        // occurs. This test calls build_cargo_args with is_nextest=false (the
        // value dispatch always sends) and asserts the correct standard-test argv.
        let runner_args = vec!["--test".to_string(), "nextest".to_string()];
        // is_nextest is threaded from dispatch_cargo "test" arm — never re-derived.
        let is_nextest = false;
        let argv = build_cargo_args(&runner_args, is_nextest);
        assert_eq!(
            argv,
            vec!["test", "--test", "nextest"],
            "cargo test --test nextest must build argv [\"test\", \"--test\", \"nextest\"]; \
             got {argv:?}"
        );
    }

    #[test]
    fn test_cargo_test_nextest_bare_positional_no_misroute() {
        // Regression guard (A1): `cargo test nextest` (bare positional test-name
        // filter, a valid cargo test invocation) must NOT misroute to the nextest
        // path just because the filter token happens to equal "nextest".
        //
        // dispatch_cargo receives args=["test","nextest"], strips "test" at idx=0,
        // and calls cargo::run(["nextest"], is_nextest=false, ...) directly — never
        // re-derives is_nextest from runner_args.first().  This test drives the
        // real production helper (build_cargo_args) with those exact inputs and
        // asserts the final cargo argv is ["test","nextest"], not ["nextest"]
        // (which would misroute to `cargo nextest`).
        let runner_args = vec!["nextest".to_string()];
        // is_nextest=false: dispatch_cargo "test" arm always threads this value.
        let is_nextest = false;
        let argv = build_cargo_args(&runner_args, is_nextest);
        assert_eq!(
            argv,
            vec!["test", "nextest"],
            "cargo test nextest: bare-positional filter must build cargo argv \
             [\"test\",\"nextest\"] (standard test), not [\"nextest\"] \
             (misrouted to cargo nextest); got {argv:?}"
        );
    }

    // ========================================================================
    // cargo_expected_exit_codes (nextest-writes-to-stderr contract)
    // ========================================================================

    #[test]
    fn test_expected_exit_codes_standard_is_101() {
        // libtest writes results to stdout; 101 = "tests failed" → compress.
        assert_eq!(
            cargo_expected_exit_codes(false),
            &[101],
            "standard cargo test must treat 101 as a compressible test failure"
        );
    }

    #[test]
    fn test_expected_exit_codes_nextest_is_empty() {
        // nextest writes its whole report (including exit-100 failures) to stderr,
        // so NO exit may be routed into the stdout-keyed compress path — that path
        // blanks (empty-stdout net-savings baseline) or mis-counts (per-process
        // embedded libtest summary). Every non-zero nextest exit must forward raw.
        assert!(
            cargo_expected_exit_codes(true).is_empty(),
            "nextest must declare no expected failure codes so failures forward raw \
             (full, accurate report on stderr) instead of being blanked or mis-summarised"
        );
    }

    #[test]
    fn the_stdout_of_a_passed_run_is_a_proof_without_an_exit_code() {
        let run = |stdout: &str| CommandOutput {
            stdout: stdout.to_string(),
            stderr: String::new(),
            exit_code: None,
            duration: std::time::Duration::ZERO,
        };
        let complete = |stdout: &str| match parse_impl(&run(stdout), false) {
            ParseResult::Degraded(result, _) => result.is_complete(),
            _ => false,
        };
        let passed = "\nrunning 1 test\ntest a ... ok\n\ntest result: ok. 1 passed; \
                      0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";

        assert!(complete(passed));
        assert!(!complete(&format!("{passed}test b ... FAILED\n")));
        assert!(!complete(&"printed\n".repeat(11)));
    }
}
