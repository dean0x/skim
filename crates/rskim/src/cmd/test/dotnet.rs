//! .NET `dotnet test` parser with three-tier degradation (#118).
//!
//! Parses `dotnet test` output into structured `TestResult`.
//!
//! Three tiers:
//! - **Tier 1 (Full)**: Inject `--logger trx`, parse TRX XML file detected
//!   from stdout, extract counters and test results.
//! - **Tier 2 (Degraded)**: Regex on console summary lines.
//! - **Tier 3 (Passthrough)**: Returns raw output unchanged.

use std::collections::HashSet;
use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use crate::cmd::user_has_flag;
use crate::output::ParseResult;
use crate::output::canonical::{ReportsFailure, TestEntry, TestOutcome, TestResult, TestSummary};
use crate::output::kept_lines::{Line, lines_of_view};

use super::shared::{
    ArgPreparation, TestKind, TestRunnerConfig, has_each_failure, run_test_runner,
};

// ============================================================================
// Regex patterns
// ============================================================================

/// Detect TRX file path from dotnet test stdout:
/// `Results File: /path/to/TestResults/xxx.trx`
static RE_TRX_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Results File:\s+(.+\.trx)").expect("valid regex"));

/// Console summary: `Passed! - Failed: 0, Passed: 5, Skipped: 0, Total: 5, Duration: 2s`
static RE_DOTNET_SUMMARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"Failed:\s*(\d+),\s*Passed:\s*(\d+),\s*(?:Skipped:\s*(\d+),\s*)?Total:\s*(\d+)")
        .expect("valid regex")
});

/// Failed test: `  Failed ClassName.MethodName [Nms]`
/// (a theory has spaces in its name: `Th(x: 2)`).
static RE_DOTNET_FAILED_TEST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s+Failed\s+(\S.*?)\s*\[").expect("valid regex"));

/// A project that did not build, or a test host that stopped before its last
/// test: `X.cs(1,40): error CS0029: ...`, `The active test run was aborted.`
/// Such a project has no counts, so the counts of the other projects are not
/// the whole result.
static RE_DOTNET_NOT_COMPLETE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r": error (?:[A-Z]+\d+)?: |[Tt]est [Rr]un (?:was )?[Aa]borted").expect("valid regex")
});

/// The lines of a run that never tell a cause: the restore and build steps, the
/// banner of the test host, a compiler warning, and the results that count.
static RE_DOTNET_NO_CAUSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^\s*(?:Determining projects to restore|All projects are up-to-date|Restored \S|",
        r"\S+ -> \S|Build (?:started|succeeded)|\d+ (?:Warning|Error)\(s\)|Time Elapsed |",
        r"Test run for |Microsoft \(R\) |Copyright \(|VSTest version |",
        r"Starting test execution|A total of \d+ test files? matched|Results File: |",
        r"\S.*: warning [A-Z]+\d*: |\[xUnit\.net [\d:.]+\].* \[(?:SKIP|FAIL)\]$|",
        r"(?:Passed|Skipped) \S.*\[|(?:Passed|Failed|Skipped)!? +- Failed: )",
    ))
    .expect("valid regex")
});

/// A compiler warning, or a line that names a skipped test. A run that passed has no
/// failure context that shows it.
static RE_DOTNET_NEEDS_A_READER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m): warning [A-Z]+\d*: |\[SKIP\]\r?$|^\s*Skipped \S.*\[").expect("valid regex")
});

/// The start of a project: `Test run for /a/P1.dll (.NETCoreApp,Version=v8.0)`.
static RE_DOTNET_PROJECT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Test run for (.+) \(").expect("valid regex"));

/// A project that runs no test. It prints one of these lines and no counts:
/// ``No test matches the given testcase filter `X` in /a/P1.dll``
/// `No test is available in /a/P1.dll. Make sure that test discoverer ...`
static RE_DOTNET_NO_TEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^No test (?:matches the given testcase filter `.*` in |is available in )",
        r"(.+?)(?:\. Make sure that .*|\r)?$",
    ))
    .expect("valid regex")
});

// ============================================================================
// Constants
// ============================================================================

/// Maximum size in bytes of all TRX files of one run.
const TRX_MAX_BYTES: u64 = 10 * 1024 * 1024; // 10 MB

/// Maximum number of TRX files of one run (one for each project and framework).
const TRX_MAX_FILES: usize = 64;

// ============================================================================
// Public entry point
// ============================================================================

/// Run `dotnet test [args...]`.
pub(crate) fn run(
    args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    let config = TestRunnerConfig {
        program: "dotnet",
        kind: TestKind::Dotnet,
        install_hint: "Install .NET SDK from https://dotnet.microsoft.com/download",
        node_fallback: false,
        env_overrides: &[("DOTNET_CLI_UI_LANGUAGE", "en-US")],
    };

    run_test_runner(
        &config,
        args,
        show_stats,
        rec,
        ArgPreparation {
            // Passthrough: prepend "test" subcommand only — no --logger flag.
            passthrough: |a: &[String]| {
                let mut final_args = vec!["test".to_string()];
                final_args.extend_from_slice(a);
                final_args
            },
            // Normal: prepend "test" and inject --logger trx for TRX XML output.
            normal: |a: &[String]| {
                let mut final_args = vec!["test".to_string()];
                final_args.extend_from_slice(a);
                if !user_has_flag(a, &["--logger"]) {
                    final_args.push("--logger".to_string());
                    final_args.push("trx".to_string());
                }
                final_args
            },
        },
        |raw| parse(raw, &read_trx_files(raw, TRX_MAX_BYTES).unwrap_or_default()),
    )
}

/// Read each TRX file that the output names, one for each project and framework.
///
/// Returns `None` when one file can not be read, there are too many files, or all
/// files together have more than `max_bytes`: the other files are then not the
/// whole result.
fn read_trx_files(text: &str, max_bytes: u64) -> Option<Vec<String>> {
    let mut paths: Vec<&str> = RE_TRX_PATH
        .captures_iter(text)
        .filter_map(|c| c.get(1).map(|m| m.as_str().trim()))
        .collect();
    paths.sort_unstable();
    paths.dedup();
    if paths.len() > TRX_MAX_FILES {
        return None;
    }

    let mut left = max_bytes;
    paths
        .into_iter()
        .map(|path| {
            let xml = read_trx_file(path, left)?;
            left = left.saturating_sub(xml.len() as u64);
            Some(xml)
        })
        .collect()
}

/// Validate a TRX file path before reading it.
///
/// Accepts a path only when ALL of the following hold:
/// 1. The path ends with `.trx` (case-insensitive) — rejects non-TRX files.
/// 2. The file is a regular file — rejects symlinks to prevent symlink-following
///    to arbitrary filesystem locations.
/// 3. The canonical path stays within the `TestResults` subtree or the current
///    working directory tree — prevents path traversal outside the build output.
fn validate_trx_path(path: &str) -> bool {
    use std::path::Path;

    let p = Path::new(path);

    // Rule 1: must end with .trx
    let is_trx = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("trx"))
        .unwrap_or(false);
    if !is_trx {
        return false;
    }

    // Rule 2: must be a regular file (not a symlink)
    let meta = match p.symlink_metadata() {
        Ok(m) => m,
        Err(_) => return false,
    };
    if !meta.is_file() {
        return false;
    }

    // Rule 3: canonical path must be under TestResults or the cwd
    let canonical = match p.canonicalize() {
        Ok(c) => c,
        Err(_) => return false,
    };

    // Allow if any path component is "TestResults" (dotnet convention)
    let in_test_results = canonical
        .components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case("TestResults"));

    if in_test_results {
        return true;
    }

    // Allow if the path is within the current working directory tree
    if let Ok(cwd) = std::env::current_dir().and_then(|c| c.canonicalize()) {
        return canonical.starts_with(&cwd);
    }

    false
}

// ============================================================================
// Three-tier parser
// ============================================================================

/// Read and validate a TRX file from the given path.
///
/// Opens the file once and checks its size via the open file handle — no
/// TOCTOU window between a path-level size check and the actual read.
/// Returns `None` if the path fails validation, the file has more than
/// `max_bytes`, or the content is not valid UTF-8.
fn read_trx_file(path: &str, max_bytes: u64) -> Option<String> {
    use std::fs::File;
    use std::io::Read;

    if !validate_trx_path(path) {
        return None;
    }

    let mut file = File::open(path).ok()?;
    // Check size on the open handle — no TOCTOU between stat and read.
    let len = file.metadata().ok()?.len();
    if len > max_bytes {
        return None;
    }

    let mut buf = String::with_capacity(len as usize);
    file.read_to_string(&mut buf).ok()?;
    Some(buf)
}

/// Three-tier parser.
///
/// `trx` holds the XML of each TRX file of the run. It is empty for stdin input
/// and when the files could not be read.
///
/// Counts are given only when they cover the whole run. If a project did not
/// build, a test host stopped, or a project has no counts, the result is the
/// tool's own text. A project that runs no test needs no counts, but a run
/// without any test does not read as a pass: it also gives the own text.
fn parse(raw: &str, trx: &[String]) -> ParseResult<TestResult> {
    let cleaned = crate::output::strip_ansi_cow(raw);
    let own_text = || ParseResult::Passthrough(raw.to_string());
    if RE_DOTNET_NOT_COMPLETE.is_match(&cleaned) {
        return own_text();
    }

    let projects = cleaned.matches("Test run for ").count();
    let without_test = projects_without_test(&cleaned);
    let files = try_parse_trx(raw, trx).filter(has_a_test);
    let console =
        try_parse_regex(&cleaned, projects.saturating_sub(without_test)).filter(has_a_test);
    let proven = |report: TestResult| {
        // `TreatNoTestsAsError` fails a run for a project without a test.
        let base = without_test == 0 && has_each_failure(&report.summary, &report.entries);
        if report.summary.fail > 0 {
            return report.complete_if(base && text_adds_no_cause(&cleaned));
        }
        let other = lines_of_view(cleaned.lines(), |line| {
            match RE_DOTNET_NO_CAUSE.is_match(line) {
                true => Line::Known,
                false => Line::Unknown,
            }
        });
        let complete = base && other.is_some() && !RE_DOTNET_NEEDS_A_READER.is_match(&cleaned);
        report
            .with_lines(&other.unwrap_or_default().join("\n"))
            .complete_if(complete)
    };
    match (files, console) {
        // Tier 1: TRX XML. The console lines, when present, must agree.
        (Some(files), Some(console)) if same_counts(&files.summary, &console.summary) => {
            ParseResult::Full(proven(files))
        }
        (Some(files), None) if trx.len() >= projects => ParseResult::Full(proven(files)),
        // Tier 2: the summary lines on the console.
        (files, Some(console)) => {
            let is_whole = files.is_none() && console_proves_a_pass(&cleaned, projects);
            ParseResult::Degraded(
                if is_whole { proven(console) } else { console },
                vec!["dotnet: TRX parse failed, using regex".to_string()],
            )
        }
        _ => own_text(),
    }
}

/// Whether the console text alone proves the counts of a run that passed: it names no
/// result file, and each project has one summary line whose numbers add up.
///
/// A named result file that skim could not read, or that has other counts, can hold a
/// result that the console does not show.
fn console_proves_a_pass(cleaned: &str, projects: usize) -> bool {
    let passed: Vec<bool> = cleaned
        .lines()
        .filter_map(|line| RE_DOTNET_SUMMARY.captures(line).map(|caps| (line, caps)))
        .map(|(line, caps)| {
            let count = |group: usize| -> Option<usize> {
                caps.get(group).map_or(Some(0), |m| m.as_str().parse().ok())
            };
            RE_DOTNET_NO_CAUSE.is_match(line)
                && count(1) == Some(0)
                && count(2).zip(count(3)).map(|(pass, skip)| pass + skip) == count(4)
        })
        .collect();
    !RE_TRX_PATH.is_match(cleaned)
        && projects > 0
        && passed.len() == projects
        && passed.into_iter().all(|proven| proven)
}

/// The number of projects of this run that the text names as projects without a
/// test to run.
fn projects_without_test(cleaned: &str) -> usize {
    let paths = |form: &Regex| -> HashSet<&str> {
        form.captures_iter(cleaned)
            .filter_map(|c| c.get(1).map(|path| path.as_str()))
            .collect()
    };
    paths(&RE_DOTNET_NO_TEST)
        .intersection(&paths(&RE_DOTNET_PROJECT))
        .count()
}

fn has_a_test(result: &TestResult) -> bool {
    let counts = &result.summary;
    counts.pass > 0 || counts.fail > 0 || counts.skip > 0
}

/// Whether the console text tells nothing that the TRX files do not tell: each
/// line has a known form, or is in the paragraph of a failed test.
fn text_adds_no_cause(cleaned: &str) -> bool {
    let mut in_failed_test = false;
    cleaned.lines().all(|line| {
        if RE_DOTNET_NO_CAUSE.is_match(line) || line.trim().is_empty() {
            in_failed_test = false;
        } else if RE_DOTNET_FAILED_TEST.is_match(line) {
            in_failed_test = true;
        } else {
            return in_failed_test;
        }
        true
    })
}

fn same_counts(a: &TestSummary, b: &TestSummary) -> bool {
    (a.pass, a.fail, a.skip) == (b.pass, b.fail, b.skip)
}

/// Parse all TRX files of the run and add them up, or parse inline XML in `raw`
/// (`cat results.trx | skim dotnet test`).
///
/// Returns `None` when one file is not valid.
fn try_parse_trx(raw: &str, trx: &[String]) -> Option<TestResult> {
    if trx.is_empty() {
        let inline = raw.trim_start().starts_with("<?xml") || raw.contains("<TestRun");
        return inline.then(|| parse_trx_xml(raw)).flatten();
    }

    let results: Vec<TestResult> = trx
        .iter()
        .map(|xml| parse_trx_xml(xml))
        .collect::<Option<_>>()?;
    let summary = add_summaries(results.iter().map(|r| &r.summary));
    let entries = results.into_iter().flat_map(|r| r.entries).collect();
    Some(TestResult::new(summary, entries))
}

fn add_summaries<'a>(parts: impl Iterator<Item = &'a TestSummary>) -> TestSummary {
    let empty = TestSummary {
        pass: 0,
        fail: 0,
        skip: 0,
        duration_ms: None,
    };
    parts.fold(empty, |sum, part| TestSummary {
        pass: sum.pass + part.pass,
        fail: sum.fail + part.fail,
        skip: sum.skip + part.skip,
        duration_ms: None,
    })
}

/// Counters parsed from a TRX `<Counters>` element.
struct TrxCounters {
    total: usize,
    passed: usize,
    failed: usize,
}

/// Parse the counts of a `<Counters>` element. `failed` includes the tests with
/// an error, with a timeout and those that were aborted. Returns `None` if the element carries no recognisable attributes.
fn parse_counters_element<'a>(
    attrs: impl Iterator<Item = quick_xml::events::attributes::Attribute<'a>>,
) -> Option<TrxCounters> {
    let mut total = 0usize;
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut found = false;

    for attr in attrs {
        match attr.key.as_ref() {
            b"total" => {
                total = std::str::from_utf8(&attr.value)
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                found = true;
            }
            b"passed" => {
                passed = std::str::from_utf8(&attr.value)
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
            }
            b"failed" | b"error" | b"timeout" | b"aborted" => {
                failed += std::str::from_utf8(&attr.value)
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
            }
            _ => {}
        }
    }

    found.then_some(TrxCounters {
        total,
        passed,
        failed,
    })
}

/// Parse `testName` and `outcome` attributes from a `<UnitTestResult>` element.
///
/// Returns `(name, outcome)` — either field may be `None` if the attribute is
/// absent or unrecognised.
fn parse_unit_test_result_attrs<'a>(
    attrs: impl Iterator<Item = quick_xml::events::attributes::Attribute<'a>>,
) -> (Option<String>, Option<TestOutcome>) {
    let mut name: Option<String> = None;
    let mut outcome: Option<TestOutcome> = None;

    for attr in attrs {
        match attr.key.as_ref() {
            b"testName" => {
                name = std::str::from_utf8(&attr.value).ok().map(|s| s.to_string());
            }
            b"outcome" => {
                outcome = std::str::from_utf8(&attr.value).ok().map(|s| match s {
                    "Passed" => TestOutcome::Pass,
                    "Failed" | "Error" | "Timeout" | "Aborted" => TestOutcome::Fail,
                    _ => TestOutcome::Skip,
                });
            }
            _ => {}
        }
    }

    (name, outcome)
}

/// Parse TRX XML using quick-xml.
///
/// TRX format (subset):
/// ```xml
/// <TestRun>
///   <ResultSummary outcome="Completed">
///     <Counters total="5" executed="5" passed="4" failed="1" />
///   </ResultSummary>
///   <Results>
///     <UnitTestResult testName="MyTest" outcome="Passed" duration="00:00:00.5" />
///     <UnitTestResult testName="FailTest" outcome="Failed" duration="00:00:01.0">
///       <Output><ErrorInfo><Message>Expected 1 but was 2</Message></ErrorInfo></Output>
///     </UnitTestResult>
///   </Results>
/// </TestRun>
/// ```
///
/// Element parsing is delegated to focused helpers:
/// - [`parse_counters_element`] — extracts totals from `<Counters>` attributes
/// - [`parse_unit_test_result_attrs`] — extracts name/outcome from `<UnitTestResult>`
fn parse_trx_xml(xml: &str) -> Option<TestResult> {
    use quick_xml::Reader;
    use quick_xml::events::Event;

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut counters: Option<TrxCounters> = None;
    let mut entries: Vec<TestEntry> = Vec::new();
    let mut current_test_name: Option<String> = None;
    let mut current_outcome: Option<TestOutcome> = None;
    let mut current_error: Option<String> = None;
    let mut in_error_message = false;

    loop {
        match reader.read_event() {
            Ok(Event::Empty(e)) => match e.name().as_ref() {
                // Self-closing elements have no End event — handle them immediately.
                b"Counters" => {
                    counters = parse_counters_element(e.attributes().flatten());
                }
                b"UnitTestResult" => {
                    let (name, outcome) = parse_unit_test_result_attrs(e.attributes().flatten());
                    if let (Some(name), Some(outcome)) = (name, outcome) {
                        entries.push(TestEntry {
                            name,
                            outcome,
                            detail: None,
                        });
                    }
                }
                _ => {}
            },
            Ok(Event::Start(e)) => match e.name().as_ref() {
                b"Counters" => {
                    counters = parse_counters_element(e.attributes().flatten());
                }
                b"UnitTestResult" => {
                    // Non-self-closing: accumulate pending state; entry pushed in End.
                    let (name, outcome) = parse_unit_test_result_attrs(e.attributes().flatten());
                    current_test_name = name;
                    current_outcome = outcome;
                    current_error = None;
                }
                b"Message" => {
                    in_error_message = true;
                }
                _ => {}
            },
            Ok(Event::Text(e)) if in_error_message => {
                current_error = e.unescape().ok().map(|s| s.into_owned());
            }
            Ok(Event::End(e)) => match e.name().as_ref() {
                b"UnitTestResult" => {
                    if let (Some(name), Some(outcome)) =
                        (current_test_name.take(), current_outcome.take())
                    {
                        entries.push(TestEntry {
                            name,
                            outcome,
                            detail: current_error.take(),
                        });
                    }
                }
                b"Message" => {
                    in_error_message = false;
                }
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
    }

    if counters.is_none() && entries.is_empty() {
        return None;
    }

    let (passed, failed, skipped) = match &counters {
        Some(c) => (
            c.passed,
            c.failed,
            c.total.saturating_sub(c.passed + c.failed),
        ),
        None => {
            // Derive from entries when no <Counters> element was found
            let count = |outcome| entries.iter().filter(|e| e.outcome == outcome).count();
            (
                count(TestOutcome::Pass),
                count(TestOutcome::Fail),
                count(TestOutcome::Skip),
            )
        }
    };

    let summary = TestSummary {
        pass: passed,
        fail: failed,
        skip: skipped,
        duration_ms: None,
    };

    Some(TestResult::new(summary, entries))
}

// ============================================================================
// Tier 2: Regex fallback
// ============================================================================

/// Add up the summary lines, one for each project and framework.
///
/// Returns `None` without a summary line, and when there are fewer of them than
/// `projects`, the number of projects that run a test: one of them has no counts.
fn try_parse_regex(cleaned: &str, projects: usize) -> Option<TestResult> {
    let parts: Vec<TestSummary> = RE_DOTNET_SUMMARY
        .captures_iter(cleaned)
        .map(|caps| {
            Some(TestSummary {
                fail: caps[1].parse().ok()?,
                pass: caps[2].parse().ok()?,
                skip: caps.get(3).map_or(Some(0), |m| m.as_str().parse().ok())?,
                duration_ms: None,
            })
        })
        .collect::<Option<_>>()?;
    if parts.is_empty() || parts.len() < projects {
        return None;
    }
    let summary = add_summaries(parts.iter());

    // Scrape failing test names
    let entries: Vec<TestEntry> = if summary.fail > 0 {
        cleaned
            .lines()
            .filter_map(|line| {
                RE_DOTNET_FAILED_TEST.captures(line).map(|c| TestEntry {
                    name: c[1].to_string(),
                    outcome: TestOutcome::Fail,
                    detail: None,
                })
            })
            .take(100)
            .collect()
    } else {
        vec![]
    };

    Some(TestResult::new(summary, entries))
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const TRX_PASS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<TestRun id="abc" name="Test Run" xmlns="http://microsoft.com/schemas/VisualStudio/TeamTest/2010">
  <ResultSummary outcome="Completed">
    <Counters total="3" executed="3" passed="3" failed="0" error="0" timeout="0" aborted="0" inconclusive="0" passedButRunAborted="0" notRunnable="0" notExecuted="0" disconnected="0" warning="0" completed="0" inProgress="0" pending="0" />
  </ResultSummary>
  <Results>
    <UnitTestResult testName="MyTests.TestAdd" outcome="Passed" duration="00:00:00.0100000" />
    <UnitTestResult testName="MyTests.TestSubtract" outcome="Passed" duration="00:00:00.0050000" />
    <UnitTestResult testName="MyTests.TestMultiply" outcome="Passed" duration="00:00:00.0080000" />
  </Results>
</TestRun>"#;

    const TRX_FAIL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<TestRun id="abc" name="Test Run" xmlns="http://microsoft.com/schemas/VisualStudio/TeamTest/2010">
  <ResultSummary outcome="Failed">
    <Counters total="2" executed="2" passed="1" failed="1" error="0" timeout="0" aborted="0" inconclusive="0" passedButRunAborted="0" notRunnable="0" notExecuted="0" disconnected="0" warning="0" completed="0" inProgress="0" pending="0" />
  </ResultSummary>
  <Results>
    <UnitTestResult testName="MyTests.TestAdd" outcome="Passed" duration="00:00:00.0100000" />
    <UnitTestResult testName="MyTests.TestDivide" outcome="Failed" duration="00:00:00.0150000">
      <Output><ErrorInfo><Message>Expected 2 but was 3</Message></ErrorInfo></Output>
    </UnitTestResult>
  </Results>
</TestRun>"#;

    const DOTNET_CONSOLE_SUMMARY: &str = "Test run for /bin/MyProject.dll (.NETCoreApp,Version=v8.0)\nMicrosoft (R) Test Execution Command Line Tool Version 17.0\n\nPassed! - Failed: 0, Passed: 5, Skipped: 0, Total: 5, Duration: 2s - MyProject.dll (net8.0)\n";

    #[test]
    fn test_dotnet_trx_pass() {
        let result = parse_trx_xml(TRX_PASS);
        assert!(result.is_some(), "Expected TRX parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.summary.fail, 0);
        assert_eq!(r.summary.pass, 3);
    }

    #[test]
    fn test_dotnet_trx_fail() {
        let result = parse_trx_xml(TRX_FAIL);
        assert!(result.is_some(), "Expected TRX parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.summary.fail, 1);
        assert_eq!(r.summary.pass, 1);
        let failed = r.entries.iter().find(|e| e.outcome == TestOutcome::Fail);
        assert!(failed.is_some());
        assert!(
            failed
                .unwrap()
                .detail
                .as_ref()
                .map(|d| d.contains("Expected 2"))
                .unwrap_or(false),
            "Detail should contain error message"
        );
    }

    #[test]
    fn test_dotnet_tier2_regex() {
        let result = try_parse_regex(DOTNET_CONSOLE_SUMMARY, 1);
        assert!(result.is_some(), "Expected regex parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.summary.pass, 5);
        assert_eq!(r.summary.fail, 0);
    }

    #[test]
    fn test_dotnet_tier3_passthrough() {
        let result = parse("completely unparseable output", &[]);
        assert!(
            result.is_passthrough(),
            "Expected Passthrough, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_dotnet_parse_full_on_trx_stdin() {
        // When TRX XML is piped as stdin (no separate file)
        let result = parse(TRX_PASS, &[]);
        assert!(
            result.is_full(),
            "Expected Full on direct TRX XML, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_dotnet_parse_degraded_on_console() {
        let result = parse(DOTNET_CONSOLE_SUMMARY, &[]);
        assert!(
            result.is_degraded(),
            "Expected Degraded on console output, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_dotnet_parse_full_on_explicit_trx() {
        // When TRX content is passed explicitly (the normal CLI path)
        let result = parse(
            "Results File: /some/TestResults/run.trx",
            &[TRX_PASS.to_string()],
        );
        assert!(
            result.is_full(),
            "Expected Full when trx content provided explicitly, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn a_passed_run_with_a_warning_or_a_named_skip_is_not_complete() {
        let console = "Test run for /bin/MyProject.dll (.NETCoreApp,Version=v8.0)\nPassed! - Failed: 0, Passed: 3, Skipped: 0, Total: 3, Duration: 2s - MyProject.dll (net8.0)\n";
        let warning = "/w/A.cs(3,9): warning CS0168: The variable 'x' is declared but never used\n";
        let is_complete = |text: String| match parse(&text, &[TRX_PASS.to_string()]) {
            ParseResult::Full(report) => report.is_complete(),
            other => panic!("expected Full, got {}", other.tier_name()),
        };

        assert!(is_complete(console.to_string()));
        assert!(!is_complete(format!("{warning}{console}")));
        assert!(!is_complete(format!(
            "  Skipped MyTests.TestOld [1 ms]\n{console}"
        )));
    }

    /// The console text of piped input is the only source, so it can be the proof.
    #[test]
    fn a_passed_console_text_is_complete_only_with_the_counts_of_each_project() {
        let project = "Test run for /bin/A.dll (.NETCoreApp,Version=v8.0)\n";
        let counts = "Passed!  - Failed: 0, Passed: 3, Skipped: 1, Total: 4, Duration: 2 s - A.dll (net8.0)\n";
        let view = |text: &str| match parse(text, &[]) {
            ParseResult::Degraded(report, _) => (report.is_complete(), report.to_string()),
            other => panic!("expected Degraded, got {}", other.tier_name()),
        };
        let run = format!("{project}{counts}");

        assert_eq!(view(&run), (true, "pass: 3 fail: 0 skip: 1".to_string()));
        // A line without a known form stays in the view.
        let (complete, shown) = view(&format!("{run}a printed line\n"));
        assert!(complete && shown.ends_with("\na printed line"), "{shown}");

        for text in [
            // The numbers do not add up.
            run.replace("Total: 4", "Total: 5"),
            // A test printed the second summary line.
            format!("{run}{counts}"),
            format!("{project}log: Failed: 0, Passed: 3, Total: 3\n"),
            // skim could not read the result file.
            format!("Results File: /w/TestResults/a.trx\n{run}"),
            // No line names the project.
            counts.to_string(),
            format!("/w/A.cs(3,9): warning CS0168: The variable 'x' is not used\n{run}"),
            format!("  Skipped A.Old [1 ms]\n{run}"),
            run.replace("Failed: 0", "Failed: 1")
                .replace("Total: 4", "Total: 5"),
        ] {
            assert!(!view(&text).0, "{text}");
        }
    }

    // --- a run with more than one project ---

    /// Recorded from dotnet 7.0.305 with two xUnit projects.
    const TWO_PROJECTS: &str =
        include_str!("../../../tests/fixtures/cmd/test/dotnet_two_projects_fail.txt");

    fn counts(result: &ParseResult<TestResult>) -> (usize, usize, usize) {
        match result {
            ParseResult::Full(r) | ParseResult::Degraded(r, _) => {
                (r.summary.pass, r.summary.fail, r.summary.skip)
            }
            _ => panic!("no counts"),
        }
    }

    #[test]
    fn the_console_lines_of_all_projects_are_added() {
        let result = parse(TWO_PROJECTS, &[]);
        assert!(result.is_degraded());
        assert_eq!(counts(&result), (4, 2, 1));
        let ParseResult::Degraded(r, _) = result else {
            unreachable!()
        };
        let names: Vec<&str> = r.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["P2.T.Bad", "P2.T.Th(x: 2)"]);
    }

    #[test]
    fn the_result_files_of_all_projects_are_added() {
        let files = [TRX_PASS.to_string(), TRX_FAIL.to_string()];
        let result = parse("", &files);
        assert!(result.is_full());
        assert_eq!(counts(&result), (4, 1, 0));
    }

    #[test]
    fn the_console_lines_win_over_result_files_with_other_counts() {
        // Two projects wrote the same file: only the last one is left.
        let result = parse(TWO_PROJECTS, &[TRX_FAIL.to_string()]);
        assert!(result.is_degraded());
        assert_eq!(counts(&result), (4, 2, 1));
    }

    #[test]
    fn a_project_without_counts_gives_the_own_text() {
        let failed = "Failed!  - Failed: 1, Passed: 1, Skipped: 0, Total: 2, Duration: 2 ms\n";
        for cause in [
            "Test run for /a/P1.dll (x)\nTest run for /b/P2.dll (x)\n",
            "/a/T.cs(1,40): error CS0029: Cannot convert [/a/P1.csproj]\n",
            "The active test run was aborted. Reason: Test host process crashed\n",
            "Test Run Aborted.\n",
        ] {
            let raw = format!("{cause}{failed}");
            assert!(parse(&raw, &[]).is_passthrough(), "{cause}");
        }
        let one_file = [TRX_FAIL.to_string()];
        let two_runs = "Test run for /a/P1.dll (x)\nTest run for /b/P2.dll (x)\n";
        assert!(parse(two_runs, &one_file).is_passthrough());
    }

    // --- a project that runs no test ---

    /// Recorded from dotnet 7.0.305: the filter matches no test of P2.
    const FILTER_NO_MATCH: &str =
        include_str!("../../../tests/fixtures/cmd/test/dotnet_filter_no_match.txt");

    /// Recorded from dotnet 7.0.305: P3 has no test.
    const NO_TESTS: &str = include_str!("../../../tests/fixtures/cmd/test/dotnet_no_tests.txt");

    const TRX_NO_TESTS: &str = r#"<TestRun><ResultSummary outcome="Completed"><Counters total="0" executed="0" passed="0" failed="0" /></ResultSummary></TestRun>"#;

    #[test]
    fn a_project_that_runs_no_test_needs_no_counts() {
        assert_eq!(counts(&parse(FILTER_NO_MATCH, &[])), (2, 0, 0));
        assert_eq!(counts(&parse(NO_TESTS, &[])), (3, 0, 0));
        // The project can have a result file without a test, or no file.
        let three = TRX_PASS.to_string();
        for files in [vec![three.clone()], vec![three, TRX_NO_TESTS.to_string()]] {
            let result = parse(NO_TESTS, &files);
            assert!(result.is_full());
            assert_eq!(counts(&result), (3, 0, 0));
        }
    }

    #[test]
    fn a_run_without_any_test_gives_the_own_text() {
        let passed = FILTER_NO_MATCH
            .lines()
            .find(|line| line.starts_with("Passed!"))
            .unwrap();
        let none = FILTER_NO_MATCH.replace(
            passed,
            "No test matches the given testcase filter `X` in /path/to/All/P1/bin/Debug/net7.0/P1.dll",
        );
        let file = || TRX_NO_TESTS.to_string();
        for files in [vec![], vec![file()], vec![file(), file()]] {
            assert!(parse(&none, &files).is_passthrough());
        }
        assert!(parse(TRX_NO_TESTS, &[]).is_passthrough());
    }

    /// Only the known line about a project of this run takes the place of counts.
    #[test]
    fn an_uncertain_line_about_no_tests_gives_the_own_text() {
        let line = "No test matches the given testcase filter `FullyQualifiedName~P1` in ";
        assert!(FILTER_NO_MATCH.contains(line));
        for other in [
            format!("> {line}"),
            format!("{line}/path/to/Other"),
            "No test matches ".to_string(),
        ] {
            let raw = FILTER_NO_MATCH.replace(line, &other);
            assert!(parse(&raw, &[]).is_passthrough(), "{other}");
        }
        // P4 has no counts and no such line.
        let raw = format!("Test run for /path/to/All/P4.dll (x)\n{FILTER_NO_MATCH}");
        assert!(parse(&raw, &[]).is_passthrough());
        assert!(parse(&raw, &[TRX_PASS.to_string(), TRX_NO_TESTS.to_string()]).is_passthrough());
    }

    /// `TreatNoTestsAsError` makes such a project a cause of its own.
    #[test]
    fn a_failed_run_with_a_project_that_runs_no_test_is_not_complete() {
        let failed =
            "  Failed MyTests.TestDivide [1 ms]\n  Error Message:\n   Expected 2 but was 3\n";
        let total = "Failed!  - Failed: 1, Passed: 1, Skipped: 0, Total: 2, Duration: 2 ms\n";
        let none = "No test is available in /b/P2.dll. Make sure that test discoverer\n";
        let two = "Test run for /a/P1.dll (x)\nTest run for /b/P2.dll (x)\n";
        let files = [TRX_FAIL.to_string()];
        let complete = |raw: &str| match parse(raw, &files) {
            ParseResult::Full(r) => r.is_complete(),
            _ => panic!("no result files"),
        };
        assert!(complete(&format!("{failed}{total}")));
        assert!(!complete(&format!("{two}{failed}{none}\n{total}")));
        assert!(!complete(&format!("{two}{failed}\n{none}{total}")));
    }

    #[test]
    fn error_timeout_and_aborted_count_as_failed() {
        let xml = r#"<TestRun><ResultSummary><Counters total="5" passed="1" failed="1" error="1" timeout="1" aborted="1" /></ResultSummary></TestRun>"#;
        assert_eq!(counts(&parse(xml, &[])), (1, 4, 0));
        let xml = r#"<TestRun><Results>
<UnitTestResult testName="A" outcome="Timeout" />
<UnitTestResult testName="B" outcome="Error" />
<UnitTestResult testName="C" outcome="Aborted" />
<UnitTestResult testName="D" outcome="NotExecuted" /></Results></TestRun>"#;
        assert_eq!(counts(&parse(xml, &[])), (0, 3, 1));
    }

    // --- the limits of the result files ---

    #[test]
    fn the_size_limit_is_for_all_result_files_together() {
        let dir = tempfile::TempDir::new().unwrap();
        let results = dir.path().join("TestResults");
        std::fs::create_dir(&results).unwrap();
        let mut text = String::new();
        for name in ["a.trx", "b.trx"] {
            let path = results.join(name);
            std::fs::write(&path, "0123456789").unwrap();
            text.push_str(&format!("Results File: {}\n", path.display()));
        }
        assert_eq!(read_trx_files(&text, 20).map(|files| files.len()), Some(2));
        assert_eq!(read_trx_files(&text, 19), None);
        assert_eq!(read_trx_files(&text, 9), None);
    }

    // --- validate_trx_path tests ---

    #[test]
    fn test_validate_trx_path_rejects_non_trx_extension() {
        // A path that ends with .xml should be rejected regardless of filesystem state
        assert!(
            !validate_trx_path("/some/TestResults/results.xml"),
            "non-.trx extension must be rejected"
        );
    }

    #[test]
    fn test_validate_trx_path_rejects_no_extension() {
        assert!(
            !validate_trx_path("/some/TestResults/results"),
            "path with no extension must be rejected"
        );
    }

    #[test]
    fn test_validate_trx_path_rejects_nonexistent_file() {
        // A well-formed path that does not exist on disk must be rejected
        // (symlink_metadata will fail).
        assert!(
            !validate_trx_path("/nonexistent/TestResults/run.trx"),
            "nonexistent path must be rejected"
        );
    }

    #[test]
    fn test_validate_trx_path_accepts_real_trx_in_test_results() {
        // Create a real temporary .trx file inside a TestResults directory and
        // verify validate_trx_path accepts it.
        let dir = std::env::temp_dir().join("TestResults");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("run_accept.trx");
        std::fs::write(&path, b"<TestRun/>").expect("write temp trx");
        let path_str = path.to_string_lossy().to_string();
        let result = validate_trx_path(&path_str);
        let _ = std::fs::remove_file(&path);
        assert!(
            result,
            "real .trx in TestResults directory must be accepted"
        );
    }

    #[test]
    fn test_validate_trx_path_rejects_path_outside_cwd_and_test_results() {
        // A .trx file in /tmp (not within a TestResults ancestor and not under
        // cwd) should be rejected when the cwd is elsewhere. This guards against
        // path traversal via a crafted "Results File:" line in process output.
        let tmp_path = std::env::temp_dir().join("escape_guard.trx");
        let _ = std::fs::write(&tmp_path, b"<TestRun/>");
        let cwd = std::env::current_dir().unwrap_or_default();
        let has_test_results = tmp_path
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case("TestResults"));
        if !tmp_path.starts_with(&cwd) && !has_test_results {
            let path_str = tmp_path.to_string_lossy().to_string();
            assert!(
                !validate_trx_path(&path_str),
                "path outside cwd and TestResults must be rejected"
            );
        } else {
            // Guard skipped: temp_dir() is inside cwd or contains a
            // TestResults component on this system. The rejection path is
            // not exercisable without a path outside both roots. CI log
            // surfaces this so the skip is not silent.
            eprintln!(
                "[SKIP] test_validate_trx_path_rejects_path_outside_cwd_and_test_results: \
                 tmp_path={:?} is within cwd={:?} or contains TestResults; \
                 rejection assertion skipped on this system",
                tmp_path, cwd
            );
        }
        let _ = std::fs::remove_file(&tmp_path);
    }

    // --- parse_counters_element tests ---

    #[test]
    fn test_parse_counters_element_empty_returns_none() {
        let result = parse_counters_element(std::iter::empty());
        assert!(result.is_none(), "empty attributes must return None");
    }

    // --- parse_trx_xml without Counters element ---

    #[test]
    fn test_parse_trx_xml_derives_counts_from_entries_when_no_counters() {
        // TRX without a <Counters> element — counts must be derived from entries.
        // The xmlns attribute is intentionally omitted here: quick-xml uses raw
        // (non-namespace-aware) byte matching on element names, and the existing
        // TRX fixtures with xmlns work because Counters drives the summary there.
        // When there is no Counters element, entries are the only source — this
        // test validates that fallback path without triggering namespace quirks.
        let xml = r#"<?xml version="1.0"?>
<TestRun>
  <Results>
    <UnitTestResult testName="A" outcome="Passed" duration="00:00:00.01" />
    <UnitTestResult testName="B" outcome="Failed" duration="00:00:00.02">
      <Output><ErrorInfo><Message>Oops</Message></ErrorInfo></Output>
    </UnitTestResult>
  </Results>
</TestRun>"#;
        let result = parse_trx_xml(xml);
        assert!(result.is_some(), "should parse without Counters element");
        let r = result.unwrap();
        assert_eq!(r.summary.pass, 1);
        assert_eq!(r.summary.fail, 1);
        assert_eq!(r.summary.skip, 0);
    }
}
