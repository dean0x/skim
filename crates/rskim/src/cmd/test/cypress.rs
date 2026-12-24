//! Cypress test parser with three-tier degradation (#118).
//!
//! Parses `cypress run` output into structured `TestResult`.
//!
//! Three tiers:
//! - **Tier 1 (JSON)**: `--reporter json` produces Mocha-format JSON
//! - **Tier 2 (regex)**: Falls back to regex on summary lines
//! - **Tier 3 (passthrough)**: Returns raw output unchanged

use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use crate::cmd::user_has_flag;
use crate::output::ParseResult;
use crate::output::canonical::{TestEntry, TestOutcome, TestResult, TestSummary};

use super::shared::{
    ArgPreparation, JsonReports, TestKind, TestRunnerConfig, json_reports, result_of_reports,
    run_test_runner, scrape_failures,
};

// ============================================================================
// Tier-2 regex patterns
// ============================================================================

static RE_CY_PASSING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Passing:\s+(\d+)").expect("valid regex"));
static RE_CY_FAILING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Failing:\s+(\d+)").expect("valid regex"));
static RE_CY_PENDING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Pending:\s+(\d+)").expect("valid regex"));

// ============================================================================
// Public entry point
// ============================================================================

/// Run `cypress run [args...]`.
///
/// Strips the `run` subcommand token (already verified by the dispatcher)
/// so that `should_read_stdin` sees the real user args. The subcommand is
/// re-prepended in `prepare_args` for the spawn path.
pub(crate) fn run(
    args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    let config = TestRunnerConfig {
        program: "cypress",
        kind: TestKind::Cypress,
        install_hint: "Install Cypress (npm install -D cypress)",
        node_fallback: true,
        env_overrides: &[],
        report_to_file: None,
    };

    let user_args = if args.first().map(String::as_str) == Some("run") {
        &args[1..]
    } else {
        args
    };

    run_test_runner(
        &config,
        user_args,
        show_stats,
        rec,
        ArgPreparation {
            // Passthrough: prepend "run" subcommand only — no reporter flag.
            passthrough: |a: &[String]| {
                let mut final_args = vec!["run".to_string()];
                final_args.extend_from_slice(a);
                final_args
            },
            // Normal: prepend "run" and inject the JSON reporter flag.
            normal: |a: &[String]| {
                let mut final_args = vec!["run".to_string()];
                final_args.extend_from_slice(a);
                if !user_has_flag(a, &["--reporter"]) {
                    final_args.push("--reporter".to_string());
                    final_args.push("json".to_string());
                }
                final_args
            },
        },
        parse,
    )
}

// ============================================================================
// Three-tier parser
// ============================================================================

fn parse(raw: &str) -> ParseResult<TestResult> {
    if let Some(result) = try_parse_json(raw) {
        return ParseResult::Full(result);
    }

    if let Some(result) = try_parse_regex(raw) {
        return ParseResult::Degraded(
            result,
            vec!["cypress: JSON parse failed, using regex".to_string()],
        );
    }

    ParseResult::Passthrough(raw.to_string())
}

// ============================================================================
// Tier 1: JSON parsing (Mocha format)
// ============================================================================

/// Mocha JSON reporter structure.
#[derive(serde::Deserialize)]
struct MochaReport {
    /// Every report has it, so its presence tells a report from other JSON.
    stats: Option<MochaStats>,
    #[serde(default)]
    tests: Vec<MochaTest>,
    /// The failed items. It has the failed hooks too, and `tests` does not.
    #[serde(default)]
    failures: Vec<MochaTest>,
}

#[derive(serde::Deserialize, Default)]
struct MochaStats {
    #[serde(default)]
    passes: usize,
    #[serde(default)]
    failures: usize,
    #[serde(default)]
    pending: usize,
    duration: Option<f64>,
}

#[derive(serde::Deserialize)]
struct MochaTest {
    #[serde(rename = "fullTitle")]
    full_title: Option<String>,
    err: Option<MochaError>,
}

#[derive(serde::Deserialize)]
struct MochaError {
    message: Option<String>,
    stack: Option<String>,
}

impl MochaTest {
    fn failed(&self) -> bool {
        self.err
            .as_ref()
            .is_some_and(|e| e.message.is_some() || e.stack.is_some())
    }

    fn entry(&self, outcome: TestOutcome) -> TestEntry {
        let detail = self.err.as_ref().and_then(|e| {
            let parts: Vec<&str> = [e.message.as_deref(), e.stack.as_deref()]
                .into_iter()
                .flatten()
                .collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        });
        TestEntry {
            name: self.full_title.clone().unwrap_or_default(),
            outcome,
            detail,
        }
    }
}

/// Add up the reports of the run: Cypress prints one for each spec file.
fn try_parse_json(raw: &str) -> Option<TestResult> {
    let cleaned = crate::output::strip_ansi_cow(raw);
    let JsonReports {
        reports,
        nothing_else,
    } = json_reports(&cleaned, |r: &MochaReport| r.stats.is_some());
    if reports.is_empty() {
        return None;
    }

    let mut entries: Vec<TestEntry> = Vec::new();
    let mut summary = TestSummary {
        pass: 0,
        fail: 0,
        skip: 0,
        duration_ms: None,
    };
    for report in &reports {
        let first = entries.len();
        entries.extend(report.tests.iter().map(|test| {
            test.entry(if test.failed() {
                TestOutcome::Fail
            } else {
                TestOutcome::Pass
            })
        }));
        for item in &report.failures {
            let known = entries[first..].iter().any(|e| {
                e.outcome == TestOutcome::Fail && Some(&e.name) == item.full_title.as_ref()
            });
            if !known {
                entries.push(item.entry(TestOutcome::Fail));
            }
        }
        let failed = entries[first..]
            .iter()
            .filter(|e| e.outcome == TestOutcome::Fail)
            .count();

        if let Some(stats) = &report.stats {
            summary.pass += stats.passes;
            summary.fail += stats.failures.max(failed);
            summary.skip += stats.pending;
            if let Some(ms) = stats.duration {
                summary.duration_ms = Some(summary.duration_ms.unwrap_or(0) + ms as u64);
            }
        }
    }

    let mut result = result_of_reports(summary, entries, nothing_else);
    // Chai cuts a long value in the message, and the report has it as a whole.
    result.replaces_reports &= !cleaned.contains("\"actual\":");
    Some(result)
}

// ============================================================================
// Tier 2: Regex fallback
// ============================================================================

fn try_parse_regex(raw: &str) -> Option<TestResult> {
    let cleaned = crate::output::strip_ansi_cow(raw);

    // One results block for each spec file.
    let sum = |re: &Regex| -> usize {
        re.captures_iter(&cleaned)
            .filter_map(|c| c[1].parse::<usize>().ok())
            .sum()
    };
    let pass = sum(&RE_CY_PASSING);
    let fail = sum(&RE_CY_FAILING);
    let skip = sum(&RE_CY_PENDING);

    if pass == 0 && fail == 0 && skip == 0 {
        return None;
    }

    let entries = if fail > 0 {
        scrape_failures(&cleaned, TestKind::Cypress)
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

    const CY_PASS_JSON: &str = r#"{"stats":{"suites":1,"tests":3,"passes":3,"pending":0,"failures":0,"start":"2026-01-01T00:00:00.000Z","end":"2026-01-01T00:00:05.000Z","duration":5000},"tests":[{"fullTitle":"Login › should display form","duration":1200,"err":{}},{"fullTitle":"Login › should login successfully","duration":1800,"err":{}},{"fullTitle":"Login › should show error on invalid credentials","duration":2000,"err":{}}]}"#;

    const CY_FAIL_JSON: &str = r#"{"stats":{"suites":1,"tests":2,"passes":1,"pending":0,"failures":1,"start":"2026-01-01T00:00:00.000Z","end":"2026-01-01T00:00:05.000Z","duration":5000},"tests":[{"fullTitle":"Login › should display form","duration":1200,"err":{}},{"fullTitle":"Login › should login successfully","duration":1800,"err":{"message":"AssertionError: expected 'dashboard' to equal 'home'","stack":"AssertionError: expected 'dashboard' to equal 'home'\n    at Context.<anonymous>"}}]}"#;

    const CY_TEXT: &str = "  Running:  cypress/e2e/login.cy.js                                          (1 of 1)\n\n  Login\n    1) should login successfully\n    ✓ should display form\n\n\n  1 passing (5s)\n  1 failing\n\nPassing: 1\nFailing: 1\n";

    #[test]
    fn test_cypress_tier1_pass() {
        let result = try_parse_json(CY_PASS_JSON);
        assert!(result.is_some(), "Expected JSON parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.summary.fail, 0);
        assert_eq!(r.summary.pass, 3);
    }

    #[test]
    fn test_cypress_tier1_fail() {
        let result = try_parse_json(CY_FAIL_JSON);
        assert!(result.is_some(), "Expected JSON parse to succeed");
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
                .map(|d| d.contains("AssertionError"))
                .unwrap_or(false)
        );
    }

    /// Two specs, and the second one fails in a hook.
    #[test]
    fn test_cypress_adds_each_spec_and_shows_a_failed_hook() {
        let hook = r#"{"stats":{"passes":0,"failures":1,"pending":2,"duration":10},"tests":[],
            "failures":[{"fullTitle":"Cart \"before each\" hook","err":{"message":"hook broke"}}]}"#;
        let result = try_parse_json(&format!("{CY_PASS_JSON}\nlog {{x}}\n{hook}\n")).unwrap();
        let summary = &result.summary;
        assert_eq!((summary.pass, summary.fail, summary.skip), (3, 1, 2));
        let last = result.entries.last().unwrap();
        assert_eq!(last.outcome, TestOutcome::Fail);
        assert_eq!(last.detail.as_deref(), Some("hook broke"));

        // `failures` repeats the failed tests: they count once.
        let repeated = CY_FAIL_JSON.replacen(
            r#""tests":["#,
            r#""failures":[{"fullTitle":"Login › should login successfully","err":{"message":"x"}}],"tests":["#,
            1,
        );
        assert_eq!(try_parse_json(&repeated).unwrap().summary.fail, 1);
    }

    /// Chai cuts a long value in the message, so the report says more.
    #[test]
    fn a_report_with_the_compared_values_stays() {
        assert!(try_parse_json(CY_FAIL_JSON).unwrap().replaces_reports);
        let compared = CY_FAIL_JSON.replacen(
            r#""err":{"message""#,
            r#""err":{"actual":"{\n  \"total\": 7\n}","message""#,
            1,
        );
        assert_ne!(compared, CY_FAIL_JSON);
        assert!(!try_parse_json(&compared).unwrap().replaces_reports);
    }

    #[test]
    fn test_cypress_text_adds_each_spec() {
        let text = "Passing:  3\nFailing:  0\n\nPassing:  1\nFailing:  2\n";
        let result = try_parse_regex(text).unwrap();
        assert_eq!((result.summary.pass, result.summary.fail), (4, 2));
    }

    #[test]
    fn test_cypress_tier3_passthrough() {
        let result = parse("completely unparseable output");
        assert!(
            result.is_passthrough(),
            "Expected Passthrough, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_cypress_parse_full_on_json() {
        let result = parse(CY_FAIL_JSON);
        assert!(
            result.is_full(),
            "Expected Full, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_cypress_regex_passthrough_text() {
        // The constant CY_TEXT has literal \s+ in the Passing line (not valid regex output)
        // Let's use a proper cypress text output
        let text = "Passing:  3\nFailing:  0\nPending:  1\n";
        let result = try_parse_regex(text);
        assert!(
            result.is_some(),
            "Expected regex parse to succeed on clean summary"
        );
        let r = result.unwrap();
        assert_eq!(r.summary.pass, 3);
    }

    /// Verify that `CY_TEXT` — the realistic cypress text-mode fixture — is
    /// recognized by the regex tier: "Passing: 1\nFailing: 1\n" must parse to
    /// pass=1, fail=1 via `try_parse_regex`.
    #[test]
    fn test_cypress_cy_text_fixture_parsed_by_regex() {
        let result = try_parse_regex(CY_TEXT);
        assert!(
            result.is_some(),
            "CY_TEXT must be recognized by the regex tier, got None"
        );
        let r = result.unwrap();
        assert_eq!(
            r.summary.pass, 1,
            "CY_TEXT: expected pass=1, got {}",
            r.summary.pass
        );
        assert_eq!(
            r.summary.fail, 1,
            "CY_TEXT: expected fail=1, got {}",
            r.summary.fail
        );
    }
}
