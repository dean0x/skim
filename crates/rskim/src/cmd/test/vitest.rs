//! Vitest/Jest parser with three-tier degradation (#48)
//!
//! Parses vitest (and Jest-compatible) JSON output into structured `TestResult`.
//! Supports three degradation tiers:
//!
//! - **Tier 1 (JSON)**: Full JSON parse with brace-balance extraction to handle
//!   pnpm/dotenv prefix noise before the JSON payload.
//! - **Tier 2 (regex)**: Falls back to regex matching on summary lines when JSON
//!   parsing fails.
//! - **Tier 3 (passthrough)**: Returns raw output unchanged when nothing parses.

use std::collections::HashSet;
use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use crate::cmd::execution::is_npm_header;
use crate::output::ParseResult;
use crate::output::canonical::{ReportsFailure, TestEntry, TestOutcome, TestResult, TestSummary};
use crate::output::kept_lines::{Line, lines_of_view};

use super::shared::{
    ArgPreparation, JsonReports, TestKind, TestRunnerConfig, context_shows_the_rest,
    has_each_failure, json_reports, result_of_reports, run_test_runner, scrape_failures,
    skip_lines, text_shows_failure,
};

// ============================================================================
// Public entry point
// ============================================================================

/// Run vitest/jest with the given args, or read piped stdin, and parse the output.
///
/// `program` is the runner binary name (e.g. `"vitest"` or `"jest"`), used when
/// stdin is not piped and we need to spawn the process directly.
pub(crate) fn run(
    program: &str,
    args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    let config = TestRunnerConfig {
        program,
        kind: TestKind::Vitest,
        install_hint: &format!("Install {program} locally (npm install -D {program}) or globally"),
        node_fallback: true,
        env_overrides: &[],
    };

    run_test_runner(
        &config,
        args,
        show_stats,
        rec,
        // The typed command: skim adds no reporter and no flag.
        ArgPreparation {
            passthrough: |a: &[String]| a.to_vec(),
            normal: |a: &[String]| a.to_vec(),
        },
        parse_run,
    )
}

// ============================================================================
// Three-tier parser
// ============================================================================

/// The lines of a text report that never tell a cause: tests that pass or do not
/// run, and totals.
static RE_NO_CAUSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^\s*(?:[✓√○↓]\s.*|(?:PASS|RUN)\s.*|❯\s.*\(\d+ tests?\b.*|Ran all test suites.*|",
        r"(?:Tests|Test Files|Test Suites|Time|Start at|Duration):?\s.*)$",
    ))
    .expect("valid regex")
});

/// [`parse`] with the line by line proof of a run that passed. A view with no
/// failure context, such as that of an npm script, has only this proof.
pub(crate) fn parse_summary(raw: &str) -> ParseResult<TestResult> {
    match passed_text(raw) {
        Some(result) => {
            let note = "vitest: JSON parse failed, using regex";
            ParseResult::Degraded(result, vec![note.to_string()])
        }
        None => parse(raw),
    }
}

/// [`parse_summary`] for the test runners: the failure context below the summary
/// of a failed run is a proof too.
fn parse_run(raw: &str) -> ParseResult<TestResult> {
    parse_summary(raw).map(|result| {
        let proof = result.is_complete()
            || result.reports_failure()
                && has_each_failure(&result.summary, &result.entries)
                && context_shows_the_rest(raw, |line| RE_NO_CAUSE.is_match(line));
        result.complete_if(proof)
    })
}

// ============================================================================
// Runs that passed
// ============================================================================

/// The count line of the tests of a vitest run that passed.
static RE_VITEST_COUNTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\s*Tests  ((?:\d+ (?:passed|skipped|todo))(?: \| \d+ (?:skipped|todo))*)(?: \(\d+\)|(?: \| 0 failed)? \| \d+ total)$",
    )
    .expect("valid regex")
});

/// The count line of the tests of a jest run that passed.
static RE_JEST_COUNTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^Tests:\s+((?:\d+ (?:skipped|todo|passed), )*)\d+ total$").expect("valid regex")
});

/// The other lines of a vitest or jest run that passed: the header, a passed test or
/// file, and the totals.
static RE_PASSED_PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:\s*RUN\s+v\d\S*(?: .*)?|",
        r"\s*[✓√] .+|",
        r"\s*PASS\s+\S.*|",
        r"\s*Test Files\s+\d+ (?:passed|skipped)(?: \| \d+ skipped)? \(\d+\)|",
        r"\s*Start at\s+\d\d:\d\d:\d\d|",
        r"\s*Duration\s+[\d.]+m?s(?: \(.*\))?|",
        r"\s*Type Errors\s+no errors|",
        r"Test Suites:\s+(?:\d+ skipped, )?\d+ passed, (?:\d+ of )?\d+ total|",
        r"Snapshots:\s+(?:\d+ passed, )?\d+ total|",
        r"Time:\s+[\d.]+ ?m?s(?:, estimated [\d.]+ ?m?s)?|",
        r"Ran all test suites(?: (?:matching|related to) .*)?\.)$",
    ))
    .expect("valid regex")
});

/// A passed test that needed more than one try. Such a test can fail in the next run.
static RE_RETRIED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*[✓√] .*\(retry x\d+\)").expect("valid regex"));

/// The total of the files with a skipped count. jest does not name such a file.
static RE_SKIPPED_FILES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*Test (?:Files|Suites:)\s.*\b\d+ skipped\b").expect("valid regex")
});

/// The counts and the total of a line such as `Test Files  2 passed | 1 skipped (3)` or
/// `Test Suites: 1 skipped, 2 passed, 2 of 3 total`.
static RE_COUNTS_AND_TOTAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^\s*(?:Tests|Test Files|Test Suites|Snapshots):?\s+",
        r"((?:\d+ (?:passed|skipped|todo)(?: \| |, | ))+)(?:\d+ of )?\(?(\d+)(?:\)| total)$",
    ))
    .expect("valid regex")
});

/// Whether `line` has a total that its counts do not reach: a test or a file has no
/// result.
fn lacks_a_result(line: &str) -> bool {
    RE_COUNTS_AND_TOTAL.captures(line).is_some_and(|found| {
        let counts = found[1]
            .split([',', '|'])
            .filter(|count| !count.trim().is_empty());
        let sum = counts.map(|count| count.split_whitespace().next()?.parse::<usize>().ok());
        sum.sum::<Option<usize>>() != found[2].parse().ok()
    })
}

/// A test that did not run, in the text of vitest or jest.
static RE_NOT_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*[↓□○✎] (.+)$").expect("valid regex"));

/// The numbers of the lines that are a `describe` above its tests in a verbose run
/// of jest. Such a line counts only if a deeper test line follows it.
fn describe_lines(lines: &[&str]) -> HashSet<usize> {
    let mut found = HashSet::new();
    // The line numbers and indents of the headings that still wait for their test.
    let mut waiting: Vec<(usize, usize)> = Vec::new();
    for (number, line) in lines
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        let text = line.trim_start();
        let indent = line.len() - text.len();
        let deeper = indent > waiting.last().map_or(0, |&(_, indent)| indent);
        let is_test = text.starts_with(['✓', '√']) || RE_NOT_RUN.is_match(line);
        if is_test && deeper {
            found.extend(waiting.drain(..).map(|(number, _)| number));
        } else if deeper
            && !RE_PASSED_PROGRESS.is_match(line)
            && !RE_VITEST_COUNTS.is_match(line)
            && !text.starts_with("console.")
        {
            waiting.push((number, indent));
        } else {
            waiting.clear();
        }
    }
    found
}

/// The view of a text report of vitest or jest, only if the report is of a run that
/// passed. It keeps each line without the form of such a run, up to the bound of
/// [`lines_of_view`]: a printed text, an obsolete snapshot or a warning. A retried test and
/// the count of skipped files stay too. A line of a failed test, or a total above its
/// counts, gives `None`.
pub(crate) fn passed_text(raw: &str) -> Option<TestResult> {
    let cleaned = crate::output::strip_ansi_cow(raw);
    if text_shows_failure(&cleaned, TestKind::Vitest) || cleaned.lines().any(lacks_a_result) {
        return None;
    }
    let lines: Vec<&str> = without_npm_header(&cleaned).lines().collect();
    let described = describe_lines(&lines);
    let (mut pass, mut skip, mut runs) = (0, 0, 0);
    let mut not_run = Vec::new();
    let rest = lines
        .iter()
        .enumerate()
        .filter(|(number, _)| !described.contains(number))
        .map(|(_, line)| *line);
    let other = lines_of_view(rest, |line| {
        let counts = RE_VITEST_COUNTS
            .captures(line)
            .or_else(|| RE_JEST_COUNTS.captures(line));
        if let Some(counts) = counts {
            for count in counts[1].split([',', '|']) {
                let mut words = count.split_whitespace();
                let (Some(number), Some(word)) = (words.next(), words.next()) else {
                    continue;
                };
                let Ok(number) = number.parse::<usize>() else {
                    return Line::Unknown;
                };
                match word {
                    "passed" => pass += number,
                    _ => skip += number,
                }
            }
            runs += 1;
        } else if let Some(entry) = RE_NOT_RUN.captures(line) {
            not_run.push(TestEntry {
                name: entry[1].to_string(),
                outcome: TestOutcome::Skip,
                detail: None,
            });
        } else if RE_RETRIED.is_match(line) {
            return Line::Shown(line.to_string());
        } else if !RE_PASSED_PROGRESS.is_match(line) {
            return Line::Unknown;
        } else if RE_SKIPPED_FILES.is_match(line) {
            return Line::Shown(line.to_string());
        }
        Line::Known
    })?;
    if runs == 0 {
        return None;
    }
    let summary = TestSummary {
        pass,
        fail: 0,
        skip,
        duration_ms: None,
    };
    let mut lines = skip_lines(&not_run);
    lines.extend(other);
    Some(
        TestResult::new(summary, not_run)
            .with_lines(&lines.join("\n"))
            .complete_if(true),
    )
}

/// `text` without the lines that npm prints before a script starts.
pub(crate) fn without_npm_header(text: &str) -> &str {
    let mut lines = text.trim_start().splitn(3, '\n');
    match (lines.next(), lines.next(), lines.next()) {
        (Some(script), Some(command), Some(rest)) if is_npm_header(script, command) => rest,
        _ => text,
    }
}

/// Whether the piped text of a vitest or jest run shows a failure.
pub(crate) fn piped_text_failed(text: &str) -> bool {
    super::shared::piped_text_failed(&parse(text), TestKind::Vitest, text)
}

/// Parse vitest/jest output through three degradation tiers.
pub(crate) fn parse(raw: &str) -> ParseResult<TestResult> {
    // Tier 1: Try JSON parse
    if let Some(result) = try_parse_json(raw) {
        return ParseResult::Full(result);
    }

    // Tier 2: Try regex fallback
    if let Some(result) = try_parse_regex(raw) {
        return ParseResult::Degraded(
            result,
            vec!["vitest: JSON parse failed, using regex".to_string()],
        );
    }

    // Tier 3: Passthrough
    ParseResult::Passthrough(raw.to_string())
}

// ============================================================================
// Tier 1: JSON parsing with brace-balance extraction
// ============================================================================

/// Vitest JSON output structure (subset we care about).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct VitestJson {
    #[serde(default)]
    num_passed_tests: usize,
    /// Every report has it, so its presence tells a report from other JSON.
    num_failed_tests: Option<usize>,
    #[serde(default)]
    num_pending_tests: usize,
    #[serde(default, deserialize_with = "null_as_empty")]
    test_results: Vec<VitestTestSuite>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct VitestTestSuite {
    /// Path of the test file.
    #[serde(default, deserialize_with = "null_as_empty")]
    name: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    status: String,
    /// Why the file failed.
    #[serde(default, deserialize_with = "null_as_empty")]
    message: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    assertion_results: Vec<VitestAssertion>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct VitestAssertion {
    #[serde(deserialize_with = "null_as_empty")]
    status: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    full_name: String,
    #[serde(default, deserialize_with = "null_as_empty")]
    failure_messages: Vec<String>,
}

/// Read `null` as an empty list or an empty text, so that one such field does not
/// make the whole report unreadable.
fn null_as_empty<'de, D, T>(field: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de> + Default,
{
    let value: Option<T> = serde::Deserialize::deserialize(field)?;
    Ok(value.unwrap_or_default())
}

/// Add up the JSON reports of the run: a workspace prints one for each package.
///
/// Workspace lines, dotenv messages and other text can come before a report.
///
/// A test file that does not load has no assertion, and `numFailedTests` does
/// not count it. It becomes one failed entry with the file's own message.
fn try_parse_json(raw: &str) -> Option<TestResult> {
    let cleaned = crate::output::strip_ansi_cow(raw);
    let JsonReports {
        reports,
        nothing_else,
    } = json_reports(&cleaned, |r: &VitestJson| r.num_failed_tests.is_some());
    if reports.is_empty() {
        return None;
    }

    let mut failed_files = 0;
    let mut entries = Vec::new();
    for suite in reports.iter().flat_map(|report| &report.test_results) {
        for assertion in &suite.assertion_results {
            let outcome = match assertion.status.as_str() {
                "passed" => TestOutcome::Pass,
                "failed" => TestOutcome::Fail,
                "pending" | "skipped" | "todo" => TestOutcome::Skip,
                _ => TestOutcome::Skip,
            };

            let detail = if assertion.failure_messages.is_empty() {
                None
            } else {
                Some(assertion.failure_messages.join("\n"))
            };

            entries.push(TestEntry {
                name: assertion.full_name.clone(),
                outcome,
                detail,
            });
        }

        let has_failed_test = suite.assertion_results.iter().any(|a| a.status == "failed");
        if suite.status == "failed" && !has_failed_test {
            failed_files += 1;
            entries.push(TestEntry {
                name: suite.name.clone(),
                outcome: TestOutcome::Fail,
                detail: Some(suite.message.trim().to_string()).filter(|m| !m.is_empty()),
            });
        }
    }

    let sum = |count: fn(&VitestJson) -> usize| reports.iter().map(count).sum::<usize>();
    let summary = TestSummary {
        pass: sum(|r| r.num_passed_tests),
        fail: sum(|r| r.num_failed_tests.unwrap_or(0)) + failed_files,
        skip: sum(|r| r.num_pending_tests),
        duration_ms: None,
    };

    // Jest repeats the failure texts in the message of the file, each below a `●`
    // line. Any other message next to a failed test has no place in the summary.
    let messages_show = reports.iter().flat_map(|r| &r.test_results).all(|suite| {
        let message = suite.message.trim();
        let tests = suite.assertion_results.iter();
        let texts: usize = tests.map(|a| a.failure_messages.len()).sum();
        message.is_empty()
            || (1..=texts).contains(&message.matches('●').count())
            || entries
                .iter()
                .any(|e| e.name == suite.name && e.detail.as_deref() == Some(message))
    });
    let reads_all = nothing_else && messages_show;
    Some(result_of_reports(summary, entries, reads_all))
}

// ============================================================================
// Tier 2: Regex fallback
// ============================================================================

/// Vitest pipe-format summary regex (compiled once).
///
/// Matches: "Tests  3 passed | 0 failed | 3 total"
static PIPE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"Tests\s+(\d+)\s+passed\s*\|\s*(\d+)\s+failed\s*\|\s*(\d+)\s+total")
        .expect("PIPE_RE is a valid regex")
});

/// Jest comma-format summary regex (compiled once).
///
/// Matches: "Tests: 5 passed, 2 failed, 7 total"
static COMMA_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"Tests:\s+(\d+)\s+passed(?:,\s+(\d+)\s+failed)?(?:,\s+(\d+)\s+total)?")
        .expect("COMMA_RE is a valid regex")
});

/// Each summary line of tests, also in a form that has no counts here.
static TESTS_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Tests:?\s+\d+\s+[a-z]").expect("TESTS_LINE_RE is a valid regex"));

/// A failed test file in the text summary: `Test Suites: 1 failed` (jest) or
/// `Test Files  1 failed` (vitest).
static FAILED_FILES_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*Test (?:Suites:|Files)\s+[1-9]\d* failed")
        .expect("FAILED_FILES_RE is a valid regex")
});

/// Try to parse test summary from plain text output using regex patterns.
///
/// A failed file with no failed test gives `None`: the counts alone read as a
/// success.
///
/// When failures are detected, individual test names are scraped via
/// [`scrape_failures`] so the Tier-2 result includes a list of failing
/// tests rather than an empty entries list (AD-Commit2, 2026-04-11).
fn try_parse_regex(raw: &str) -> Option<TestResult> {
    parse_counts(raw).filter(|r| r.summary.fail > 0 || !FAILED_FILES_RE.is_match(raw))
}

/// Add up the summary lines, one for each run in the text.
///
/// `None` if one of them has a form that is not read here: the counts of the
/// others are then not the whole result.
fn parse_counts(raw: &str) -> Option<TestResult> {
    // Strip ANSI once here; pass `cleaned` into `scrape_failures` so it can
    // skip its own ANSI-strip pass (fast-path in shared::scrape_failures detects
    // the absence of ESC bytes and borrows the slice directly — no second scan).
    let cleaned = crate::output::strip_ansi(raw);

    let mut lines = 0;
    let mut summary = TestSummary {
        pass: 0,
        fail: 0,
        skip: 0,
        duration_ms: None,
    };
    for caps in PIPE_RE
        .captures_iter(&cleaned)
        .chain(COMMA_RE.captures_iter(&cleaned))
    {
        // The counts of failed and of all tests are optional.
        let number = |group| caps.get(group).map(|m| m.as_str().parse::<usize>());
        let pass = number(1)?.ok()?;
        let fail = number(2).unwrap_or(Ok(0)).ok()?;
        let total = number(3).unwrap_or(Ok(pass + fail)).ok()?;
        lines += 1;
        summary.pass += pass;
        summary.fail += fail;
        summary.skip += total.saturating_sub(pass + fail);
    }
    if lines == 0 || lines < TESTS_LINE_RE.find_iter(&cleaned).count() {
        return None;
    }

    let entries = if summary.fail > 0 {
        scrape_failures(&cleaned, TestKind::Vitest)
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
    use crate::cmd::test_utils::load_fixture;

    // ========================================================================
    // Tier 1: JSON parsing tests
    // ========================================================================

    #[test]
    fn test_tier1_clean_json() {
        let input = load_fixture("test", "vitest_pass.json");
        let result = parse(&input);

        assert!(
            result.is_full(),
            "expected Full, got {}",
            result.tier_name()
        );
        if let ParseResult::Full(test_result) = result {
            assert_eq!(test_result.summary.pass, 3);
            assert_eq!(test_result.summary.fail, 0);
            assert_eq!(test_result.summary.skip, 0);
            assert_eq!(test_result.entries.len(), 3);
        }
    }

    #[test]
    fn test_tier1_with_failures() {
        let input = load_fixture("test", "vitest_fail.json");
        let result = parse(&input);

        assert!(
            result.is_full(),
            "expected Full, got {}",
            result.tier_name()
        );
        if let ParseResult::Full(test_result) = result {
            assert_eq!(test_result.summary.pass, 1);
            assert_eq!(test_result.summary.fail, 1);
            assert_eq!(test_result.summary.skip, 1);

            // Check failure details
            let failed_entry = test_result
                .entries
                .iter()
                .find(|e| e.outcome == TestOutcome::Fail)
                .expect("should have a failed entry");
            assert_eq!(failed_entry.name, "math > divides");
            assert!(
                failed_entry
                    .detail
                    .as_ref()
                    .unwrap()
                    .contains("Expected 0, received Infinity"),
                "failure detail should contain the error message"
            );

            // Check skip/pending
            let skipped_entry = test_result
                .entries
                .iter()
                .find(|e| e.outcome == TestOutcome::Skip)
                .expect("should have a skipped entry");
            assert_eq!(skipped_entry.name, "math > todo test");
        }
    }

    #[test]
    fn test_tier1_pnpm_prefix_noise() {
        let input = load_fixture("test", "vitest_pnpm_prefix.json");
        let result = parse(&input);

        assert!(
            result.is_full(),
            "expected Full despite pnpm prefix noise, got {}",
            result.tier_name()
        );
        if let ParseResult::Full(test_result) = result {
            assert_eq!(test_result.summary.pass, 2);
            assert_eq!(test_result.summary.fail, 0);
        }
    }

    /// Other JSON on the console comes first: it is not the report.
    #[test]
    fn test_tier1_skips_json_that_is_no_report() {
        let input = "{project} {} {\"port\":3000} { open\n\
                     {\"numPassedTests\":1,\"numFailedTests\":2,\"testResults\":[]}";
        let result = try_parse_json(input).unwrap();
        assert_eq!((result.summary.pass, result.summary.fail), (1, 2));
        assert!(try_parse_json("{} {\"port\":3000}").is_none());
    }

    #[test]
    fn test_tier1_file_that_does_not_load_is_a_failure() {
        let input = r#"{"numPassedTests":1,"numFailedTests":0,"testResults":[
            {"name":"/w/a.test.js","status":"failed","message":"Failed to load url ./nope.js","assertionResults":[]},
            {"name":"/w/b.test.js","status":"passed","message":"","assertionResults":[{"status":"passed","fullName":"b"}]}]}"#;
        let result = try_parse_json(input).unwrap();
        assert_eq!((result.summary.pass, result.summary.fail), (1, 1));
        let failed = &result.entries[0];
        assert_eq!(failed.name, "/w/a.test.js");
        assert_eq!(
            failed.detail.as_deref(),
            Some("Failed to load url ./nope.js")
        );
    }

    /// The summary replaces the report only if it holds each message of a file.
    #[test]
    fn test_tier1_a_message_with_another_failure_keeps_the_report() {
        for (message, replaces) in [
            ("", true),
            ("  ● adds\\n\\n    Expected 3", true),
            (
                "  ● adds\\n\\n    Expected 3\\n  ● Test suite failed to run",
                false,
            ),
            ("the afterAll hook broke", false),
        ] {
            let input = format!(
                r#"{{"numPassedTests":0,"numFailedTests":1,"testResults":[
                {{"name":"/w/a.test.js","status":"failed","message":"{message}","assertionResults":[
                {{"status":"failed","fullName":"adds","failureMessages":["Expected 3"]}}]}}]}}"#
            );
            let result = try_parse_json(&input).unwrap();
            assert_eq!(result.replaces_reports, replaces, "{message}");
        }
    }

    #[test]
    fn test_tier1_null_field_reads_as_empty() {
        let input = r#"{"numPassedTests":2,"numFailedTests":0,"testResults":[
            {"name":"/w/a.test.js","status":"failed","message":null,"assertionResults":null,"testResults":null},
            {"name":null,"status":null,"message":null,"assertionResults":[
                {"status":"passed","fullName":null,"failureMessages":null},
                {"status":"passed","fullName":"b","failureMessages":[]}]}]}"#;
        let result = try_parse_json(input).expect("a report");
        assert_eq!((result.summary.pass, result.summary.fail), (2, 1));
        let failed = &result.entries[0];
        assert_eq!(failed.name, "/w/a.test.js");
        assert_eq!((failed.outcome, &failed.detail), (TestOutcome::Fail, &None));

        let no_suites = r#"{"numPassedTests":0,"numFailedTests":0,"testResults":null}"#;
        assert!(parse(no_suites).is_full());
    }

    /// The text summary counts tests only, so a failed file next to tests that
    /// pass is no result: the plain text goes out.
    #[test]
    fn test_tier2_failed_file_without_failed_test_is_not_a_pass() {
        let jest = "Test Suites: 1 failed, 1 passed, 2 total\nTests:       3 passed, 3 total\n";
        assert!(parse(jest).is_passthrough());
    }

    #[test]
    fn test_tier1_ansi_encoded_json() {
        // JSON wrapped in ANSI escape codes (e.g., vitest with colored output)
        let input = "\x1b[1m\x1b[32m{\"numTotalTestSuites\":1,\"numPassedTestSuites\":1,\"numFailedTestSuites\":0,\"numPassedTests\":2,\"numFailedTests\":0,\"numPendingTests\":0,\"testResults\":[{\"assertionResults\":[{\"status\":\"passed\",\"fullName\":\"test_a\",\"failureMessages\":[]},{\"status\":\"passed\",\"fullName\":\"test_b\",\"failureMessages\":[]}]}]}\x1b[0m";
        let result = parse(input);

        assert!(
            result.is_full(),
            "expected Full for ANSI-wrapped JSON, got {}",
            result.tier_name()
        );
        if let ParseResult::Full(test_result) = result {
            assert_eq!(test_result.summary.pass, 2);
            assert_eq!(test_result.summary.fail, 0);
            assert_eq!(test_result.entries.len(), 2);
        }
    }

    // ========================================================================
    // Tier 2: Regex fallback tests
    // ========================================================================

    #[test]
    fn test_tier2_regex_fallback_pipe_format() {
        let input = "Tests  3 passed | 0 failed | 3 total";
        let result = parse(input);

        assert!(
            result.is_degraded(),
            "expected Degraded, got {}",
            result.tier_name()
        );
        if let ParseResult::Degraded(test_result, markers) = result {
            assert_eq!(test_result.summary.pass, 3);
            assert_eq!(test_result.summary.fail, 0);
            assert_eq!(test_result.summary.skip, 0);
            assert!(markers.contains(&"vitest: JSON parse failed, using regex".to_string()));
        }
    }

    #[test]
    fn test_tier2_regex_fallback_comma_format() {
        let input = "Tests: 5 passed, 2 failed, 7 total";
        let result = parse(input);

        assert!(
            result.is_degraded(),
            "expected Degraded, got {}",
            result.tier_name()
        );
        if let ParseResult::Degraded(test_result, _) = result {
            assert_eq!(test_result.summary.pass, 5);
            assert_eq!(test_result.summary.fail, 2);
            assert_eq!(test_result.summary.skip, 0);
        }
    }

    #[test]
    fn test_tier2_regex_within_larger_output() {
        let input = "\
Some vitest output here
Running tests...
Tests  10 passed | 2 failed | 12 total
Duration: 1.5s";
        let result = parse(input);

        assert!(
            result.is_degraded(),
            "expected Degraded, got {}",
            result.tier_name()
        );
        if let ParseResult::Degraded(test_result, _) = result {
            assert_eq!(test_result.summary.pass, 10);
            assert_eq!(test_result.summary.fail, 2);
            assert_eq!(test_result.summary.skip, 0);
        }
    }

    /// AD-Commit2 integration: Tier-2 vitest path must scrape failing-test names
    /// from the real fixture and populate `entries` (not `vec![]`). Regression
    /// guard for the original scrape_failures wiring + the indented-line regex.
    #[test]
    fn test_tier2_regex_scrapes_failing_test_names_from_fixture() {
        let fixture = std::fs::read_to_string({
            let mut p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            p.push("tests/fixtures/cmd/test/vitest_regex_fail.txt");
            p
        })
        .expect("fixture must load");
        let result = try_parse_regex(&fixture).expect("must parse");
        assert!(result.summary.fail > 0, "fixture must declare failures");
        assert!(
            !result.entries.is_empty(),
            "Tier-2 must populate failing test names from vitest output, got empty entries"
        );
        assert!(
            result
                .entries
                .iter()
                .any(|e| e.name.contains("divides by zero")),
            "entries must include the failing test name 'divides by zero': {:?}",
            result.entries
        );
    }

    // ========================================================================
    // Tier 3: Passthrough tests
    // ========================================================================

    #[test]
    fn test_tier3_passthrough() {
        let input = "completely unparseable output with no test info";
        let result = parse(input);

        assert!(
            result.is_passthrough(),
            "expected Passthrough, got {}",
            result.tier_name()
        );
    }
}
