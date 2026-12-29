//! Playwright test parser with three-tier degradation (#118).
//!
//! Parses `playwright test` output into structured `TestResult`.
//!
//! Three tiers:
//! - **Tier 1 (JSON)**: `--reporter json` produces a JSON report
//! - **Tier 2 (regex)**: Falls back to regex on summary lines
//! - **Tier 3 (passthrough)**: Returns raw output unchanged

use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use crate::output::ParseResult;
use crate::output::canonical::{ReportsFailure, TestEntry, TestOutcome, TestResult, TestSummary};
use crate::output::kept_lines::{Line, lines_of_view};

use super::shared::{
    ArgPreparation, TestKind, TestRunnerConfig, json_reports, result_of_reports, run_test_runner,
    text_shows_failure,
};

// ============================================================================
// Tier-2 regex patterns
// ============================================================================

/// Playwright summary, one line for each count: `  3 passed (5s)`, `  2 failed`.
/// A test name can have the same words.
static RE_PW_PASSED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*(\d+)\s+passed\b").expect("valid regex"));
static RE_PW_FAILED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*(\d+)\s+failed\b").expect("valid regex"));
static RE_PW_SKIPPED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*(\d+)\s+skipped\b").expect("valid regex"));

// ============================================================================
// Failure regex for scrape (Tier 2)
// ============================================================================

static RE_PW_FAIL_LINE: LazyLock<Regex> = LazyLock::new(|| {
    // Playwright marks failures with `✘` or `×` prefixed lines
    Regex::new(r"^\s*[✘×]\s+(.+?)(?:\s+\(\d+ms\))?$").expect("valid regex")
});

// ============================================================================
// Passed run of the list, line and dot reporters
// ============================================================================

/// The lines of a passed run that tell only its progress.
static RE_PW_PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:Running \d+ tests? using \d+ workers?(?:, shard \d+ of \d+)?|",
        r"\s*[✓✔]\s+\d+ .* › .*|\s*\[\d+/\d+\] .* › .*|[·°]+|",
        r"To open last HTML report run:|\s*npx playwright show-report\b.*)$",
    ))
    .expect("valid regex")
});

/// A skipped test of the list reporter.
static RE_PW_SKIPPED_TEST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*-\s+\d+ (.* › .*)$").expect("valid regex"));

/// A count line of a passed run: `  3 passed (3.4s)`, `  1 skipped`.
static RE_PW_TOTAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(\d+) (?:(passed) \([\d.]+(?:ms|s|m|h)\)|skipped)$").expect("valid regex")
});

/// The view of a run that passed: the counts, and each line that is no progress, up
/// to the bound of [`lines_of_view`]. A line of a failed or flaky test gives `None`.
fn passed_run(text: &str) -> Option<TestResult> {
    let (mut pass, mut skip, mut ended) = (0_usize, 0_usize, false);
    let other = lines_of_view(text.lines(), |line| {
        if let Some(total) = RE_PW_TOTAL.captures(line)
            && let Ok(count) = total[1].parse::<usize>()
        {
            match total.get(2) {
                Some(_) => (pass, ended) = (pass.saturating_add(count), true),
                None => skip = skip.saturating_add(count),
            }
        } else if let Some(skipped) = RE_PW_SKIPPED_TEST.captures(line) {
            return Line::Shown(format!(" SKIP: {}", &skipped[1]));
        } else if !RE_PW_PROGRESS.is_match(line) {
            return Line::Unknown;
        }
        Line::Known
    })?;
    let fails = |line: &String| {
        ["flaky", "interrupted", "did not run", "✘", "×"]
            .iter()
            .any(|sign| line.contains(sign))
    };
    if !ended || other.iter().any(fails) || text_shows_failure(text, TestKind::Playwright) {
        return None;
    }
    let summary = TestSummary {
        pass,
        fail: 0,
        skip,
        duration_ms: None,
    };
    let result = TestResult::new(summary, vec![]).with_lines(&other.join("\n"));
    Some(result.complete_if(true))
}

// ============================================================================
// Public entry point
// ============================================================================

/// Run `playwright test [args...]`.
///
/// Strips the `test` subcommand token (already verified by the dispatcher)
/// so that `should_read_stdin` sees the real user args. The subcommand is
/// re-prepended in `prepare_args` for the spawn path.
pub(crate) fn run(
    args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    let config = TestRunnerConfig {
        program: "playwright",
        kind: TestKind::Playwright,
        install_hint: "Install Playwright (npm install -D @playwright/test)",
        node_fallback: true,
        env_overrides: &[],
    };

    let user_args = if args.first().map(String::as_str) == Some("test") {
        &args[1..]
    } else {
        args
    };

    run_test_runner(
        &config,
        user_args,
        show_stats,
        rec,
        // The typed command, with the subcommand that the dispatcher took. No reporter
        // flag: the JSON of a run holds what a test printed, and skim cannot give the
        // typed output back from it.
        ArgPreparation {
            passthrough: |a: &[String]| with_subcommand(a),
            normal: |a: &[String]| with_subcommand(a),
        },
        parse,
    )
}

fn with_subcommand(args: &[String]) -> Vec<String> {
    std::iter::once("test".to_string())
        .chain(args.iter().cloned())
        .collect()
}

// ============================================================================
// Three-tier parser
// ============================================================================

fn parse(raw: &str) -> ParseResult<TestResult> {
    if let Some(result) = try_parse_json(raw) {
        return ParseResult::Full(result);
    }

    if let Some(result) = passed_run(&crate::output::strip_ansi_cow(raw)) {
        return ParseResult::Full(result);
    }

    if let Some(result) = try_parse_regex(raw) {
        return ParseResult::Degraded(
            result,
            vec!["playwright: JSON parse failed, using regex".to_string()],
        );
    }

    ParseResult::Passthrough(raw.to_string())
}

// ============================================================================
// Tier 1: JSON parsing
// ============================================================================

/// Playwright JSON report structure (subset).
#[derive(serde::Deserialize)]
struct PlaywrightReport {
    /// Only a suite has a title, so a title tells a suite of a cut report from
    /// the report itself.
    title: Option<String>,
    suites: Option<Vec<PlaywrightSuite>>,
    stats: Option<PlaywrightStats>,
    /// Errors outside a test: a spec that does not load, a failed global setup.
    #[serde(default)]
    errors: Vec<PlaywrightError>,
}

impl PlaywrightReport {
    fn is_report(&self) -> bool {
        self.title.is_none() && (self.suites.is_some() || self.stats.is_some())
    }
}

#[derive(serde::Deserialize, Default)]
struct PlaywrightStats {
    #[serde(default)]
    expected: usize,
    #[serde(default)]
    unexpected: usize,
    #[serde(default)]
    flaky: usize,
    #[serde(default)]
    skipped: usize,
    #[serde(default)]
    duration: f64,
}

#[derive(serde::Deserialize)]
struct PlaywrightSuite {
    #[serde(default)]
    suites: Vec<PlaywrightSuite>,
    #[serde(default)]
    specs: Vec<PlaywrightSpec>,
}

#[derive(serde::Deserialize)]
struct PlaywrightSpec {
    title: Option<String>,
    #[serde(default)]
    tests: Vec<PlaywrightTest>,
}

#[derive(serde::Deserialize)]
struct PlaywrightTest {
    /// Verdict over all tries: `expected`, `unexpected`, `flaky` or `skipped`.
    status: Option<String>,
    /// One result for each try.
    #[serde(default)]
    results: Vec<PlaywrightResult>,
}

impl PlaywrightTest {
    /// Whether the run stopped in the middle of this test. Playwright counts
    /// such a test as skipped.
    fn interrupted(&self) -> bool {
        self.last_status() == Some("interrupted")
    }

    fn last_status(&self) -> Option<&str> {
        self.results.last().and_then(|r| r.status.as_deref())
    }

    fn outcome(&self) -> TestOutcome {
        if self.interrupted() {
            return TestOutcome::Fail;
        }
        match self.status.as_deref().or(self.last_status()) {
            Some("expected" | "flaky" | "passed") => TestOutcome::Pass,
            Some("unexpected" | "failed" | "timedOut") => TestOutcome::Fail,
            _ => TestOutcome::Skip,
        }
    }
}

#[derive(serde::Deserialize)]
struct PlaywrightResult {
    status: Option<String>,
    /// The first of `errors`.
    error: Option<PlaywrightError>,
    /// A soft assertion does not stop the test, so a try can have more errors.
    #[serde(default)]
    errors: Vec<PlaywrightError>,
}

#[derive(serde::Deserialize)]
struct PlaywrightError {
    message: Option<String>,
    snippet: Option<String>,
    location: Option<PlaywrightLocation>,
}

#[derive(serde::Deserialize)]
struct PlaywrightLocation {
    file: String,
    #[serde(default)]
    line: usize,
}

impl PlaywrightError {
    fn text(&self) -> String {
        [self.message.as_deref(), self.snippet.as_deref()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Add up the reports in `raw`, one for each run.
fn try_parse_json(raw: &str) -> Option<TestResult> {
    let cleaned = crate::output::strip_ansi_cow(raw);

    let found = json_reports(&cleaned, PlaywrightReport::is_report);
    let results: Vec<TestResult> = found.reports.iter().map(read_report).collect();
    if results.is_empty() {
        return None;
    }
    let sum = |count: fn(&TestSummary) -> usize| results.iter().map(|r| count(&r.summary)).sum();
    let summary = TestSummary {
        pass: sum(|s| s.pass),
        fail: sum(|s| s.fail),
        skip: sum(|s| s.skip),
        duration_ms: results
            .iter()
            .filter_map(|r| r.summary.duration_ms)
            .reduce(u64::saturating_add),
    };
    let entries: Vec<TestEntry> = results.into_iter().flat_map(|r| r.entries).collect();
    // The summary has the errors of the failed tests only. A flaky test has errors too,
    // and it can fail the run (`--fail-on-flaky-tests`).
    let shows_each_error = entries
        .iter()
        .all(|e| e.outcome == TestOutcome::Fail || e.detail.is_none());
    // Only the report has what a test printed: `"stdout": [{"text": …}]`, or `buffer`
    // for bytes.
    let prints = ["\"text\":", "\"buffer\":"]
        .iter()
        .any(|key| cleaned.contains(key));
    let result = result_of_reports(
        summary,
        entries,
        found.nothing_else && shows_each_error && !prints,
    );
    // A failed test without an error passed, but it is marked with `test.fail()`, or the
    // run stopped in it. Only the report tells which.
    let complete = result.replaces_reports;
    Some(result.complete_if(complete))
}

fn read_report(report: &PlaywrightReport) -> TestResult {
    let mut entries: Vec<TestEntry> = Vec::new();
    let suites = report.suites.as_deref().unwrap_or_default();
    let interrupted = collect_entries_from_suites(suites, &mut entries);

    let (pass, fail, skip) = if let Some(stats) = &report.stats {
        (
            stats.expected + stats.flaky,
            stats.unexpected + interrupted,
            stats.skipped.saturating_sub(interrupted),
        )
    } else {
        // Compute from entries
        let pass = entries
            .iter()
            .filter(|e| e.outcome == TestOutcome::Pass)
            .count();
        let fail = entries
            .iter()
            .filter(|e| e.outcome == TestOutcome::Fail)
            .count();
        let skip = entries
            .iter()
            .filter(|e| e.outcome == TestOutcome::Skip)
            .count();
        (pass, fail, skip)
    };

    // `stats` counts tests only, so each error outside a test is one more failure.
    let fail = fail + report.errors.len();
    entries.extend(report.errors.iter().map(|error| TestEntry {
        name: error.location.as_ref().map_or_else(
            || "error outside a test".to_string(),
            |at| format!("{}:{}", at.file, at.line),
        ),
        outcome: TestOutcome::Fail,
        detail: Some(error.text()),
    }));

    let duration_ms = report.stats.as_ref().map(|s| s.duration as u64);

    let summary = TestSummary {
        pass,
        fail,
        skip,
        duration_ms,
    };

    TestResult::new(summary, entries)
}

/// Recursively collect test entries from nested suites.
///
/// `depth` tracks call depth; recursion stops at `MAX_SUITE_DEPTH` to prevent
/// stack overflows from pathologically-deep or adversarial JSON payloads.
/// Entry count is NOT capped (#317): entries are a subset of input already
/// bounded by the JSON guardrail, and test names are diagnostics.
const MAX_SUITE_DEPTH: usize = 64;

///
/// Returns the number of interrupted tests.
fn collect_entries_from_suites(suites: &[PlaywrightSuite], entries: &mut Vec<TestEntry>) -> usize {
    collect_entries_from_suites_inner(suites, entries, 0)
}

fn collect_entries_from_suites_inner(
    suites: &[PlaywrightSuite],
    entries: &mut Vec<TestEntry>,
    depth: usize,
) -> usize {
    if depth >= MAX_SUITE_DEPTH {
        return 0;
    }
    let mut interrupted = 0;
    for suite in suites {
        interrupted += collect_entries_from_suites_inner(&suite.suites, entries, depth + 1);
        for spec in &suite.specs {
            for test in &spec.tests {
                if test.interrupted() {
                    interrupted += 1;
                }
                // Each try can fail for another reason.
                let errors = test.results.iter().flat_map(|r| match &r.errors[..] {
                    [] => r.error.as_slice(),
                    errors => errors,
                });
                let mut texts: Vec<String> = errors.map(PlaywrightError::text).collect();
                texts.dedup();
                entries.push(TestEntry {
                    name: spec.title.clone().unwrap_or_default(),
                    outcome: test.outcome(),
                    detail: (!texts.is_empty()).then(|| texts.join("\n")),
                });
            }
        }
    }
    interrupted
}

// ============================================================================
// Tier 2: Regex fallback
// ============================================================================

fn try_parse_regex(raw: &str) -> Option<TestResult> {
    let cleaned = crate::output::strip_ansi_cow(raw);

    // One set of summary lines for each run.
    let sum = |re: &Regex| -> usize {
        re.captures_iter(&cleaned)
            .filter_map(|c| c[1].parse::<usize>().ok())
            .sum()
    };
    let pass = sum(&RE_PW_PASSED);
    let fail = sum(&RE_PW_FAILED);
    let skip = sum(&RE_PW_SKIPPED);

    // Only proceed if we found at least one count
    if pass == 0 && fail == 0 && skip == 0 {
        return None;
    }

    let entries = if fail > 0 {
        // Scrape failure names from playwright output
        let mut entries = Vec::new();
        for line in cleaned.lines() {
            if let Some(caps) = RE_PW_FAIL_LINE.captures(line) {
                let name = caps[1].trim().to_string();
                if !name.is_empty() {
                    entries.push(TestEntry {
                        name,
                        outcome: TestOutcome::Fail,
                        detail: None,
                    });
                }
            }
            if entries.len() >= 100 {
                break;
            }
        }
        entries
    } else {
        vec![]
    };

    let summary = TestSummary {
        pass,
        fail,
        skip,
        duration_ms: None,
    };

    Some(TestResult::new(summary, entries))
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const PW_PASS_JSON: &str = r#"{"version":"1.40.0","stats":{"startTime":"2026-01-01T00:00:00.000Z","duration":1234,"expected":3,"unexpected":0,"flaky":0,"skipped":0},"suites":[{"title":"home","file":"tests/home.spec.ts","suites":[],"specs":[{"title":"has title","ok":true,"tests":[{"timeout":30000,"annotations":[],"expectedStatus":"passed","projectId":"chromium","results":[{"status":"expected","duration":500,"error":null}]}]}]},{"title":"login","file":"tests/login.spec.ts","suites":[],"specs":[{"title":"can login","ok":true,"tests":[{"timeout":30000,"annotations":[],"expectedStatus":"passed","projectId":"chromium","results":[{"status":"expected","duration":600,"error":null}]},{"timeout":30000,"annotations":[],"expectedStatus":"passed","projectId":"firefox","results":[{"status":"expected","duration":700,"error":null}]}]}]}]}"#;

    const PW_FAIL_JSON: &str = r#"{"version":"1.40.0","stats":{"startTime":"2026-01-01T00:00:00.000Z","duration":2345,"expected":1,"unexpected":1,"flaky":0,"skipped":0},"suites":[{"title":"home","file":"tests/home.spec.ts","suites":[],"specs":[{"title":"has title","ok":true,"tests":[{"timeout":30000,"annotations":[],"expectedStatus":"passed","projectId":"chromium","results":[{"status":"expected","duration":500,"error":null}]}]},{"title":"should work","ok":false,"tests":[{"timeout":30000,"annotations":[],"expectedStatus":"passed","projectId":"chromium","results":[{"status":"unexpected","duration":800,"error":{"message":"Expected 'Hello' to equal 'World'","snippet":"  123 |   await expect(page).toHaveTitle('World');\n  > 124 |   expect(title).toBe('World');\n        |                 ^\n  125 | }"}}]}]}]}]}"#;

    const PW_REGEX_TEXT: &str = "Running 5 tests using 2 workers\n  ✘ tests/login.spec.ts:10:5 › login › should login\n  ✓ tests/home.spec.ts:5:5 › home › has title\n\n  3 passed (2.3s)\n  1 failed\n";

    #[test]
    fn test_playwright_tier1_pass() {
        let result = try_parse_json(PW_PASS_JSON);
        assert!(result.is_some(), "Expected JSON parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.summary.fail, 0);
        assert_eq!(r.summary.pass, 3);
    }

    #[test]
    fn test_playwright_tier1_fail() {
        let result = try_parse_json(PW_FAIL_JSON);
        assert!(result.is_some(), "Expected JSON parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.summary.fail, 1);
        assert_eq!(r.summary.pass, 1);
        // Verify error detail is preserved
        let failed = r.entries.iter().find(|e| e.outcome == TestOutcome::Fail);
        assert!(failed.is_some(), "Should have a failed entry");
        let f = failed.unwrap();
        assert!(
            f.detail.as_ref().is_some_and(|d| d.contains("Expected")),
            "Detail should contain error message, got: {:?}",
            f.detail
        );
    }

    /// The names that Playwright really writes: the verdict is on the test, and
    /// each try has `passed`, `failed`, `timedOut`, `skipped` or `interrupted`.
    #[test]
    fn test_playwright_real_states_and_errors_outside_a_test() {
        let test = |title: &str, status: &str, tries: &str| {
            format!(
                r#"{{"title":"{title}","tests":[{{"status":"{status}","results":[{tries}]}}]}}"#
            )
        };
        let failed = r#"{"status":"failed","error":{"message":"try broke"}}"#;
        let json = format!(
            r#"{{"suites":[{{"title":"a.spec.ts","specs":[{},{},{},{},{},{}]}}],
            "errors":[{{"message":"SyntaxError: b.spec.ts","location":{{"file":"b.spec.ts","line":3,"column":1}}}}],
            "stats":{{"expected":2,"unexpected":1,"flaky":1,"skipped":2,"duration":1}}}}"#,
            test("ok", "expected", r#"{"status":"passed"}"#),
            test("fails as marked", "expected", failed),
            test(
                "retried",
                "flaky",
                &format!(r#"{failed},{{"status":"passed"}}"#)
            ),
            test("broken", "unexpected", failed),
            test("cut off", "skipped", r#"{"status":"interrupted"}"#),
            test("skipped", "skipped", ""),
        );
        let result = try_parse_json(&json).unwrap();
        let summary = &result.summary;
        assert_eq!((summary.pass, summary.fail, summary.skip), (3, 3, 1));
        let failures: Vec<&str> = result
            .entries
            .iter()
            .filter(|e| e.outcome == TestOutcome::Fail)
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(failures, ["broken", "cut off", "b.spec.ts:3"]);
    }

    /// A soft assertion does not stop the test, and each try can fail for another
    /// reason.
    #[test]
    fn test_playwright_shows_each_error_of_a_test() {
        let report = |tries: &str| {
            format!(
                r#"{{"suites":[{{"title":"a.spec.ts","specs":[{{"title":"cart","tests":[
                {{"status":"unexpected","results":[{tries}]}}]}}]}}],"stats":{{"unexpected":1}}}}"#
            )
        };
        let tries = r#"{"status":"failed","error":{"message":"no title"},
            "errors":[{"message":"no title"},{"message":"no total"}]},
            {"status":"failed","error":{"message":"no total"}},
            {"status":"timedOut","error":{"message":"timeout"}}"#;
        let result = try_parse_json(&report(tries)).unwrap();
        assert_eq!(
            result.entries[0].detail.as_deref(),
            Some("no title\nno total\ntimeout")
        );
        assert!(result.replaces_reports && result.is_complete());

        // The report says more: what the test printed, or a failure without a
        // message.
        for tries in [
            r#"{"status":"failed","error":{"message":"m"},"stdout":[{"text":"got 500"}]}"#,
            r#"{"status":"failed","error":{"message":"m"},"stderr":[{"buffer":"Z290"}]}"#,
            r#"{"status":"passed"}"#,
        ] {
            let result = try_parse_json(&report(tries)).unwrap();
            assert!(!result.replaces_reports && !result.is_complete(), "{tries}");
        }
    }

    /// The summary has a place for the errors of failed tests only.
    #[test]
    fn test_playwright_errors_of_a_flaky_test_are_only_in_the_report() {
        let error = r#""error":{"message":"no title"}"#;
        let flaky = format!(
            r#"{{"title":"cart","tests":[{{"status":"flaky","results":[
            {{"status":"failed",{error}}},{{"status":"passed"}}]}}]}}"#
        );
        let failed = format!(
            r#"{{"title":"home","tests":[{{"status":"unexpected","results":[
            {{"status":"failed",{error}}}]}}]}}"#
        );
        for (specs, stats, complete) in [
            (failed.clone(), r#""unexpected":1"#, true),
            (
                format!("{flaky},{failed}"),
                r#""unexpected":1,"flaky":1"#,
                false,
            ),
        ] {
            let json = format!(
                r#"{{"suites":[{{"title":"a.spec.ts","specs":[{specs}]}}],"stats":{{{stats}}}}}"#
            );
            let result = try_parse_json(&json).unwrap();
            assert_eq!(result.summary.fail, 1);
            assert_eq!(result.is_complete(), complete, "{json}");
        }
    }

    /// A cut report has whole suites in it, and none of them is the report.
    #[test]
    fn test_playwright_cut_report_is_no_result() {
        let cut = &PW_FAIL_JSON[..PW_FAIL_JSON.len() - 1];
        assert!(try_parse_json(cut).is_none());
        assert!(try_parse_json("{} {\"port\":3000}").is_none());
    }

    #[test]
    fn test_playwright_tier2_regex() {
        let result = try_parse_regex(PW_REGEX_TEXT);
        assert!(result.is_some(), "Expected regex parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.summary.pass, 3);
        assert_eq!(r.summary.fail, 1);
    }

    #[test]
    fn test_playwright_tier3_passthrough() {
        let result = parse("completely unparseable output with no test info");
        assert!(
            result.is_passthrough(),
            "Expected Passthrough, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_playwright_parse_produces_full_on_json() {
        let result = parse(PW_FAIL_JSON);
        assert!(
            result.is_full(),
            "Expected Full, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_playwright_parse_produces_degraded_on_text() {
        let result = parse(PW_REGEX_TEXT);
        assert!(
            result.is_degraded(),
            "Expected Degraded, got {}",
            result.tier_name()
        );
    }

    /// A wide JSON payload yields one entry per test — no entry cap (#317):
    /// test names are diagnostics, and the input is already bounded upstream.
    #[test]
    fn test_collect_entries_emits_every_test() {
        // Build 200 suites each with one passing spec.
        let spec = r#"{"title":"t","ok":true,"tests":[{"timeout":30000,"annotations":[],"expectedStatus":"passed","projectId":"chromium","results":[{"status":"expected","duration":10,"error":null}]}]}"#;
        let suite_body = format!(r#"{{"title":"s","file":"f.ts","suites":[],"specs":[{spec}]}}"#);
        let suites_array = std::iter::repeat_n(suite_body.as_str(), 200)
            .collect::<Vec<_>>()
            .join(",");
        let json = format!(
            r#"{{"version":"1.40.0","stats":{{"startTime":"2026-01-01T00:00:00.000Z","duration":1000,"expected":200,"unexpected":0,"flaky":0,"skipped":0}},"suites":[{suites_array}]}}"#
        );

        let result = try_parse_json(&json);
        assert!(result.is_some(), "JSON parse should succeed");
        let r = result.unwrap();
        assert_eq!(
            r.entries.len(),
            200,
            "every test must yield an entry, got {}",
            r.entries.len()
        );
    }
}
