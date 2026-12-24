//! Shared helpers for test parser Tier-2 fallback paths.
//!
//! Provides [`scrape_failures`] which extracts failing test entries from
//! plain-text runner output when JSON parsing is unavailable, and
//! [`try_read_stdin`] which combines the stdin guard (via
//! [`crate::cmd::should_read_stdin`]), chunked read, and whitespace-only check
//! into a single call.
//!
//! Also provides [`run_test_runner`] which encapsulates the complete
//! passthrough-check / stdin-or-spawn / parse / emit / stats / analytics
//! pipeline shared by vitest, playwright, cypress, swift, and dotnet.

use std::io;
use std::process::ExitCode;
use std::sync::LazyLock;
use std::time::Instant;

use regex::Regex;

use crate::cmd::execution::{
    ExitSource, OutputFormat, emit_hidden_warnings_if_due, emit_signal_notice_if_due,
    exit_code_from_status, raw_unless_failure_is_shown,
};
use crate::output::ParseResult;
use crate::output::canonical::{ReportsFailure, TestEntry, TestOutcome, TestResult, TestSummary};
use crate::runner::{CommandOutput, CommandRunner};

use super::report_file::{ReportFile, ReportToFile};

// ============================================================================
// Shared run_test_runner pipeline
// ============================================================================

/// Argument-preparation strategy for a test runner command.
///
/// Groups the two argument-transformation closures passed to [`run_test_runner`]
/// so that call sites name each closure explicitly rather than relying on
/// positional order (which is easy to confuse when both have identical types).
///
/// - `passthrough` — called on the `SKIM_PASSTHROUGH` path. MUST NOT inject
///   reporter/logger flags; it may only prepend the required subcommand token.
/// - `normal` — called on the normal spawn path to inject reporter flags (e.g.
///   `--reporter=json`, `--logger trx`).
pub(super) struct ArgPreparation<F, G>
where
    F: Fn(&[String]) -> Vec<String>,
    G: Fn(&[String]) -> Vec<String>,
{
    /// Args transformation for `SKIM_PASSTHROUGH` mode — subcommand only, no flags.
    pub passthrough: F,
    /// Args transformation for the normal spawn path — subcommand + reporter flags.
    pub normal: G,
}

/// Configuration for a test runner command.
///
/// Used by [`run_test_runner`] to spawn the test process. Each field controls
/// a specific aspect of how the command is launched.
///
/// Note: this struct deliberately omits a `synthesize_success_line` field.
/// `go test` and `dotnet test` always emit structured output on success (JSON
/// counters / TRX summary), so there is no blank-output-on-success gap to fill.
pub(super) struct TestRunnerConfig<'a> {
    /// The binary name to invoke (e.g. `"vitest"`, `"swift"`, `"dotnet"`).
    pub program: &'a str,
    /// The form of the tool's text (jest and vitest share one).
    pub kind: TestKind,
    /// Human-readable install hint emitted in the error when the binary is not
    /// found (e.g. `"Install vitest locally (npm install -D vitest)"`).
    pub install_hint: &'a str,
    /// When `true`, fall back to `npx <program>` if the binary is not in PATH
    /// (appropriate for Node.js tools: vitest, jest, playwright, cypress).
    pub node_fallback: bool,
    /// Extra environment variables to set when spawning the process. Pass `&[]`
    /// if none are needed.
    pub env_overrides: &'a [(&'a str, &'a str)],
    /// Set for a tool that writes its JSON report to a file for skim. `None` if the
    /// tool prints its report, or if the user chose where it goes.
    pub report_to_file: Option<ReportToFile>,
}

/// Orchestrate the full test-runner pipeline.
///
/// Handles in order:
/// 1. Passthrough mode — if `SKIM_PASSTHROUGH=1`, forwards raw output and
///    returns immediately.
/// 2. Stdin — if the caller has piped stdin (`try_read_stdin`), use that as
///    the raw output.
/// 3. Spawn — otherwise, spawn the process via `spawn_runner`. With
///    `report_to_file`, read the report from its file.
/// 4. Parse — call `parse_fn` on the raw output string.
/// 5. Emit — print parsed result to stdout, emit tier markers to stderr, and
///    call [`emit_failure_context`] when failures are present, except for JSON
///    that only skim asked for and that the summary replaces. A report in a file
///    never shows: the stdout of the tool follows its summary. The stderr of a
///    failed process goes to stderr, after the body. For a process that passed,
///    one line before the summary counts the warnings of its stderr.
/// 6. Stats — emit token-reduction stats when `show_stats` is `true`.
/// 7. Analytics — record usage via [`crate::analytics::try_record_command`].
///
/// `arg_prep` groups the two argument-transformation closures (see [`ArgPreparation`]).
/// The `passthrough` closure MUST NOT inject reporter/logger flags. For runners that
/// require a subcommand token (e.g. playwright "test", cypress "run"), it should
/// prepend that token and nothing else. For runners with no required subcommand
/// (e.g. vitest, jest), use `|a| a.to_vec()`.
/// The `normal` closure injects reporter flags for the normal spawn path
/// (e.g. `--reporter=json`). It is `Fn` rather than `FnOnce` because the borrow
/// checker requires a shared reference.
///
/// `parse_fn` is `FnOnce` because it is called exactly once and may capture
/// owned state (e.g. closures that embed TRX detection for dotnet).
///
/// # Exit-code semantics
///
/// The exit code of a spawned process is the exit code of skim, whatever the
/// parser counts. Piped text has none, so [`piped_text_failed`] decides.
pub(super) fn run_test_runner<F, G>(
    config: &TestRunnerConfig<'_>,
    args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
    arg_prep: ArgPreparation<F, G>,
    parse_fn: impl FnOnce(&str) -> ParseResult<TestResult>,
) -> anyhow::Result<ExitCode>
where
    F: Fn(&[String]) -> Vec<String>,
    G: Fn(&[String]) -> Vec<String>,
{
    // Passthrough mode: bypass compression, run the raw command and forward output.
    if crate::cmd::is_passthrough_mode() {
        let piped = try_read_stdin(args)?;
        return run_passthrough(
            config.program,
            args,
            piped,
            arg_prep.passthrough,
            |arg_refs| spawn_runner_raw(config, arg_refs),
        );
    }

    let start = Instant::now();

    // Prefer stdin if piped; otherwise spawn the process.
    let mut skim_added_a_flag = false;
    let mut report = None;
    let mut report_written = false;
    let (raw_output, stderr, exit_source) = if let Some(text) = try_read_stdin(args)? {
        (text, String::new(), ExitSource::Stdin)
    } else {
        let mut prepared = (arg_prep.normal)(args);
        let report_file = config.report_to_file.and_then(ReportFile::create);
        prepared.extend(report_file.iter().flat_map(ReportFile::flags));
        skim_added_a_flag = prepared.len() > (arg_prep.passthrough)(args).len();
        let mut output = spawn_runner(config, &prepared)?;
        if let Some(file) = report_file {
            let read = file.take(&output.stdout);
            output.stdout = read.stdout;
            report = read.report;
            report_written = read.written;
        }
        let source = ExitSource::Process(output.exit_code);
        (text_to_parse(&output), output.stderr, source)
    };
    emit_signal_notice_if_due(true, config.program, exit_source);

    let (report, parsed) = match report {
        // The whole stdout follows the summary of a report in a file.
        Some((text, summary)) => (Some(text), ParseResult::Full(summary.complete_if(true))),
        // A short text is in the failure context as a whole.
        None => {
            let parsed = parse_fn(&raw_output).map(|summary| {
                let proof = summary.is_complete() || context_shows_the_rest(&raw_output, |_| false);
                summary.complete_if(proof)
            });
            (None, parsed)
        }
    };
    let failed = exit_source.failed(|| piped_text_failed(&parsed, config.kind, &raw_output));
    let code = exit_source.code(failed);
    let result = raw_unless_failure_is_shown(parsed, failed, || raw_output.clone());

    // Track the effective analytics tier; may be overridden to "passthrough"
    // if the net-savings guard fires on the Full/Degraded arm.
    let mut effective_tier = result.tier_name();

    match &result {
        ParseResult::Full(test_result) | ParseResult::Degraded(test_result, _) => {
            let _ = result.emit_markers(&mut io::stderr().lock());

            // The hint goes before the summary and the failure context, so a
            // harness that shows only the start of a large output still shows it.
            if failed {
                emit_failure_hint(code.into());
            }

            // Net-savings guard (Cluster C / #317):
            // "raw" baseline = raw_output (stdout+stderr, ANSI-stripped). The stderr
            // of a failed run follows both views, so it is in neither side.
            // Exempt: already-passthrough tier (handled in the arm below).
            // Preserve emit_failure_context — it writes to stdout AFTER the
            // main result, and reads from raw_output (not the compressed string),
            // so it is unaffected by whether we emit compressed or raw here.
            // A result from a report file always stays: raw_output does not have it.
            let compressed_str = test_result.to_string();
            let decision = if report.is_some() {
                crate::cmd::execution::SavingsDecision::Keep
            } else {
                crate::cmd::execution::savings_decision(&raw_output, &compressed_str)
            };
            match decision {
                crate::cmd::execution::SavingsDecision::Keep => {
                    if !failed {
                        emit_hidden_warnings_if_due(
                            config.program,
                            OutputFormat::Text,
                            &crate::output::strip_ansi_cow(&stderr),
                            &compressed_str,
                        );
                    }
                    if crate::cmd::execution::write_line_to_stdout(&compressed_str)?
                        == crate::cmd::execution::StdoutStatus::PipeClosed
                    {
                        return Ok(crate::cmd::execution::pipe_closed_exit());
                    }
                }
                crate::cmd::execution::SavingsDecision::Passthrough => {
                    // Emit raw verbatim; drop the compressed summary.
                    // Record analytics under "passthrough" so the hint stays silent.
                    let (tier, status) = crate::cmd::execution::emit_raw_passthrough(&raw_output)?;
                    if status == crate::cmd::execution::StdoutStatus::PipeClosed {
                        return Ok(crate::cmd::execution::pipe_closed_exit());
                    }
                    effective_tier = tier;
                }
            }

            // The user did not ask for the JSON, and the summary has its failures.
            let only_json = skim_added_a_flag && test_result.replaces_reports;
            let status = if failed && report.is_some() {
                write_failure_context(raw_output.trim_end())?
            } else if failed && !only_json {
                emit_failure_context(&raw_output)?
            } else {
                crate::cmd::execution::StdoutStatus::Written
            };
            if status == crate::cmd::execution::StdoutStatus::PipeClosed {
                return Ok(crate::cmd::execution::pipe_closed_exit());
            }
        }
        ParseResult::Passthrough(raw) => {
            // The tool wrote a report, and this text does not have it.
            if report.is_some() || report_written {
                emit_failure_hint(code.into());
            }
            if !raw.is_empty()
                && crate::cmd::execution::write_line_to_stdout(raw)?
                    == crate::cmd::execution::StdoutStatus::PipeClosed
            {
                return Ok(crate::cmd::execution::pipe_closed_exit());
            }
            let _ = result.emit_markers(&mut io::stderr().lock());
        }
        ParseResult::RawPassthrough => {
            // RawPassthrough: payload-less passthrough — serve raw_output byte-faithfully.
            // Shared plumbing, behavior-preserving: mirrors execution.rs text-mode arm.
            // effective_tier is already "passthrough" from result.tier_name() above.
            let _ = result.emit_markers(&mut io::stderr().lock());
            let (_, status) = crate::cmd::execution::emit_raw_passthrough(&raw_output)?;
            if status == crate::cmd::execution::StdoutStatus::PipeClosed {
                return Ok(crate::cmd::execution::pipe_closed_exit());
            }
        }
    }

    if failed
        && crate::cmd::execution::write_to_stderr(&stderr)?
            == crate::cmd::execution::StdoutStatus::PipeClosed
    {
        return Ok(crate::cmd::execution::pipe_closed_exit());
    }

    // The summary replaces the report and the text. The own text replaces nothing.
    let raw_output = match report {
        Some(report) if !result.is_passthrough() => format!("{report}\n{raw_output}"),
        _ => raw_output,
    };
    if show_stats {
        let (orig, comp) = crate::tokens::count_token_pair(&raw_output, result.content());
        crate::process::report_token_stats(orig, comp, "");
    }

    crate::analytics::try_record_command(
        rec.with_tier(effective_tier),
        raw_output,
        result.content().to_string(),
        crate::cmd::format_analytics_label("test", config.program, &args.join(" ")),
        start.elapsed(),
    );

    Ok(ExitCode::from(code))
}

// ============================================================================
// Failures in piped text
// ============================================================================

/// Whether piped text shows a failed run: the summary counts a failure, or the
/// tool printed a line for one.
pub(super) fn piped_text_failed(
    parsed: &ParseResult<TestResult>,
    kind: TestKind,
    text: &str,
) -> bool {
    let counts_a_failure = matches!(
        parsed,
        ParseResult::Full(r) | ParseResult::Degraded(r, _) if r.reports_failure()
    );
    counts_a_failure || text_shows_failure(text, kind)
}

/// Whether `text` has a line that the tool prints for a failed test or run.
///
/// Each pattern has the form of such a line, so a test name with `failed` in it
/// or a count of 0 is not a failure.
fn text_shows_failure(text: &str, kind: TestKind) -> bool {
    let lines = match kind {
        TestKind::Cargo => {
            r"^(?:test .+ \.\.\. FAILED|test result: FAILED\.|error: (?:test failed, to rerun|could not compile |\d+ targets? failed|test run failed)|\s*(?:FAIL|TIMEOUT|ABORT|SIG[A-Z]+) \[|\s*Summary \[.*\b[1-9]\d* (?:failed|timed out)\b)"
        }
        TestKind::Pytest => {
            r"^(?:(?:FAILED|ERROR) \S+(?:\.py|::)|\S+::.* (?:FAILED|ERROR)\s*(?:\[ *\d+%\]\s*)?$|=*\s*(?:\d+ \w+, )*[1-9]\d* (?:failed|errors?)\b.* in [\d.]+s|FAIL Required test coverage|ERROR: Coverage failure)"
        }
        TestKind::Go => r"^(?:\s*--- FAIL: |FAIL(?:\t|\s*$))",
        TestKind::Vitest => {
            r"^\s*(?:FAIL\s+\S|[✕✗×]\s|(?:Tests:?|Test Suites:|Test Files)\s+(?:\d+ \w+(?:, | \| ))*[1-9]\d* failed\b|Errors\s+[1-9]\d* errors?\s*$)"
        }
        // Not the `✘` lines: the next try of the same test can pass.
        TestKind::Playwright => {
            r"^\s*[1-9]\d* (?:(?:failed|interrupted)\s*$|errors? (?:was|were) not a part of any test)"
        }
        TestKind::Cypress => r"^\W*(?:Failing:\s+[1-9]|[1-9]\d* (?:failing\s*$|of \d+ failed\b))",
        TestKind::Dotnet => {
            r"^\s+Failed\s+\S.*\[[<\d]|\bFailed:\s*[1-9]\d*,\s*Passed:|: error (?:[A-Z]+\d*)?: |[Tt]est [Rr]un (?:was )?[Aa]borted|^Test Run Failed|^Build FAILED"
        }
        TestKind::Swift => {
            r"^(?:Test (?:Case|Suite) '.+' failed\b|\S+ +(?:Test|Suite) .* failed after [\d.]+ seconds(?: with .*)?\.\s*$|\S.*\.swift:\d+:\d+: error: |error: )"
        }
    };
    let text = crate::output::strip_ansi_cow(text);
    let shows_failure = Regex::new(&format!("(?m){lines}"))
        .expect("valid failure lines")
        .is_match(&text);
    shows_failure || (matches!(kind, TestKind::Swift) && super::swift::stopped_in_a_suite(&text))
}

/// The text to parse, without ANSI escape codes.
///
/// The stderr of a failed child always shows as the child wrote it, so it is not
/// a part of the text. A run that passed gives both streams as one text.
pub(super) fn text_to_parse(output: &CommandOutput) -> String {
    if ExitSource::Process(output.exit_code).child_failed() {
        crate::output::strip_ansi(&output.stdout)
    } else {
        crate::output::strip_ansi(&crate::cmd::combine_output(output))
    }
}

/// Spawn the test runner for the normal (non-passthrough) path of
/// [`run_test_runner`].
fn spawn_runner(config: &TestRunnerConfig<'_>, args: &[String]) -> anyhow::Result<CommandOutput> {
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let runner = CommandRunner::new();
    if config.node_fallback {
        runner.run_with_node_fallback(config.program, &arg_refs)
    } else if config.env_overrides.is_empty() {
        runner.run(config.program, &arg_refs)
    } else {
        runner.run_with_env(config.program, &arg_refs, config.env_overrides)
    }
    .map_err(|e| {
        anyhow::anyhow!(
            "failed to run {}: {e}\nHint: {}",
            config.program,
            config.install_hint
        )
    })
}

/// Spawn the test runner for the passthrough path, returning a [`CommandOutput`].
///
/// Does NOT combine or strip — passthrough forwards the raw process output.
fn spawn_runner_raw(
    config: &TestRunnerConfig<'_>,
    arg_refs: &[&str],
) -> anyhow::Result<CommandOutput> {
    let runner = CommandRunner::new();
    if config.node_fallback {
        runner.run_with_node_fallback(config.program, arg_refs)
    } else if config.env_overrides.is_empty() {
        runner.run(config.program, arg_refs)
    } else {
        runner.run_with_env(config.program, arg_refs, config.env_overrides)
    }
    .map_err(|e| {
        anyhow::anyhow!(
            "failed to run {}: {e}\nHint: {}",
            config.program,
            config.install_hint
        )
    })
}

// ============================================================================

/// Identifies which test runner produced the text being scraped.
///
/// Each runner has a distinct output format for failed tests, so kind-sensitive
/// regex patterns are required to avoid false positives across runners.
///
/// Only `Cargo`, `Vitest`, and `Cypress` read the names of failed tests with
/// [`scrape_failures`]. The other parsers read them with their own patterns.
#[derive(Debug, Clone, Copy)]
pub(super) enum TestKind {
    /// `cargo test` plain-text format: `test <path> ... FAILED`
    Cargo,
    /// `pytest` plain-text format: `FAILED tests/test_foo.py::test_bar - ...`
    Pytest,
    /// `go test` plain-text format: `--- FAIL: TestFoo (0.01s)`
    Go,
    /// `vitest` / `jest` plain-text format: `✕ <describe> > <name>` or `✗ <name>`
    Vitest,
    /// `cypress run` text format: failure names scraped from indented lines
    Cypress,
    /// `playwright test` text format: `  1 failed`
    Playwright,
    /// `dotnet test` text format: `  Failed Ns.Class.Method [2 ms]`
    Dotnet,
    /// `swift test` text format of XCTest and Swift Testing
    Swift,
}

/// Per-kind failure patterns — compiled once.
static RE_CARGO_FAIL: LazyLock<Regex> = LazyLock::new(|| {
    // `test my_module::test_foo ... FAILED`
    Regex::new(r"^test\s+(\S+)\s+\.\.\.\s+FAILED").expect("valid cargo fail regex")
});

static RE_PYTEST_FAIL: LazyLock<Regex> = LazyLock::new(|| {
    // `FAILED tests/test_math.py::test_divide - ZeroDivisionError`
    Regex::new(r"^FAILED\s+(\S+)").expect("valid pytest fail regex")
});

static RE_GO_FAIL: LazyLock<Regex> = LazyLock::new(|| {
    // `--- FAIL: TestFoo (0.01s)`
    Regex::new(r"^--- FAIL:\s+(\S+)\s+\(").expect("valid go fail regex")
});

static RE_CYPRESS_FAIL: LazyLock<Regex> = LazyLock::new(|| {
    // Cypress mocha text: `    N) test name` (numbered failure list)
    Regex::new(r"^\s+\d+\)\s+(.+)$").expect("valid cypress fail regex")
});

static RE_VITEST_FAIL: LazyLock<Regex> = LazyLock::new(|| {
    // AD-TEST-19 (2026-04-11): `^\s*` prefix added so real vitest output like
    // `   × divides by zero` matches. Without `\s*` the regex anchors at
    // column 0 and silently misses all indented failure lines. The fix was
    // surfaced by scrutinizer review (commit ea4e52f).
    //
    // `✕ describe > it name`, `✗ test name`, or `× test name` — with optional
    // leading whitespace because vitest and jest indent failing-test lines.
    // Example real output: `   × divides by zero`.
    Regex::new(r"^\s*[✕✗×]\s+(.+?)$").expect("valid vitest fail regex")
});

/// Try to read piped stdin, returning `Some(content)` only when there is
/// non-whitespace data to process.
///
/// Combines three steps that all test parsers previously duplicated:
/// 1. [`should_read_stdin`] guard — if false, return `Ok(None)` immediately.
/// 2. [`crate::cmd::read_stdin_bounded`] — propagate I/O errors via `?`.
/// 3. Whitespace check — `bytes().any(|b| !b.is_ascii_whitespace())` for
///    short-circuit on the first non-whitespace byte; returns `Ok(None)` when
///    the pipe is empty so callers fall through to the spawn path.
///
/// Returns `Ok(Some(content))` when there is content to parse, `Ok(None)` when
/// the guard is false or the pipe is empty/whitespace-only.
pub(super) fn try_read_stdin(args: &[String]) -> anyhow::Result<Option<String>> {
    if !crate::cmd::should_read_stdin(args) {
        return Ok(None);
    }
    let content = crate::cmd::read_stdin_bounded()?;
    if content.bytes().any(|b| !b.is_ascii_whitespace()) {
        Ok(Some(content))
    } else {
        Ok(None)
    }
}

/// Run the passthrough path for a test runner.
///
/// Handles the two sub-cases of SKIM_PASSTHROUGH mode for test runners:
/// 1. Piped stdin — print the raw content and return FAILURE (no exit code available).
/// 2. Spawn mode — run the command via `run_cmd` and forward the combined output.
///
/// # Stdin path always returns FAILURE
///
/// When input arrives from stdin, no process exit code is available — skim does not
/// know whether the upstream command succeeded or failed. `FAILURE` is returned as a
/// conservative default so that callers in a pipeline treat ambiguous output as an
/// error rather than silently swallowing it. Full exit-code semantics are only
/// available on the spawn path (sub-case 2).
///
/// `program` is the name for the notice about a signal.
/// `piped` is the text of [`try_read_stdin`].
/// `prepare_args` transforms the user args into the final argument list that
/// `run_cmd` receives (e.g., adding `--reporter=json` or `--tb=short`).
/// `run_cmd` receives the prepared args as `&[&str]` and returns a `CommandOutput`.
pub(super) fn run_passthrough(
    program: &str,
    args: &[String],
    piped: Option<String>,
    prepare_args: impl FnOnce(&[String]) -> Vec<String>,
    run_cmd: impl FnOnce(&[&str]) -> anyhow::Result<CommandOutput>,
) -> anyhow::Result<ExitCode> {
    if let Some(raw) = piped {
        if crate::cmd::execution::write_to_stdout(&raw)?
            == crate::cmd::execution::StdoutStatus::PipeClosed
        {
            return Ok(crate::cmd::execution::pipe_closed_exit());
        }
        return Ok(ExitCode::FAILURE);
    }
    let final_args = prepare_args(args);
    let arg_refs: Vec<&str> = final_args.iter().map(String::as_str).collect();
    let output = run_cmd(&arg_refs)?;
    emit_signal_notice_if_due(false, program, ExitSource::Process(output.exit_code));
    if crate::cmd::execution::write_to_stdout(&crate::cmd::combine_output(&output))?
        == crate::cmd::execution::StdoutStatus::PipeClosed
    {
        return Ok(crate::cmd::execution::pipe_closed_exit());
    }
    Ok(ExitCode::from(exit_code_from_status(output.exit_code)))
}

/// Extract failing test entries from plain-text runner output when JSON parsing
/// is unavailable (Tier 2 fallback).
///
/// # Design decision (Commit 2, 2026-04-11)
/// All four test handlers previously returned `vec![]` from their Tier-2 regex
/// paths, so LLMs saw `FAIL: 2` with zero failing-test names. Scraping names
/// additively preserves the name signal without inflating Tier-1 complexity.
/// Durations and messages stay `None` in Tier-2 — they would require parsing
/// the runner's full output format, which is precisely what Tier-1 JSON exists
/// to avoid.
///
/// Failing test names are diagnostics — every one is scraped (#317). The
/// entries are a subset of input already bounded by the runner's output cap,
/// so no unbounded allocation is possible.
pub(super) fn scrape_failures(text: &str, kind: TestKind) -> Vec<TestEntry> {
    // Strip ANSI escape codes so color-enabled output (e.g. pytest --color=yes,
    // vitest with TTY detected) does not break pattern matching.
    //
    // Fast-path: when the caller has already stripped ANSI (no ESC bytes remain),
    // borrows the slice directly — no allocation. This eliminates the double-strip
    // in `vitest::try_parse_regex`, which strips ANSI before calling here.
    let cleaned = crate::output::strip_ansi_cow(text);

    let re = match kind {
        TestKind::Cargo => &*RE_CARGO_FAIL,
        TestKind::Pytest => &*RE_PYTEST_FAIL,
        TestKind::Go => &*RE_GO_FAIL,
        TestKind::Vitest => &*RE_VITEST_FAIL,
        TestKind::Cypress => &*RE_CYPRESS_FAIL,
        TestKind::Playwright | TestKind::Dotnet | TestKind::Swift => return Vec::new(),
    };

    let mut entries: Vec<TestEntry> = Vec::new();
    for line in cleaned.lines() {
        if let Some(caps) = re.captures(line) {
            let name = caps[1].trim().to_string();
            if !name.is_empty() {
                entries.push(TestEntry {
                    name,
                    outcome: TestOutcome::Fail,
                    detail: None,
                });
            }
        }
    }

    entries
}

// ============================================================================
// Raw failure context helpers
// ============================================================================

/// Tail lines kept as a fallback when no failure marker is found, and as the
/// recap block after a loud elision.
pub(super) const MAX_FAILURE_CONTEXT_LINES: usize = 50;

/// A failure section at or under this many lines is returned whole (#317).
const FAILURE_CONTEXT_WHOLE_THRESHOLD: usize = 350;

/// Head lines kept when the failure section exceeds the threshold. The first
/// failure marker is inside the head by construction (the section starts at it).
const FAILURE_CONTEXT_HEAD_LINES: usize = 300;

/// Lines that mark the start of failure diagnostics across the supported
/// runners (cargo, go, pytest, vitest/jest, dotnet). A false-early match only
/// WIDENS the section — never loses the real error below it.
///
/// Pytest prints a coverage failure before or after its failed tests, and not
/// in one of them.
const FAILURE_MARKERS: &[&str] = &[
    "Coverage failure:",
    "coverage: platform ",
    "FAILED",
    "--- FAIL:",
    "panicked at",
    "failures:",
    "AssertionError",
    "error[",
    "✕",
    "✗",
];

/// Extract the failure-diagnostic section from raw test-runner output (#317).
///
/// The section runs from the FIRST failure-marker line to the end of output:
/// - section ≤ 350 lines → returned whole (compress, never truncate);
/// - longer → head(300) — which contains the first error by construction —
///   then a loud [`crate::output::elision_marker`], then the last 50 lines
///   (the runners' recap block).
/// - no marker found → last 50 lines (legacy tail fallback).
///
/// Returns `None` when the output is empty/whitespace.
pub(super) fn failure_context_body(raw_output: &str) -> Option<String> {
    let cleaned = crate::output::strip_ansi_cow(raw_output);
    let section = failure_section(&cleaned);

    if section.trim().is_empty() {
        return None;
    }

    let total = section.lines().count();
    if total <= FAILURE_CONTEXT_WHOLE_THRESHOLD {
        return Some(section.trim_end().to_string());
    }

    let head: Vec<&str> = section.lines().take(FAILURE_CONTEXT_HEAD_LINES).collect();
    let tail = last_n_lines(section, MAX_FAILURE_CONTEXT_LINES);
    let shown = FAILURE_CONTEXT_HEAD_LINES + MAX_FAILURE_CONTEXT_LINES;
    let marker = crate::output::elision_marker(shown, total, "lines")
        .expect("elision: head+tail < total by construction (total > FAILURE_CONTEXT_WHOLE_THRESHOLD = 350, shown = 350)");

    Some(format!(
        "{}\n{}\n{}",
        head.join("\n"),
        marker,
        tail.trim_end()
    ))
}

/// The text from the first failure marker to the end, or the last lines.
fn failure_section(cleaned: &str) -> &str {
    cleaned
        .lines()
        .find(|line| FAILURE_MARKERS.iter().any(|m| line.contains(m)))
        .map(|first_marker_line| &cleaned[offset_in(cleaned, first_marker_line)..])
        .unwrap_or_else(|| last_n_lines(cleaned, MAX_FAILURE_CONTEXT_LINES))
}

/// Where `part`, a slice of `text`, starts.
fn offset_in(text: &str, part: &str) -> usize {
    part.as_ptr() as usize - text.as_ptr() as usize
}

/// Whether the failure context ([`failure_context_body`]) shows each line that
/// the parser does not know.
///
/// `known` gets the lines in order. It accepts a line that the summary holds, and
/// a line with a form that never tells a cause.
pub(super) fn context_shows_the_rest(
    raw_output: &str,
    mut known: impl FnMut(&str) -> bool,
) -> bool {
    let cleaned = crate::output::strip_ansi_cow(raw_output);
    let section = failure_section(&cleaned);
    let start = offset_in(&cleaned, section);
    let cut = if section.lines().count() <= FAILURE_CONTEXT_WHOLE_THRESHOLD {
        0..0
    } else {
        let head = section.lines().nth(FAILURE_CONTEXT_HEAD_LINES);
        let tail = last_n_lines(section, MAX_FAILURE_CONTEXT_LINES);
        head.map_or(start, |line| offset_in(&cleaned, line))..offset_in(&cleaned, tail)
    };
    cleaned.lines().all(|line| {
        let at = offset_in(&cleaned, line);
        let shown = at >= start && !cut.contains(&at);
        known(line) || shown || line.trim().is_empty()
    })
}

/// Write the hint that the output is not the full output to stderr.
///
/// Call it BEFORE the summary and the failure context: an agent harness can
/// join stdout and stderr in write order and show only the start of a large
/// output, so a hint written after them can be hidden. The caller pairs it
/// with [`emit_failure_context`] under the same failure condition.
///
/// `exit_code` is the actual process exit code (e.g. `1` for test failures,
/// `2` for compilation errors in `go test`), so the caller knows the precise
/// exit status to reproduce.
pub(super) fn emit_failure_hint(exit_code: i32) {
    // ADR-011 class 1. A closed stderr is no reason to fail the command.
    let _ = crate::cmd::execution::write_line_to_stderr(&crate::output::compressed_output_hint(
        exit_code,
    ));
}

/// Append raw failure context to stdout.
///
/// Called by test-runner handlers (vitest, go, …) when `summary.fail > 0` so
/// the agent can read the actual error messages without re-running with
/// `SKIM_PASSTHROUGH=1`. The caller wrote the hint first
/// ([`emit_failure_hint`]).
///
/// # Parameters
/// - `raw_output`: the full raw output string from the test runner.
pub(super) fn emit_failure_context(
    raw_output: &str,
) -> anyhow::Result<crate::cmd::execution::StdoutStatus> {
    write_failure_context(&failure_context_body(raw_output).unwrap_or_default())
}

/// Write `body` below the line that starts the failure context. A blank body
/// writes nothing.
fn write_failure_context(body: &str) -> anyhow::Result<crate::cmd::execution::StdoutStatus> {
    // Tool output (a slice of the runner's own bytes), so it takes the
    // panic-free sink: `println!` here exits 101 when the reader is gone.
    if !body.trim().is_empty()
        && (crate::cmd::execution::write_line_to_stdout("\n--- failure context ---")?
            == crate::cmd::execution::StdoutStatus::PipeClosed
            || crate::cmd::execution::write_line_to_stdout(body)?
                == crate::cmd::execution::StdoutStatus::PipeClosed)
    {
        return Ok(crate::cmd::execution::StdoutStatus::PipeClosed);
    }
    Ok(crate::cmd::execution::StdoutStatus::Written)
}

/// Return the last `n` lines of `text` as a `&str` slice.
///
/// Scans backward through the bytes looking for newline characters. When the
/// `n`-th newline from the end is found, returns everything after it. Falls
/// back to the full input when `text` has fewer than `n` newlines.
///
/// The returned slice borrows from `text` — no allocation.
pub(super) fn last_n_lines(text: &str, n: usize) -> &str {
    if n == 0 {
        return "";
    }
    let mut count = 0;
    for (i, byte) in text.as_bytes().iter().enumerate().rev() {
        if *byte == b'\n' {
            count += 1;
            if count == n {
                return &text[i + 1..];
            }
        }
    }
    // Fewer than `n` newlines → return the whole input
    text
}

/// Whether each failure that the summary counts has an entry.
pub(super) fn has_each_failure(summary: &TestSummary, entries: &[TestEntry]) -> bool {
    let failed = entries.iter().filter(|e| e.outcome == TestOutcome::Fail);
    failed.count() == summary.fail
}

/// The result of a run that printed JSON reports.
///
/// `reads_all` is the proof of the parser that the text has no failure outside
/// `entries`.
pub(super) fn result_of_reports(
    summary: TestSummary,
    entries: Vec<TestEntry>,
    reads_all: bool,
) -> TestResult {
    let complete = reads_all && has_each_failure(&summary, &entries);
    let each_has_a_text = entries
        .iter()
        .filter(|e| e.outcome == TestOutcome::Fail)
        .all(|e| e.detail.as_ref().is_some_and(|d| !d.trim().is_empty()));
    let mut result = TestResult::new(summary, entries).complete_if(complete);
    result.replaces_reports = complete && each_has_a_text;
    result
}

/// The JSON reports in a text.
pub(super) struct JsonReports<T> {
    pub reports: Vec<T>,
    /// Whether the text holds nothing else: only blank lines, and the lines that
    /// a package manager prints before a script (`> vitest run`).
    pub nothing_else: bool,
}

/// Every JSON report in `text`: the objects that read as a `T` and pass
/// `is_report`, in order.
///
/// A runner can print one report for each spec, and log lines with braces come
/// before, between and after them. So the first `{` is not always a report, and
/// the first report is not always the whole result. A `{` that does not start a
/// `T` is skipped. Work is linear: a failed read stops at the first bad byte, or
/// at serde's nesting limit.
pub(super) fn json_reports<T: serde::de::DeserializeOwned>(
    text: &str,
    is_report: impl Fn(&T) -> bool,
) -> JsonReports<T> {
    let mut reports = Vec::new();
    let mut other_text = String::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find('{') {
        let start = from + offset;
        let mut stream = serde_json::Deserializer::from_str(&text[start..]).into_iter::<T>();
        let (end, report) = match stream.next() {
            Some(Ok(value)) => (
                start + stream.byte_offset(),
                Some(value).filter(|value| is_report(value)),
            ),
            _ => (start + 1, None),
        };
        other_text.push_str(&text[from..if report.is_some() { start } else { end }]);
        reports.extend(report);
        from = end;
    }
    other_text.push_str(&text[from..]);
    let nothing_else = other_text
        .lines()
        .all(|line| line.trim().is_empty() || line.starts_with("> "));
    JsonReports {
        reports,
        nothing_else,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::make_output_full;

    // ========================================================================
    // Failures in piped text (the end-to-end cases: cli_piped_test_reports.rs)
    // ========================================================================

    #[test]
    fn the_words_decide_for_piped_text_only() {
        let failed = ExitSource::Stdin.failed(|| true);
        assert_eq!((failed, ExitSource::Stdin.code(failed)), (true, 1));
        for (status, code) in [(Some(0), 0), (Some(2), 2), (Some(255), 255), (None, 1)] {
            let child = ExitSource::Process(status);
            let failed = child.failed(|| unreachable!("the exit code decides"));
            assert_eq!((failed, child.code(failed)), (code != 0, code));
        }
    }

    /// The forms that the end-to-end cases do not have.
    #[test]
    fn a_line_that_a_tool_prints_for_a_failure_shows() {
        for (kind, text) in [
            (TestKind::Cargo, "        SIGSEGV [   0.006s] a b::c"),
            (TestKind::Cargo, "error: 2 targets failed:"),
            (TestKind::Pytest, "ERROR tests/a.py - ImportError: x"),
            (TestKind::Pytest, "tests/a.py::test_b FAILED      [ 50%]"),
            (
                TestKind::Pytest,
                "ERROR: Coverage failure: total of 50 is less than fail-under=90",
            ),
            (TestKind::Go, "    --- FAIL: TestA/sub (0.00s)"),
            (TestKind::Go, "\u{1b}[31mFAIL\u{1b}[0m\r"),
            (TestKind::Vitest, " Test Files  2 passed | 1 failed (3)"),
            (TestKind::Vitest, "     Errors  1 error"),
            (
                TestKind::Playwright,
                "  1 error was not a part of any test, see above for details",
            ),
            (TestKind::Cypress, "  │ Failing:      1        │"),
            (TestKind::Dotnet, "Test Run Failed."),
            (
                TestKind::Swift,
                "✘ Test \"a b\" failed after 0.001 seconds with 2 issues (including 1 known issue).",
            ),
            (
                TestKind::Swift,
                "error: Exited with unexpected signal code 5",
            ),
        ] {
            assert!(text_shows_failure(text, kind), "{kind:?}: {text}");
        }
    }

    #[test]
    fn a_name_or_a_zero_count_is_no_failure() {
        for (kind, text) in [
            (TestKind::Cargo, "        TRY 1 FAIL [   0.006s] a b::c"),
            (
                TestKind::Cargo,
                "     Summary [   0.010s] 3 tests run: 3 passed, 0 failed, 1 skipped",
            ),
            // The live log of a test that passes, and an expected failure.
            (TestKind::Pytest, "ERROR    root:a.py:5 text"),
            (TestKind::Pytest, "3 passed, 1 xfailed in 0.10s"),
            (TestKind::Go, "    a_test.go:5: FAIL"),
            (TestKind::Vitest, " ✓ a.test.ts > shows 1 failed 2ms"),
            (TestKind::Vitest, "Tests  3 passed | 0 failed | 3 total"),
            (TestKind::Playwright, "  ✓  1 a.spec.ts:3:5 › 1 failed (1s)"),
            (TestKind::Cypress, "  │ Failing:      0        │"),
            (
                TestKind::Dotnet,
                "Passed!  - Failed:     0, Passed:     5, Skipped:     0",
            ),
            (
                TestKind::Swift,
                "✔ Test \"x failed after 3 seconds\" passed after 0.001 seconds.",
            ),
        ] {
            assert!(!text_shows_failure(text, kind), "{kind:?}: {text}");
        }
    }

    // ========================================================================
    // run_passthrough tests (spawn branch)
    //
    // A unit test gives the piped text (here: none), because the stdin of the
    // test program can be a socket that never ends. The stdin branch is covered
    // by E2E tests in
    // cli_e2e_test_parsers (test_vitest_passthrough_* and
    // test_pytest_passthrough_*) which pipe stdin via `write_stdin`.
    // ========================================================================

    #[test]
    fn test_run_passthrough_spawn_exit_zero_returns_success() {
        let code = run_passthrough(
            "tool",
            &[],
            None,
            |a| a.to_vec(),
            |_| Ok(make_output_full("ok output\n", "", Some(0))),
        )
        .expect("run_passthrough should not error");
        assert_eq!(code, ExitCode::SUCCESS);
    }

    #[test]
    fn test_run_passthrough_spawn_exit_nonzero_preserves_code() {
        let code = run_passthrough(
            "tool",
            &[],
            None,
            |a| a.to_vec(),
            |_| Ok(make_output_full("fail output\n", "", Some(2))),
        )
        .expect("run_passthrough should not error");
        // exit code 2 → ExitCode::from(2)
        assert_eq!(code, ExitCode::from(2u8));
    }

    #[test]
    fn test_run_passthrough_spawn_exit_none_returns_failure() {
        // When the command is killed by a signal, exit_code is None.
        // run_passthrough falls back to exit code 1 (FAILURE).
        let code = run_passthrough(
            "tool",
            &[],
            None,
            |a| a.to_vec(),
            |_| Ok(make_output_full("", "", None)),
        )
        .expect("run_passthrough should not error");
        assert_eq!(code, ExitCode::FAILURE);
    }

    #[test]
    fn test_run_passthrough_spawn_prepare_args_is_called() {
        // Verify that prepare_args is invoked: inject a sentinel arg and assert
        // run_cmd receives it.
        let mut received_args: Vec<String> = Vec::new();
        let code = run_passthrough(
            "tool",
            &["base-arg".to_string()],
            None,
            |a| {
                let mut v = a.to_vec();
                v.push("--injected".to_string());
                v
            },
            |arg_refs| {
                received_args = arg_refs.iter().map(|s| s.to_string()).collect();
                Ok(make_output_full("", "", Some(0)))
            },
        )
        .expect("run_passthrough should not error");
        assert!(
            received_args.contains(&"--injected".to_string()),
            "prepare_args sentinel must reach run_cmd: {received_args:?}"
        );
        assert!(
            received_args.contains(&"base-arg".to_string()),
            "original args must be forwarded: {received_args:?}"
        );
        assert_eq!(code, ExitCode::SUCCESS);
    }

    #[test]
    fn test_run_passthrough_spawn_run_cmd_error_propagates() {
        let result = run_passthrough(
            "tool",
            &[],
            None,
            |a| a.to_vec(),
            |_| Err(anyhow::anyhow!("spawn failed: binary not found")),
        );
        assert!(result.is_err(), "error from run_cmd must propagate");
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("spawn failed"),
            "error message should contain spawn context: {msg}"
        );
    }

    #[test]
    fn test_scrape_failures_cargo_basic() {
        let text = "test my_module::test_foo ... FAILED\n\
                    test other::test_bar ... ok\n";
        let entries = scrape_failures(text, TestKind::Cargo);
        assert!(
            !entries.is_empty(),
            "should find at least one failure: {entries:?}"
        );
        assert!(
            entries[0].name.contains("test_foo"),
            "first entry should be test_foo: {:?}",
            entries[0].name
        );
        assert_eq!(entries[0].outcome, TestOutcome::Fail);
    }

    #[test]
    fn test_scrape_failures_pytest_basic() {
        let text = "FAILED tests/test_math.py::test_divide - ZeroDivisionError\n\
                    FAILED tests/test_api.py::test_endpoint\n";
        let entries = scrape_failures(text, TestKind::Pytest);
        assert!(!entries.is_empty(), "should find failures: {entries:?}");
        assert!(
            entries[0].name.contains("test_divide"),
            "first entry: {:?}",
            entries[0].name
        );
    }

    #[test]
    fn test_scrape_failures_go_basic() {
        let text = "--- FAIL: TestFoo (0.01s)\n\
                    --- PASS: TestBar (0.00s)\n";
        let entries = scrape_failures(text, TestKind::Go);
        assert!(!entries.is_empty(), "should find TestFoo: {entries:?}");
        assert!(
            entries[0].name.contains("TestFoo"),
            "entry: {:?}",
            entries[0].name
        );
    }

    #[test]
    fn test_scrape_failures_vitest_basic() {
        let text = "✕ math > adds correctly\n\
                    ✓ math > multiplies\n";
        let entries = scrape_failures(text, TestKind::Vitest);
        assert!(
            !entries.is_empty(),
            "should find vitest failure: {entries:?}"
        );
        assert!(
            entries[0].name.contains("adds correctly"),
            "entry: {:?}",
            entries[0].name
        );
    }

    /// Regression: vitest indents failing-test lines with leading whitespace
    /// (e.g. `   × divides by zero`). The regex must tolerate optional
    /// leading whitespace so real vitest output matches, not just the
    /// hand-crafted unit fixture.
    #[test]
    fn test_scrape_failures_vitest_indented_failure_line() {
        let text = " ❯ src/utils.test.ts (3 tests | 1 failed)\n\
                     ✓ adds numbers\n\
                     ✓ subtracts numbers\n\
                     × divides by zero\n";
        let entries = scrape_failures(text, TestKind::Vitest);
        assert!(
            !entries.is_empty(),
            "indented vitest fail line must match: {entries:?}"
        );
        assert!(
            entries.iter().any(|e| e.name.contains("divides by zero")),
            "entries must contain 'divides by zero': {entries:?}"
        );
    }

    #[test]
    fn test_scrape_failures_ansi_stripped() {
        // Cargo output with ANSI color codes.
        let text = "\x1b[31mtest my_mod::test_colored ... FAILED\x1b[0m\n";
        let entries = scrape_failures(text, TestKind::Cargo);
        assert!(
            !entries.is_empty(),
            "ANSI-stripped output should still match: {entries:?}"
        );
        assert!(
            entries[0].name.contains("test_colored"),
            "name: {:?}",
            entries[0].name
        );
    }

    #[test]
    fn test_scrape_failures_collects_every_failure() {
        // 200 failures — every failing test name is a diagnostic (#317).
        let mut text = String::new();
        for i in 0..200 {
            text.push_str(&format!("test test_{i} ... FAILED\n"));
        }
        let entries = scrape_failures(&text, TestKind::Cargo);
        assert_eq!(
            entries.len(),
            200,
            "all failing test names must be collected: {}",
            entries.len()
        );
    }

    // ========================================================================
    // failure_context_body tests (#317)
    // ========================================================================

    #[test]
    fn test_failure_context_starts_at_first_marker() {
        let mut text = String::new();
        for i in 0..200 {
            text.push_str(&format!("noise line {i}\n"));
        }
        text.push_str("thread 'tests::t' panicked at src/lib.rs:5:9:\n");
        text.push_str("assertion failed: oops\n");
        let body = failure_context_body(&text).expect("must produce a body");
        assert!(
            body.starts_with("thread 'tests::t' panicked at"),
            "section must start at the first failure marker: {body}"
        );
        assert!(body.contains("assertion failed: oops"), "{body}");
        assert!(!body.contains("noise line 199"), "preamble noise excluded");
    }

    #[test]
    fn test_failure_context_whole_section_under_threshold() {
        let mut text = String::from("failures:\n");
        for i in 0..100 {
            text.push_str(&format!("detail {i}\n"));
        }
        let body = failure_context_body(&text).expect("must produce a body");
        for i in 0..100 {
            assert!(body.contains(&format!("detail {i}")), "line {i} missing");
        }
        assert!(
            !body.contains("omitted"),
            "no elision under the threshold: {body}"
        );
    }

    #[test]
    fn test_failure_context_long_section_elides_loudly() {
        // 500-line section: head 300 (contains the panic) + marker + tail 50.
        let mut text = String::from("thread 'tests::t' panicked at src/lib.rs:5:9:\n");
        for i in 0..499 {
            text.push_str(&format!("trace line {i}\n"));
        }
        let body = failure_context_body(&text).expect("must produce a body");
        assert!(
            body.contains("panicked at"),
            "first error in head: {body:.80}"
        );
        assert!(
            body.contains("lines omitted") && body.contains("SKIM_PASSTHROUGH=1"),
            "elision must be loud with the escape hatch: {body:.400}"
        );
        assert!(
            body.contains("trace line 498"),
            "tail recap block must be present"
        );
    }

    #[test]
    fn test_failure_context_no_marker_falls_back_to_tail() {
        let mut text = String::new();
        for i in 0..100 {
            text.push_str(&format!("plain line {i}\n"));
        }
        let body = failure_context_body(&text).expect("must produce a body");
        assert!(body.contains("plain line 99"), "{body}");
        assert!(
            !body.contains("plain line 0\n"),
            "fallback keeps only the tail"
        );
    }

    #[test]
    fn test_failure_context_empty_output_is_none() {
        assert!(failure_context_body("").is_none());
        assert!(failure_context_body("   \n  \n").is_none());
    }

    #[test]
    fn test_scrape_failures_no_matches_returns_empty() {
        let text = "test foo ... ok\ntest bar ... ok\n";
        let entries = scrape_failures(text, TestKind::Cargo);
        assert!(
            entries.is_empty(),
            "no failures should return empty: {entries:?}"
        );
    }

    // ========================================================================
    // last_n_lines tests
    // ========================================================================

    #[test]
    fn test_last_n_lines_fewer_than_n() {
        // 3 lines, n=50 → full input returned
        let text = "line1\nline2\nline3";
        assert_eq!(last_n_lines(text, 50), text);
    }

    #[test]
    fn test_last_n_lines_exact_n() {
        // 50 lines, n=50 → full input
        let text = (0..50)
            .map(|i| format!("line{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let result = last_n_lines(&text, 50);
        assert_eq!(result, text);
    }

    #[test]
    fn test_last_n_lines_more_than_n() {
        // 100 lines (0..99), n=50 → last 50 lines
        let lines: Vec<String> = (0..100).map(|i| format!("line{i}")).collect();
        let text = lines.join("\n");
        let result = last_n_lines(&text, 50);
        // Last 50 lines are lines 50..99
        let expected = lines[50..].join("\n");
        assert_eq!(result, expected);
    }

    #[test]
    fn test_last_n_lines_empty() {
        assert_eq!(last_n_lines("", 50), "");
    }

    #[test]
    fn test_last_n_lines_no_newlines() {
        // Single line with no newlines → full input returned
        let text = "single line no newlines";
        assert_eq!(last_n_lines(text, 50), text);
    }

    #[test]
    fn test_last_n_lines_n_zero_returns_empty() {
        let text = "line1\nline2\nline3";
        assert_eq!(last_n_lines(text, 0), "");
    }

    #[test]
    fn test_last_n_lines_trailing_newline() {
        // Text ending with newline: "line1\nline2\n" — the trailing newline means
        // the last "line" is empty. last_n_lines(text, 1) returns everything
        // after the first-from-the-end newline, which is "".
        let text = "line1\nline2\n";
        let result = last_n_lines(text, 1);
        assert_eq!(result, "");
    }

    #[test]
    fn test_last_n_lines_windows_line_endings() {
        // \r\n — only \n is counted as a newline delimiter; \r is data.
        // "line1\r\nline2\r\nline3" has 2 \n chars.
        let text = "line1\r\nline2\r\nline3";
        // n=2 → find 2nd \n from end, which is after "line1\r", return "line2\r\nline3"
        let result = last_n_lines(text, 2);
        assert_eq!(result, "line2\r\nline3");
    }

    // ========================================================================
    // Issue regression: passthrough must NOT inject reporter flags
    //
    // Before the fix, run_test_runner passed `prepare_args` (which injects
    // --reporter=json) to run_passthrough. The passthrough path must call
    // `passthrough_prepare_args` instead, which is flag-free.
    // ========================================================================

    /// Regression: vitest passthrough must NOT inject `--reporter=json`.
    ///
    /// The passthrough closure for vitest is `|a| a.to_vec()` (identity).
    /// run_passthrough must receive exactly the user-supplied args, with no
    /// reporter flag appended.
    #[test]
    fn test_passthrough_prepare_args_does_not_inject_reporter_vitest() {
        let user_args = vec!["--run".to_string(), "math".to_string()];
        let mut received_args: Vec<String> = Vec::new();

        let exit_code = run_passthrough(
            "tool",
            &user_args,
            None,
            // identity — mimics vitest's passthrough_prepare_args
            |a| a.to_vec(),
            |arg_refs| {
                received_args = arg_refs.iter().map(|s| s.to_string()).collect();
                Ok(make_output_full("", "", Some(0)))
            },
        )
        .expect("run_passthrough should not error");
        assert_eq!(exit_code, std::process::ExitCode::SUCCESS);

        assert!(
            !received_args.iter().any(|a| a.contains("--reporter")),
            "passthrough must not inject --reporter flag: {received_args:?}"
        );
        assert!(
            !received_args.iter().any(|a| a.contains("--json")),
            "passthrough must not inject --json flag: {received_args:?}"
        );
        assert_eq!(
            received_args,
            vec!["--run", "math"],
            "passthrough must forward user args unchanged: {received_args:?}"
        );
    }

    /// Regression: playwright/cypress passthrough must prepend the subcommand
    /// token ("test" or "run") but must NOT inject `--reporter=json`.
    ///
    /// The passthrough closure for playwright is:
    ///   `|a| { let mut v = vec!["test".to_string()]; v.extend_from_slice(a); v }`
    /// run_passthrough must receive ["test", ...user_args] with no reporter flag.
    #[test]
    fn test_passthrough_prepare_args_prepends_subcommand_without_reporter() {
        let user_args = vec!["--project=chromium".to_string()];
        let mut received_args: Vec<String> = Vec::new();

        let exit_code = run_passthrough(
            "tool",
            &user_args,
            None,
            // subcommand-only — mimics playwright's passthrough_prepare_args
            |a| {
                let mut v = vec!["test".to_string()];
                v.extend_from_slice(a);
                v
            },
            |arg_refs| {
                received_args = arg_refs.iter().map(|s| s.to_string()).collect();
                Ok(make_output_full("", "", Some(0)))
            },
        )
        .expect("run_passthrough should not error");
        assert_eq!(exit_code, std::process::ExitCode::SUCCESS);

        assert_eq!(
            received_args.first().map(String::as_str),
            Some("test"),
            "first arg must be the subcommand token: {received_args:?}"
        );
        assert!(
            !received_args.iter().any(|a| a.contains("--reporter")),
            "passthrough must not inject --reporter flag: {received_args:?}"
        );
        assert_eq!(
            received_args,
            vec!["test", "--project=chromium"],
            "passthrough must be [subcommand, ...user_args]: {received_args:?}"
        );
    }

    // ========================================================================
    // Issue regression: spawn_runner exit code surfacing
    //
    // Before the fix, spawn_runner returned only String and the exit code was
    // discarded. The run_test_runner function now receives (String, Option<i32>)
    // and treats non-zero / missing exit codes as failures even when the parser
    // reports zero failing tests.
    //
    // We test the run_passthrough exit-code forwarding as a proxy for the
    // spawn_exit_code semantics (the passthrough path already surfaces the exit
    // code correctly and those tests cover exit code 0, non-zero, and None).
    //
    // The spawn_runner itself cannot be called from unit tests (it requires a
    // live binary), so we instead test the outcome logic via make_output helpers
    // that exercise the same Option<Option<i32>> handling indirectly through the
    // run_passthrough path (which already has full exit-code tests above).
    // ========================================================================

    /// Regression: signal-killed process (exit_code=None) must return FAILURE.
    ///
    /// Previously run_passthrough (and by extension run_test_runner) would use
    /// .unwrap_or(1) — this test verifies that path is still correct.
    #[test]
    fn test_passthrough_signal_kill_returns_failure() {
        let code = run_passthrough(
            "tool",
            &[],
            None,
            |a| a.to_vec(),
            |_| Ok(make_output_full("partial output\n", "", None)),
        )
        .expect("run_passthrough should not error");
        assert_eq!(
            code,
            ExitCode::FAILURE,
            "signal-killed process must map to FAILURE"
        );
    }

    /// Regression: non-zero exit code must be preserved even when stdout is empty.
    ///
    /// Exercises the path where the process exited with code 2 (e.g. compilation
    /// error) and produced no parseable test output.
    #[test]
    fn test_passthrough_compilation_error_exit_code_preserved() {
        let code = run_passthrough(
            "tool",
            &[],
            None,
            |a| a.to_vec(),
            |_| Ok(make_output_full("error: could not compile\n", "", Some(2))),
        )
        .expect("run_passthrough should not error");
        assert_eq!(
            code,
            ExitCode::from(2u8),
            "compilation error exit code 2 must be forwarded"
        );
    }

    // ========================================================================
    // The proof that a failed run hides nothing
    // ========================================================================

    #[test]
    fn a_line_that_the_failure_context_leaves_out_is_not_hidden() {
        let lines = |n: usize| "test ok\n".repeat(n);
        let known = |line: &str| line == "test ok" || line == "in a block";
        let block = "in a block\n".repeat(400);
        for (text, shown) in [
            // The context shows the last lines and all after the first marker.
            (format!("{}no disk\n{}", lines(80), lines(10)), true),
            (
                format!("{}FAILED a\nno disk\n{}", lines(80), lines(80)),
                true,
            ),
            // An unknown line before that part, or in the part that is cut out.
            (format!("no disk\n{}", lines(80)), false),
            (format!("no disk\n{}FAILED a\n", lines(10)), false),
            (format!("FAILED a\n{block}no disk\n{block}"), false),
            // Only known lines.
            (format!("FAILED a\n{block}{block}"), true),
            (String::new(), true),
        ] {
            let start: String = text.chars().take(40).collect();
            assert_eq!(context_shows_the_rest(&text, known), shown, "{start:?}");
        }
    }

    #[test]
    fn only_the_stderr_of_a_failed_child_stays_apart() {
        let text = |exit_code| {
            text_to_parse(&make_output_full(
                "\u{1b}[31mout\u{1b}[0m",
                "err",
                exit_code,
            ))
        };
        for failed in [Some(1), None] {
            assert_eq!(text(failed), "out");
        }
        assert_eq!(text(Some(0)), "out\nerr");
    }

    // ========================================================================
    // json_reports
    // ========================================================================

    #[derive(serde::Deserialize)]
    struct Report {
        count: Option<usize>,
    }

    fn counts(text: &str) -> Vec<usize> {
        json_reports(text, |r: &Report| r.count.is_some())
            .reports
            .into_iter()
            .filter_map(|r| r.count)
            .collect()
    }

    #[test]
    fn json_reports_reads_every_report_between_other_text() {
        let text = "{project} log { open\n{\"other\":{\"count\":9}}\n\
                    {\"count\":1,\"s\":\"has } and \\\" {\"}\nmore\n{\"count\":2}\n";
        assert_eq!(counts(text), [1, 2]);
    }

    #[test]
    fn json_reports_says_whether_the_text_holds_nothing_else() {
        let nothing_else =
            |text: &str| json_reports(text, |r: &Report| r.count.is_some()).nothing_else;
        for text in [
            "{\"count\":1}",
            "\n> pkg@1.0.0 test\n> vitest run\n\n{\"count\":1}\n{\"count\":2}\n",
        ] {
            assert!(nothing_else(text), "{text}");
        }
        for text in [
            "{\"count\":1}\nlast words\n",
            "first words {\"count\":1}",
            "{\"count\":1}{\"cause\":\"disk\"}",
            "{\"count\":1} {",
        ] {
            assert!(!nothing_else(text), "{text}");
        }
    }

    #[test]
    fn json_reports_of_broken_or_plain_text_is_empty() {
        for text in ["", "no json", "{\"count\": 1", "{\"count\": \"x\"}", "{{{{"] {
            assert!(counts(text).is_empty(), "{text}");
        }
    }

    // ========================================================================
    // TestResult Display leads with summary (#3.1)
    //
    // Compressed output from run_test_runner MUST always lead with the
    // PASS/FAIL summary (pass: N fail: N skip: N), so that agents can scan
    // the first line for the result without reading all failure details.
    // ========================================================================

    /// TestResult Display always leads with the summary line.
    #[test]
    fn test_test_result_display_leads_with_summary() {
        use crate::output::canonical::{TestEntry, TestOutcome, TestResult, TestSummary};

        let summary = TestSummary {
            pass: 5,
            fail: 1,
            skip: 0,
            duration_ms: Some(123),
        };
        let entries = vec![TestEntry {
            name: "math > fails".to_string(),
            outcome: TestOutcome::Fail,
            detail: None,
        }];
        let result = TestResult::new(summary, entries);
        let rendered = result.to_string();

        // First line must contain "pass:" and "fail:" counts.
        let first_line = rendered.lines().next().unwrap_or("");
        assert!(
            first_line.contains("pass:") && first_line.contains("fail:"),
            "first line of TestResult Display must be the summary; got: {first_line:?}"
        );
        assert!(
            first_line.starts_with("pass:"),
            "summary must lead (starts_with 'pass:'); got: {first_line:?}"
        );
    }

    /// TestResult Display with zero failures still leads with the summary.
    #[test]
    fn test_test_result_display_leads_with_summary_zero_failures() {
        use crate::output::canonical::{TestResult, TestSummary};

        let summary = TestSummary {
            pass: 10,
            fail: 0,
            skip: 2,
            duration_ms: None,
        };
        let result = TestResult::new(summary, vec![]);
        let rendered = result.to_string();

        let first_line = rendered.lines().next().unwrap_or("");
        assert!(
            first_line.contains("pass: 10") && first_line.contains("fail: 0"),
            "summary line must contain counts even for passing suites; got: {first_line:?}"
        );
    }
}
