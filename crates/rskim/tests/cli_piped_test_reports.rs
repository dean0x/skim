//! Piped test output has no exit code, so its words decide.
//!
//! A line that the tool prints for a failure gives exit code 1. This is also true
//! if skim has no summary for the text, and if a report that passes comes later.
#![cfg(unix)]

use std::path::Path;
use std::process::Stdio;

use tempfile::TempDir;
mod common;

const CARGO: &[&str] = &["cargo", "test"];
const GO: &[&str] = &["go", "test"];
const PYTEST: &[&str] = &["pytest"];
const VITEST: &[&str] = &["vitest", "run"];
const JEST: &[&str] = &["jest"];
const PLAYWRIGHT: &[&str] = &["playwright", "test"];
const CYPRESS: &[&str] = &["cypress", "run"];
const DOTNET: &[&str] = &["dotnet", "test"];
const SWIFT: &[&str] = &["swift", "test"];

/// What skim gave for a piped text.
struct Shown {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn pipe(argv: &[&str], text: &str) -> Shown {
    pipe_in(&TempDir::new().unwrap(), argv, text)
}

/// [`pipe`] in the folder `dir`.
fn pipe_in(dir: &TempDir, argv: &[&str], text: &str) -> Shown {
    let input = dir.path().join("input");
    std::fs::write(&input, text).unwrap();
    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    cmd.args(argv)
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .current_dir(dir.path())
        .stdin(Stdio::from(std::fs::File::open(&input).unwrap()));
    let output = common::run_bounded_with_stdin(cmd, common::RUN_TIMEOUT);
    Shown {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

fn fixture(name: &str) -> String {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cmd/test");
    std::fs::read_to_string(base.join(name)).unwrap()
}

/// The texts with another exit code than `code`, or with a notice about a signal.
fn faults(code: i32, cases: &[(&[&str], &str)]) -> Vec<String> {
    let fault = |(argv, text): &(&[&str], &str)| {
        let shown = pipe(argv, text);
        let right = shown.code == Some(code) && !shown.stderr.contains("signal");
        let start: String = text.chars().take(60).collect();
        (!right).then(|| format!("{argv:?} {start:?}: exit code {:?}", shown.code))
    };
    cases.iter().filter_map(fault).collect()
}

#[test]
fn text_with_a_failure_gives_exit_code_1() {
    let nextest = fixture("cargo_nextest_fail.txt");
    let swift_parallel = fixture("swift_parallel_fail.txt");
    let swift_crash = fixture("swift_crash_fail.txt");
    let cases: &[(&[&str], &str)] = &[
        // No totals, or a run that did not end.
        (CARGO, "test a::b ... FAILED\n"),
        (
            CARGO,
            "error[E0425]: cannot find value `x`\nerror: could not compile `a` (lib test) due to 1 previous error\n",
        ),
        (CARGO, &nextest),
        // The counts say nothing about the binary that stopped.
        (
            CARGO,
            "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\
             error: test failed, to rerun pass `--test b`\n",
        ),
        (GO, "--- FAIL: TestA (0.00s)\n"),
        (
            GO,
            "--- PASS: TestA (0.00s)\nPASS\nok  \tex.com/a\t0.1s\nFAIL\tex.com/b [build failed]\nFAIL\n",
        ),
        (PYTEST, "2 errors in 0.10s\n"),
        (
            PYTEST,
            "FAIL Required test coverage of 90% not reached. Total coverage: 50.00%\n5 passed in 0.10s\n",
        ),
        // The forms that jest and vitest print.
        (
            JEST,
            "FAIL src/a.test.ts\n  ✕ adds (2 ms)\n\nTests:       1 failed, 5 passed, 6 total\n",
        ),
        (
            JEST,
            "Test Suites: 1 failed, 1 passed, 2 total\nTests:       3 passed, 3 total\n",
        ),
        (JEST, "FAIL src/a.test.ts\n"),
        (
            VITEST,
            " Test Files  1 failed (1)\n      Tests  1 failed | 2 passed (3)\n",
        ),
        (PLAYWRIGHT, "  1 failed\n    a.spec.ts:3:5 › adds ───\n"),
        (PLAYWRIGHT, "  1 interrupted\n  3 passed (2.0s)\n"),
        (CYPRESS, "  3 passing (1s)\n  1 failing\n"),
        (CYPRESS, "    ✖  1 of 2 failed (50%)   00:03\n"),
        (SWIFT, "Test Case '-[L.B testA]' failed (0.048 seconds).\n"),
        (
            SWIFT,
            "✘ Test bad() failed after 0.001 seconds with 1 issue.\n",
        ),
        (
            SWIFT,
            "/w/Tests/LTests/A.swift:3:5: error: cannot find 'x' in scope\n",
        ),
        (SWIFT, &swift_parallel),
        (SWIFT, &swift_crash),
        // The suite did not end, so the process stopped in it.
        (
            SWIFT,
            "Test Suite 'MathTests' started at 2026-01-15 10:00:00.000.\n\
             Test Case '-[L.MathTests testA]' started.\n",
        ),
        // One project has no counts, does not build or stops.
        (
            DOTNET,
            "Test run for /a/P1.dll (x)\nTest run for /b/P2.dll (x)\n\
             Failed!  - Failed:     1, Passed:     1, Skipped:     0, Total:     2, Duration: 2 ms\n",
        ),
        (
            DOTNET,
            "/a/T.cs(1,40): error CS0029: Cannot convert\n\
             Passed!  - Failed:     0, Passed:     1, Skipped:     0, Total:     1, Duration: 2 ms\n",
        ),
        (
            DOTNET,
            "The active test run was aborted. Reason: Test host process crashed\n\
             Failed!  - Failed:     1, Passed:     1, Skipped:     0, Total:     2, Duration: 2 ms\n",
        ),
        (
            DOTNET,
            "  Failed P.T.Adds [2 ms]\n  Error Message:\n   Assert.Equal() Failure\n",
        ),
    ];
    let faults = faults(1, cases);
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// Test names and zero counts have the words of a failure too.
#[test]
fn text_of_a_good_run_gives_exit_code_0() {
    let swift_parallel = fixture("swift_parallel_pass.txt");
    let good = [
        (CARGO, fixture("cargo_pass.json")),
        (CARGO, fixture("cargo_nextest_pass.txt")),
        (GO, fixture("go_test_pass.json")),
        (PYTEST, fixture("pytest_pass.txt")),
        (VITEST, fixture("vitest_pass.json")),
        (JEST, fixture("vitest_pass.json")),
        (PLAYWRIGHT, fixture("playwright_pass.json")),
        (CYPRESS, fixture("cypress_pass.json")),
        (DOTNET, fixture("dotnet_pass.txt")),
        (SWIFT, fixture("swift_pass.txt")),
    ];
    let mut cases: Vec<(&[&str], &str)> = good.iter().map(|(a, t)| (*a, t.as_str())).collect();
    cases.extend([
        (CARGO, "test a_failed_run ... ok\n"),
        (
            CARGO,
            "test shows_1_failed ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n",
        ),
        (
            GO,
            "=== RUN   TestFAIL\n--- PASS: TestFAIL (0.00s)\nPASS\nok  \tex.com/a\t0.1s\n",
        ),
        (
            PYTEST,
            "test_a.py::test_1_failed PASSED\n\n====== 1 passed in 0.10s ======\n",
        ),
        (
            JEST,
            "PASS src/a.test.ts\n  ✓ shows 1 failed test (2 ms)\n\nTests:       1 skipped, 4 passed, 5 total\n",
        ),
        (
            VITEST,
            " ✓ src/failed.test.ts (3 tests) 2ms\n\n Test Files  1 passed (1)\n      Tests  3 passed (3)\n",
        ),
        // The first try failed, and the second try passed.
        (
            PLAYWRIGHT,
            "  ✘  1 a.spec.ts:3:5 › shows 2 failed (1s)\n  ✓  2 a.spec.ts:3:5 › shows 2 failed (retry #1) (1s)\n\n  1 flaky\n  3 passed (2.0s)\n",
        ),
        (
            CYPRESS,
            "  ✓ shows 1 failing test (20ms)\n\n  3 passing (1s)\n",
        ),
        (
            SWIFT,
            "Test Case '-[L.B testFailed]' passed (0.001 seconds).\n",
        ),
        (SWIFT, swift_parallel.as_str()),
        // One project has no matching test, so there are no counts for it.
        (
            DOTNET,
            "Test run for /a/P1.dll (x)\nTest run for /b/P2.dll (x)\n  Passed P.Failed_Login [1 ms]\n\
             Passed!  - Failed:     0, Passed:     1, Skipped:     0, Total:     1, Duration: 2 ms\n",
        ),
    ]);
    let faults = faults(0, &cases);
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// The runner of an npm script says in its report that it failed. The text of a
/// linter has no such rule.
#[test]
fn a_piped_npm_script_that_runs_tests_fails_with_its_report() {
    let json = fixture("vitest_fail.json");
    let text = fixture("vitest_regex_fail.txt");
    let good = fixture("vitest_pass.json");
    let eslint = r#"[{"filePath":"/a.js","messages":[{"ruleId":"semi","severity":2,"message":"m","line":1}],"errorCount":1,"warningCount":0}]"#;
    let jest = "  ✕ divides (2 ms)\nTests:       1 failed, 1 total\n";
    let both = format!("/a.js\n  1:7  warning  Missing semicolon  semi\n\n{jest}");
    let cases = [
        ("vitest run", json.as_str(), 1, "divides"),
        ("vitest run", text.as_str(), 1, "divides by zero"),
        ("jest", jest, 1, "divides"),
        ("eslint . && jest", both.as_str(), 1, "divides"),
        ("vitest run", good.as_str(), 0, "pass: 3"),
        ("eslint .", eslint, 0, "semi"),
        ("node test.js", text.as_str(), 0, "divides by zero"),
    ];
    let dir = TempDir::new().unwrap();
    for (script, text, code, part) in cases {
        let package = serde_json::json!({ "scripts": { "test": script } });
        std::fs::write(dir.path().join("package.json"), package.to_string()).unwrap();
        let shown = pipe_in(&dir, &["npm", "test"], text);
        let start: String = shown.stdout.chars().take(300).collect();
        assert_eq!(shown.code, Some(code), "{script}: {start}");
        assert!(shown.stdout.contains(part), "{script}: {start}");
    }
}

/// A count of warnings does not hide the counts of the tests.
#[test]
fn piped_pytest_text_with_warnings_keeps_them() {
    let good = "======================= test session starts =======================\nplatform linux -- Python 3.13.1, pytest-9.0.2, pluggy-1.6.0\nrootdir: /project\ncollected 5 items\n\ntests/test_a.py .....                                [100%]\n\
                ======================== 5 passed, 2 warnings in 0.10s ========================\n";
    let shown = pipe(PYTEST, good);
    assert_eq!(shown.code, Some(0));
    assert_eq!(shown.stderr, common::PASSED_VIEW_NOTICE);
    // The line with the count of the warnings stays below the summary.
    assert!(
        shown.stdout.starts_with("pass: 5 fail: 0"),
        "{}",
        shown.stdout
    );
    assert!(
        shown.stdout.contains("5 passed, 2 warnings in 0.10s"),
        "{}",
        shown.stdout
    );

    let failing = fixture("pytest_fail.txt").replace("1 failed in", "1 failed, 2 warnings in");
    let shown = pipe(PYTEST, &failing);
    assert_eq!(shown.code, Some(1));
    assert!(
        shown.stdout.starts_with("pass: 2 fail: 1"),
        "{}",
        shown.stdout
    );
    assert_eq!(
        shown.stdout.matches("FAIL: ").count(),
        1,
        "{}",
        shown.stdout
    );
}

/// A run that passes does not hide a run that fails, in both orders.
#[test]
fn the_counts_of_all_reports_are_added() {
    let vitest_pass = fixture("vitest_pass.json");
    let vitest_fail = fixture("vitest_fail.json");
    let playwright_pass = fixture("playwright_pass.json");
    let playwright_fail = fixture("playwright_fail.json");
    let cypress_pass = fixture("cypress_pass.json");
    let cypress_fail = fixture("cypress_fail.json");
    let pytest_fail = "=== short test summary info ===\nFAILED t.py::test_b - assert 1 == 2\n\
                       ========= 1 failed, 3 passed in 0.12s =========\n";
    let pytest_pass = "...... [100%]\n========= 5 passed in 0.10s =========\n";
    // (command, report that passes, report that fails, summary, failed test)
    let cases: &[(&[&str], &str, &str, &str, &str)] = &[
        (
            JEST,
            &vitest_pass,
            &vitest_fail,
            "pass: 4 fail: 1 skip: 1",
            "math > divides",
        ),
        (
            VITEST,
            &vitest_pass,
            &vitest_fail,
            "pass: 4 fail: 1 skip: 1",
            "math > divides",
        ),
        (
            JEST,
            "Tests: 5 passed, 5 total\n",
            "  ✕ divides\nTests: 2 passed, 1 failed, 3 total\n",
            "pass: 7 fail: 1 skip: 0",
            "divides",
        ),
        (
            PLAYWRIGHT,
            &playwright_pass,
            &playwright_fail,
            "pass: 4 fail: 1 skip: 0",
            "should work",
        ),
        (
            PLAYWRIGHT,
            "Running 3 tests using 1 worker\n\n  3 passed (2.0s)\n",
            "Running 2 tests using 1 worker\n  ✘ a.spec.ts:3:5 › divides\n\n  1 failed\n  1 passed (2.0s)\n",
            "pass: 4 fail: 1 skip: 0",
            "divides",
        ),
        (
            CYPRESS,
            &cypress_pass,
            &cypress_fail,
            "fail: 1",
            "should login successfully",
        ),
        (
            PYTEST,
            pytest_pass,
            pytest_fail,
            "pass: 8 fail: 1 skip: 0",
            "t.py::test_b",
        ),
    ];
    for (argv, passes, fails, summary, test) in cases {
        for text in [format!("{passes}\n{fails}"), format!("{fails}\n{passes}")] {
            let shown = pipe(argv, &text);
            let start: String = shown.stdout.chars().take(400).collect();
            assert_eq!(shown.code, Some(1), "{argv:?}: {start}");
            assert!(shown.stdout.contains(summary), "{argv:?}: {start}");
            assert!(shown.stdout.contains(test), "{argv:?}: {start}");
        }
    }
}

/// One of the summaries has a form that skim does not count.
#[test]
fn a_summary_that_skim_does_not_count_is_not_lost() {
    let cases: &[(&[&str], &str, &str)] = &[
        (
            JEST,
            "Tests: 5 passed, 5 total\n",
            "Tests:       1 failed, 5 passed, 6 total\n",
        ),
        (
            PYTEST,
            "5 passed in 0.10s\n",
            "1 failed, 3 passed, 2 warnings in 0.12s\n",
        ),
    ];
    for (argv, passes, fails) in cases {
        for text in [format!("{passes}{fails}"), format!("{fails}{passes}")] {
            let shown = pipe(argv, &text);
            assert_eq!(shown.code, Some(1), "{argv:?}: {}", shown.stdout);
            assert_eq!(shown.stdout.trim_end(), text.trim_end(), "{argv:?}");
        }
    }
}
