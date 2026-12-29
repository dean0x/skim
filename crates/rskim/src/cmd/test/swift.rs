//! Swift Package Manager parser for XCTest and Swift Testing (#118).
//!
//! Parses `swift test` output into structured `TestResult`.
//!
//! Two tiers:
//! - **Tier 1 (Full)**: one line for each test, checked against the totals of
//!   the run (there is no JSON reporter in SPM context)
//! - **Tier 3 (Passthrough)**: raw output unchanged, also when the test lines
//!   and the totals do not agree

use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use crate::output::ParseResult;
use crate::output::canonical::{ReportsFailure, TestEntry, TestOutcome, TestResult, TestSummary};

use super::shared::{ArgPreparation, TestKind, TestRunnerConfig, run_test_runner};

// ============================================================================
// Regex patterns
// ============================================================================

/// XCTest: `Test Case '-[ClassName methodName]' passed (0.001 seconds).` On
/// Linux the name is `ClassName.methodName`.
static RE_XCTEST_CASE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^Test Case '(.+)' (passed|failed|skipped)\b").expect("valid regex")
});

/// XCTest total: `Executed 4 tests, with 1 test skipped and 3 failures (...)`.
/// The failures are failed assertions, not failed tests.
static RE_XCTEST_TOTAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*Executed (\d+) tests?, with ").expect("valid regex"));

/// The XCTest suite that holds all other suites of a run.
static RE_XCTEST_ROOT_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^Test Suite '(?:All|Selected) tests' (?:passed|failed) ").expect("valid regex")
});

/// Swift Testing: `✘ Test bad() failed after 0.001 seconds with 1 issue.`,
/// `➜ Test off() skipped: "later"`. The name can be quoted (`Test "a b"`).
static RE_TESTING_CASE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?m)^\S+ +Test (".*?"|\S+\(.*?\))(?: with \d+ test cases?)? (?:(passed|failed) after |(skipped)\b)"#,
    )
    .expect("valid regex")
});

/// Swift Testing total: `✘ Test run with 4 tests in 1 suite failed after ...`.
static RE_TESTING_TOTAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^\S+ +Test run with (\d+) tests?(?: in \d+ suites?)? (passed|failed) ")
        .expect("valid regex")
});

/// The start and the end of an XCTest suite, or of the Swift Testing run.
static RE_SUITE_START: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^(?:Test Suite '.+'|\S+ +Test run) started\b").expect("valid regex")
});
static RE_SUITE_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^(?:Test Suite '.+'|\S+ +Test run with .*) (?:passed|failed)\b")
        .expect("valid regex")
});

/// A line of `swift test --parallel`: `[1/3] Testing LibTests.ATests/testA1`.
/// With that flag XCTest gives no lines and no totals for tests that pass.
static RE_PARALLEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\[\d+/\d+\] Testing ").expect("valid regex"));

/// Why a test failed, with the name of the test:
/// `/path/A.swift:5: error: -[LibTests.BTests testB2] : XCTAssertEqual failed: ...`,
/// `✘ Test bad() recorded an issue at C.swift:3:20: Expectation failed: 1 == 2`.
static RE_REASON: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^(?:\S.*?:\d+: error: (?P<xctest>.+?) : |\S+ +Test (?P<testing>".*?"|\S+\(.*?\)) recorded an issue\b)"#,
    )
    .expect("valid regex")
});

/// The other lines of a run: the build steps, the versions, and the start, the end
/// and the counts of a test, a suite and the run. A test can print a line with the
/// same first character and another text.
static RE_NO_CAUSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:\[\d+/\d+\] (?:Compiling|Emitting module|Linking|Write|Copying|Applying|Planning) |",
        r"Building for |Build complete!|",
        r"Test (?:Suite|Case) '.+' (?:started|passed|failed|skipped)\b|",
        r"\s*Executed \d+ tests?, with |\S.*?:\d+: .+ : Test skipped\b|",
        r"↳ (?:Testing Library Version|Target Platform): |◇ (?:Test|Suite) .* started\.$|",
        r"✔ (?:Test|Suite) .* passed after [\d.]+ seconds\b|",
        r"✘ (?:Test|Suite) .* failed after [\d.]+ seconds\b|",
        r"➜ (?:Test|Suite) .* skipped\b)",
    ))
    .expect("valid regex")
});

// ============================================================================
// Public entry point
// ============================================================================

/// Run `swift test [args...]`.
pub(crate) fn run(
    args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    let config = TestRunnerConfig {
        program: "swift",
        kind: TestKind::Swift,
        install_hint: "Install Swift from https://swift.org/download/",
        node_fallback: false,
        env_overrides: &[],
    };

    run_test_runner(
        &config,
        args,
        show_stats,
        rec,
        ArgPreparation {
            // Passthrough: prepend "test" subcommand only — no flags.
            passthrough: |a: &[String]| {
                let mut final_args = vec!["test".to_string()];
                final_args.extend_from_slice(a);
                final_args
            },
            // Normal: intentionally identical to passthrough because Swift Package
            // Manager has no JSON reporter flag to inject. Both produce the same
            // args on purpose — this is not an oversight.
            normal: |a: &[String]| {
                let mut final_args = vec!["test".to_string()];
                final_args.extend_from_slice(a);
                final_args
            },
        },
        parse,
    )
}

// ============================================================================
// Parser
// ============================================================================

fn parse(raw: &str) -> ParseResult<TestResult> {
    match try_parse(raw) {
        Some(result) => ParseResult::Full(result),
        None => ParseResult::Passthrough(raw.to_string()),
    }
}

/// Count the test lines of both frameworks.
///
/// Returns `None` when the lines are not the whole result: no totals, fewer or
/// more lines than the totals say (test output in the middle of a line), a suite
/// that started and did not end (a crash), or a failed run without a failed test.
fn try_parse(raw: &str) -> Option<TestResult> {
    let cleaned = crate::output::strip_ansi_cow(raw);

    if RE_PARALLEL.is_match(&cleaned) || stopped_in_a_suite(&cleaned) {
        return None;
    }

    let xctest = test_entries(&RE_XCTEST_CASE, &cleaned);
    let testing = test_entries(&RE_TESTING_CASE, &cleaned);
    let testing_totals: Vec<_> = RE_TESTING_TOTAL.captures_iter(&cleaned).collect();
    let testing_total = add_numbers(testing_totals.iter().map(|c| &c[1]))?;
    if xctest_total(&cleaned)? != xctest.len() || testing_total != testing.len() {
        return None;
    }
    let count_in =
        |entries: &[TestEntry], outcome| entries.iter().filter(|e| e.outcome == outcome).count();
    if testing_totals.iter().any(|c| &c[2] == "failed")
        && count_in(&testing, TestOutcome::Fail) == 0
    {
        return None;
    }

    let mut entries: Vec<TestEntry> = xctest.into_iter().chain(testing).collect();
    if entries.is_empty() {
        return None;
    }
    let mut issue_of = None;
    let complete = cleaned.lines().all(|line| {
        line.trim().is_empty()
            || add_reason(line, &mut entries, &mut issue_of)
            || RE_NO_CAUSE.is_match(line)
    });
    let summary = TestSummary {
        pass: count_in(&entries, TestOutcome::Pass),
        fail: count_in(&entries, TestOutcome::Fail),
        skip: count_in(&entries, TestOutcome::Skip),
        duration_ms: None,
    };
    // The summary of a run that passed has no place for the reason of a skip.
    let hides_a_reason = summary.fail == 0 && summary.skip > 0;
    Some(TestResult::new(summary, entries).complete_if(complete && !hides_a_reason))
}

/// Whether a suite started and did not end: the test process stopped.
pub(super) fn stopped_in_a_suite(text: &str) -> bool {
    RE_SUITE_START.find_iter(text).count() > RE_SUITE_END.find_iter(text).count()
}

/// Add a line that tells why a test failed to the entry of that test.
///
/// Swift Testing prints the comments of an issue below it, each after a `↳`.
/// `issue_of` is the entry of the issue above `line`, if there is one.
fn add_reason(line: &str, entries: &mut [TestEntry], issue_of: &mut Option<usize>) -> bool {
    if !line.starts_with("↳ ") {
        *issue_of = RE_REASON.captures(line).and_then(|caps| {
            let name = caps.name("xctest").or(caps.name("testing"))?.as_str();
            entries
                .iter()
                .position(|entry| entry.outcome == TestOutcome::Fail && entry.name == name)
        });
    }
    let Some(entry) = issue_of.and_then(|at| entries.get_mut(at)) else {
        return false;
    };
    match &mut entry.detail {
        Some(detail) => {
            detail.push_str("\n  ");
            detail.push_str(line);
        }
        None => entry.detail = Some(line.to_string()),
    }
    true
}

/// One entry for each match: group 1 is the name, the last group is the result.
fn test_entries(line: &Regex, text: &str) -> Vec<TestEntry> {
    line.captures_iter(text)
        .filter_map(|caps| {
            let outcome = match caps.iter().skip(2).flatten().next()?.as_str() {
                "passed" => TestOutcome::Pass,
                "failed" => TestOutcome::Fail,
                _ => TestOutcome::Skip,
            };
            Some(TestEntry {
                name: caps[1].to_string(),
                outcome,
                detail: None,
            })
        })
        .collect()
}

/// The number of XCTest tests of the run, 0 when XCTest did not run.
///
/// Each suite prints its own total. The total of the run comes after the end of
/// the suite `All tests` (or `Selected tests` with a filter). Text without such
/// a suite is only a part of the output: its last total counts.
fn xctest_total(text: &str) -> Option<usize> {
    let mut roots = RE_XCTEST_ROOT_END.find_iter(text).peekable();
    if roots.peek().is_none() {
        let last = RE_XCTEST_TOTAL.captures_iter(text).last();
        return last.map_or(Some(0), |caps| caps[1].parse().ok());
    }
    roots
        .map(|root| {
            let caps = RE_XCTEST_TOTAL.captures(&text[root.end()..])?;
            caps[1].parse::<usize>().ok()
        })
        .sum()
}

fn add_numbers<'a>(numbers: impl Iterator<Item = &'a str>) -> Option<usize> {
    numbers.map(|n| n.parse::<usize>().ok()).sum()
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const SWIFT_PASS: &str = "Test Case '-[MyAppTests.UserTests testCreateUser]' passed (0.003 seconds).\nTest Case '-[MyAppTests.UserTests testDeleteUser]' passed (0.002 seconds).\nExecuted 2 tests, with 0 failures (0 unexpected) in 0.005 (0.010) seconds\n";

    const SWIFT_FAIL: &str = "Test Case '-[MyAppTests.UserTests testCreateUser]' passed (0.003 seconds).\nTest Case '-[MyAppTests.UserTests testDeleteUser]' failed (0.008 seconds).\n/src/UserTests.swift:42: error: testDeleteUser : XCTAssertEqual failed: (\"0\") is not equal to (\"1\")\nExecuted 2 tests, with 1 failure (1 unexpected) in 0.011 (0.020) seconds\n";

    const SWIFT_SPM: &str = "Test Case 'MyApp.testBasicOperation' passed.\nTest Case 'MyApp.testEdgeCase' failed.\nExecuted 2 tests, with 1 failure (1 unexpected) in 0.003 (0.003) seconds\n";

    #[test]
    fn test_swift_tier1_pass() {
        let result = try_parse(SWIFT_PASS);
        assert!(result.is_some(), "Expected XCTest parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.summary.fail, 0);
        assert_eq!(r.summary.pass, 2);
    }

    #[test]
    fn test_swift_tier1_fail() {
        let result = try_parse(SWIFT_FAIL);
        assert!(result.is_some(), "Expected XCTest parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.summary.fail, 1);
        assert_eq!(r.summary.pass, 1);
        let failed = r.entries.iter().find(|e| e.outcome == TestOutcome::Fail);
        assert!(failed.is_some());
        assert!(failed.unwrap().name.contains("testDeleteUser"));
    }

    #[test]
    fn test_swift_spm_format() {
        let result = try_parse(SWIFT_SPM);
        assert!(result.is_some(), "Expected SPM parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.summary.fail, 1);
        assert_eq!(r.summary.pass, 1);
    }

    #[test]
    fn test_swift_tier3_passthrough() {
        let result = parse("completely unparseable output");
        assert!(
            result.is_passthrough(),
            "Expected Passthrough, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_swift_parse_full_on_xctest() {
        let result = parse(SWIFT_PASS);
        assert!(
            result.is_full(),
            "Expected Full, got {}",
            result.tier_name()
        );
    }

    const BOTH: &str =
        include_str!("../../../tests/fixtures/cmd/test/swift_both_frameworks_fail.txt");

    fn names(result: &TestResult, outcome: TestOutcome) -> Vec<&str> {
        let entries = result.entries.iter();
        entries
            .filter(|e| e.outcome == outcome)
            .map(|e| e.name.as_str())
            .collect()
    }

    #[test]
    fn all_classes_and_both_frameworks_count() {
        // Recorded from swift 6.2.3.
        let r = try_parse(BOTH).unwrap();
        assert_eq!((r.summary.pass, r.summary.fail, r.summary.skip), (2, 4, 2));
        assert_eq!(
            names(&r, TestOutcome::Fail),
            [
                "-[LibTests.BTests testB1]",
                "-[LibTests.BTests testB2]",
                "bad()",
                "\"Named one\""
            ]
        );
    }

    #[test]
    fn a_swift_testing_run_without_xctest_tests_counts() {
        let r = try_parse(
            "Test Suite 'All tests' passed at 2026-01-01 00:00:00.000.\n\t Executed 0 tests, with 0 failures (0 unexpected) in 0.000 (0.001) seconds\n\
             ✔ Test sum(a:b:) with 3 test cases passed after 0.001 seconds.\n✘ Test bad() failed after 0.001 seconds with 1 issue.\n\
             ✘ Test run with 2 tests failed after 0.001 seconds with 1 issue.\n",
        )
        .unwrap();
        assert_eq!((r.summary.pass, r.summary.fail), (1, 1));
    }

    #[test]
    fn a_run_with_missing_xctest_lines_gives_the_own_text() {
        // Recorded from swift 6.2.3.
        for raw in [
            include_str!("../../../tests/fixtures/cmd/test/swift_parallel_pass.txt"),
            include_str!("../../../tests/fixtures/cmd/test/swift_parallel_fail.txt"),
            include_str!("../../../tests/fixtures/cmd/test/swift_crash_fail.txt"),
        ] {
            assert!(parse(raw).is_passthrough(), "{raw}");
        }
    }

    /// Recorded from swift 6.2.3.
    #[test]
    fn the_comments_of_an_issue_show_with_it() {
        let end = "✘ Test bad() failed after 0.001 seconds with 1 issue.\n\
                   ✘ Test run with 1 test failed after 0.001 seconds with 1 issue.\n";
        let issue = "✘ Test bad() recorded an issue at T.swift:4:37: Issue recorded\n";
        let comments = "↳ no server\n↳ ticket 12\n";
        let result = try_parse(&format!("{issue}{comments}{end}")).unwrap();
        assert!(result.is_complete());
        assert_eq!(
            result.entries[0].detail.as_deref(),
            Some(
                "✘ Test bad() recorded an issue at T.swift:4:37: Issue recorded\n  \
                 ↳ no server\n  ↳ ticket 12"
            )
        );
        for report in [
            // The second line of a comment.
            format!("{issue}↳ no server:\n  port 5432 is in use\n{end}"),
            // A comment without its issue.
            format!("{issue}◇ Test ok() started.\n{comments}{end}"),
            format!("✘ Test old() recorded a known issue at T.swift:5:64: x\n{comments}{end}"),
            // Lines that a test prints.
            format!("{issue}➜ no server\n{end}"),
            format!("{issue}◇ no server\n{end}"),
            format!("{issue}✔ 1 of 2 servers\n{end}"),
            format!("{issue}[1/3] no server\n{end}"),
        ] {
            let result = try_parse(&report).unwrap();
            assert!(!result.is_complete(), "{report}");
        }
    }

    #[test]
    fn lines_that_do_not_agree_with_the_totals_give_the_own_text() {
        let no_line = BOTH.replace("Test Case '-[LibTests.BTests testB2]' failed", "x");
        let no_testing_line = BOTH.replace("✘ Test bad() failed after", "x");
        let stopped = BOTH
            .split("Test Suite 'LibPackageTests.xctest' failed")
            .next();
        let failed_run = "✔ Test a() passed after 0.001 seconds.\n✘ Test run with 1 test failed after 0.001 seconds with 1 issue.\n";
        for raw in [&no_line, &no_testing_line, stopped.unwrap(), failed_run] {
            assert!(parse(raw).is_passthrough(), "{raw}");
        }
    }
}
