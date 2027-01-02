//! A short view of a passed build, test, lint or package run.
//!
//! Each tool has a run that passed and holds only lines of known forms: it stays
//! short. A line that the parser does not know, or that tells a thing that the
//! reader can act on, stays in the output.
#![cfg(unix)]

use std::process::Output;

use tempfile::TempDir;
mod common;

/// The line that names the cause. It has no word such as `error`, so a parser
/// can not find it with a list of words.
const CAUSE: &str = "cause-of-the-state-4711";

/// Run `skim <argv>` with a fake `tool` that prints `stdout` and `stderr` and ends
/// with code 0.
fn skim_with_stub(tool: &str, stdout: &str, stderr: &str, argv: &[&str]) -> Output {
    let dir = TempDir::new().expect("tempdir");
    common::make_stub(dir.path(), tool, stdout, stderr, 0);
    common::skim_sandboxed_std(dir.path(), &common::skim_bin())
        .args(argv)
        .env("PATH", common::stub_path(dir.path()))
        .stdin(std::process::Stdio::null())
        .output()
        .expect("skim must start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Both streams of a run.
fn both(run: &Output) -> String {
    format!("{}{}", text(&run.stdout), text(&run.stderr))
}

/// The run gave the two streams of the tool, byte for byte.
#[track_caller]
fn assert_raw(run: &Output, stdout: &str, stderr: &str) {
    assert_eq!(run.status.code(), Some(0));
    assert_eq!(text(&run.stdout), stdout);
    assert_eq!(text(&run.stderr), stderr);
}

/// The run gave the view and one notice.
#[track_caller]
fn assert_view(run: &Output, view: &str) {
    assert_eq!(run.status.code(), Some(0));
    assert_eq!(text(&run.stdout), view);
    assert_eq!(text(&run.stderr), common::PASSED_VIEW_NOTICE);
}

#[track_caller]
fn assert_view_without_notice(run: &Output, view: &str) {
    assert_raw(run, view, "");
}

/// The run gave a view that starts with `summary`, holds `line` and is shorter
/// than `raw`.
#[track_caller]
fn assert_kept(run: &Output, raw: &str, summary: &str, line: &str) {
    assert_eq!(run.status.code(), Some(0));
    let view = text(&run.stdout);
    assert!(view.starts_with(summary), "{view}");
    assert!(view.contains(line), "{view}");
    assert!(view.len() < raw.len(), "{view}");
}

// ============================================================================
// cargo build, check, clippy
// ============================================================================

const ARTIFACT: &str = r#"{"reason":"compiler-artifact","package_id":"path+file:///w/demo#0.1.0","manifest_path":"/w/demo/Cargo.toml","target":{"kind":["lib"],"name":"demo"},"profile":{"opt_level":"0"},"features":[],"filenames":["/w/demo/target/debug/libdemo.rlib"],"executable":null,"fresh":false}"#;
const BUILT: &str = r#"{"reason":"build-finished","success":true}"#;
const CARGO_STEPS: &str = "   Compiling demo v0.1.0 (/w/demo)\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.31s\n";

fn warning_message() -> String {
    serde_json::json!({
        "reason": "compiler-message",
        "package_id": "path+file:///w/demo#0.1.0",
        "message": {
            "level": "warning",
            "message": "unused variable: `x`",
            "code": {"code": "unused_variables"},
            "spans": [{"file_name": "src/lib.rs", "line_start": 2, "is_primary": true}],
            "children": [{"level": "help", "message": CAUSE}],
            "rendered": format!("warning: unused variable: `x`\n --> src/lib.rs:2:9\n  |\n  = help: {CAUSE}\n\n"),
        }
    })
    .to_string()
}

#[test]
fn a_clean_cargo_build_is_one_line() {
    let stdout = format!("{ARTIFACT}\n{BUILT}\n");
    for subcommand in ["build", "check", "clippy"] {
        let run = skim_with_stub("cargo", &stdout, CARGO_STEPS, &["cargo", subcommand]);

        assert_view(&run, "OK warnings: 0 errors: 0\n");
    }
}

#[test]
fn a_warning_of_a_passed_build_stays_in_full() {
    let stdout = format!("{}\n{ARTIFACT}\n{BUILT}\n", warning_message());

    let run = skim_with_stub("cargo", &stdout, CARGO_STEPS, &["cargo", "build"]);

    assert_eq!(run.status.code(), Some(0));
    assert_eq!(text(&run.stdout), "");
    let stderr = text(&run.stderr);
    assert!(stderr.contains(CAUSE), "the help line stays: {stderr}");
    assert!(
        stderr.ends_with(CARGO_STEPS),
        "cargo's lines stay: {stderr}"
    );
}

#[test]
fn an_unknown_stderr_line_of_a_passed_build_stays() {
    let stdout = format!("{ARTIFACT}\n{BUILT}\n");
    let stderr = format!("{CARGO_STEPS}note: {CAUSE}\n");

    let run = skim_with_stub("cargo", &stdout, &stderr, &["cargo", "build"]);

    assert_view(&run, &format!("OK warnings: 0 errors: 0\n note: {CAUSE}\n"));
}

#[test]
fn a_passed_build_with_many_unknown_lines_keeps_the_text() {
    let stdout = format!("{ARTIFACT}\n{BUILT}\n");
    let stderr = format!("{CARGO_STEPS}{}", format!("note: {CAUSE}\n").repeat(11));

    let run = skim_with_stub("cargo", &stdout, &stderr, &["cargo", "build"]);

    assert_eq!(run.status.code(), Some(0));
    assert!(text(&run.stderr).ends_with(&stderr), "{}", both(&run));
}

// ============================================================================
// cargo test
// ============================================================================

const TEST_STEPS: &str = "   Compiling demo v0.1.0 (/w/demo)\n    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.31s\n     Running unittests src/lib.rs (target/debug/deps/demo-19aaadd165a11c12)\n     Running tests/cli.rs (target/debug/deps/cli-0b0c)\n   Doc-tests demo\n";

/// The stdout of `cargo test` with `extra` in its first test binary.
fn cargo_test_stdout(extra: &str, passed: usize, ignored: usize) -> String {
    let tests: String = (1..=passed)
        .map(|n| format!("test tests::case_{n} ... ok\n"))
        .collect();
    format!(
        "\nrunning {} tests\n{tests}{extra}\ntest result: ok. {passed} passed; 0 failed; \
         {ignored} ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n\n\
         running 1 test\ntest src/lib.rs - add (line 1) ... ok\n\n\
         test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; \
         finished in 0.53s\n\nall doctests ran in 0.68s; merged doctests compilation took 0.31s\n",
        passed + ignored
    )
}

#[test]
fn a_passed_cargo_test_is_one_line() {
    let stdout = cargo_test_stdout("", 8, 0);

    let run = skim_with_stub("cargo", &stdout, TEST_STEPS, &["cargo", "test"]);

    assert_view(&run, "pass: 9 fail: 0 skip: 0\n");
}

#[test]
fn an_ignored_test_and_its_reason_stay_in_the_view() {
    let extra = format!("test tests::net ... ignored, {CAUSE}\ntest tests::slow ... ignored\n");
    let stdout = cargo_test_stdout(&extra, 8, 2);

    let run = skim_with_stub("cargo", &stdout, TEST_STEPS, &["cargo", "test"]);

    assert_view(
        &run,
        &format!("pass: 9 fail: 0 skip: 2\n SKIP: tests::net, {CAUSE}\n SKIP: tests::slow\n"),
    );
}

#[test]
fn a_count_of_filtered_tests_stays_in_the_view() {
    let stdout = cargo_test_stdout("", 8, 0).replacen("0 filtered out", "41 filtered out", 1);

    let run = skim_with_stub("cargo", &stdout, TEST_STEPS, &["cargo", "test", "case_"]);

    assert_view(&run, "pass: 9 fail: 0 skip: 0\n filtered out: 41\n");
}

#[test]
fn a_printed_line_of_a_passed_cargo_test_stays() {
    let stdout = cargo_test_stdout(&format!("{CAUSE}\n"), 8, 0);

    let run = skim_with_stub("cargo", &stdout, TEST_STEPS, &["cargo", "test"]);

    assert_kept(&run, &stdout, "pass: 9 fail: 0 skip: 0\n", CAUSE);
}

#[test]
fn a_passed_cargo_test_with_many_printed_lines_keeps_the_text() {
    let stdout = cargo_test_stdout(&format!("{CAUSE}\n").repeat(11), 8, 0);

    let run = skim_with_stub("cargo", &stdout, TEST_STEPS, &["cargo", "test"]);

    assert_raw(&run, &stdout, TEST_STEPS);
}

#[test]
fn nocapture_output_stays_raw() {
    let stdout = cargo_test_stdout("", 8, 0);

    let run = skim_with_stub(
        "cargo",
        &stdout,
        TEST_STEPS,
        &["cargo", "test", "--", "--nocapture"],
    );

    assert_raw(&run, &stdout, TEST_STEPS);
}

#[test]
fn an_unknown_stderr_line_of_a_passed_cargo_test_stays() {
    let stdout = cargo_test_stdout("", 8, 0);
    // A test that prints a line that starts as a line of cargo does.
    let stderr = format!("{TEST_STEPS}Running the migration: {CAUSE}\n");

    let run = skim_with_stub("cargo", &stdout, &stderr, &["cargo", "test"]);

    assert_eq!(run.status.code(), Some(0));
    assert_eq!(
        text(&run.stderr),
        format!("{}{stderr}", common::PASSED_VIEW_NOTICE)
    );
    assert_eq!(text(&run.stdout), "pass: 9 fail: 0 skip: 0\n");
}

// ============================================================================
// cargo nextest
// ============================================================================

/// The report of nextest, on stderr, with `extra` above the summary.
fn nextest_report(extra: &str) -> String {
    let passes: String = (1..=8)
        .map(|n| format!("        PASS [   0.013s] ({n}/8) demo tests::case_{n}\n"))
        .collect();
    format!(
        "    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.00s\n\
         ────────────\n Nextest run ID 12e59776-8132-4be2-a2c2-198d13ed112e with nextest profile: default\n\
        {s4}Starting 8 tests across 1 binary (1 test skipped)\n{passes}{extra}\
         ────────────\n     Summary [   0.020s] 8 tests run: 8 passed, 1 skipped\n",
        s4 = "    "
    )
}

#[test]
fn a_passed_nextest_run_is_one_line() {
    let report = nextest_report("");

    let run = skim_with_stub("cargo", "", &report, &["cargo", "nextest", "run"]);

    assert_view(&run, "pass: 8 fail: 0 skip: 1 20ms\n");
}

#[test]
fn a_slow_test_of_a_passed_nextest_run_stays() {
    let report = nextest_report(&format!("        SLOW [> 60.000s] demo tests::{CAUSE}\n"));

    let run = skim_with_stub("cargo", "", &report, &["cargo", "nextest", "run"]);

    assert_kept(&run, &report, "pass: 8 fail: 0 skip: 1", CAUSE);
}

#[test]
fn a_flaky_count_of_a_passed_nextest_run_stays() {
    let report = nextest_report("").replace("8 passed,", "8 passed (1 flaky),");

    let run = skim_with_stub("cargo", "", &report, &["cargo", "nextest", "run"]);

    assert!(both(&run).contains("(1 flaky)"), "{}", both(&run));
    assert_raw(&run, "", &report);
}

// ============================================================================
// vitest, jest, npm test
// ============================================================================

/// The text of a vitest run, with `extra` above its totals.
fn vitest_text(extra: &str) -> String {
    let files: String = (1..=8)
        .map(|n| format!(" ✓ src/case_{n}.test.ts (3 tests) 5ms\n"))
        .collect();
    format!(
        "\n RUN  v4.1.12 /w/demo\n\n{files}{extra}\n Test Files  8 passed (8)\n      \
         Tests  23 passed | 1 skipped (24)\n   Start at  08:48:44\n   Duration  104ms \
         (transform 11ms, setup 0ms, tests 2ms)\n\n"
    )
}

/// The text of a jest run, which jest writes to stderr, with `extra` above its totals.
fn jest_text(extra: &str) -> String {
    let files: String = (1..=8)
        .map(|n| format!("PASS src/case_{n}.test.js\n"))
        .collect();
    format!(
        "{files}{extra}\nTest Suites: 8 passed, 8 total\nTests:       24 passed, 24 total\n\
         Snapshots:   0 total\nTime:        1.234 s, estimated 2 s\nRan all test suites.\n"
    )
}

#[test]
fn a_passed_vitest_run_is_one_line() {
    let run = skim_with_stub("vitest", &vitest_text(""), "", &["vitest", "run"]);

    assert_view(&run, "pass: 23 fail: 0 skip: 1\n");
}

#[test]
fn a_skipped_vitest_line_stays_in_the_view() {
    let text = vitest_text(&format!(" ↓ src/net.test.ts > {CAUSE}\n"));

    let run = skim_with_stub("vitest", &text, "", &["vitest", "run"]);

    assert_view(
        &run,
        &format!("pass: 23 fail: 0 skip: 1\n SKIP: src/net.test.ts > {CAUSE}\n"),
    );
}

#[test]
fn a_printed_text_of_a_passed_vitest_run_stays() {
    let text = vitest_text(&format!("stdout | src/a.test.ts > adds\n{CAUSE}\n\n"));

    let run = skim_with_stub("vitest", &text, "", &["vitest", "run"]);

    assert_kept(&run, &text, "pass: 23 fail: 0 skip: 1", CAUSE);
}

#[test]
fn a_passed_vitest_run_with_many_printed_lines_keeps_the_text() {
    let text = vitest_text(&format!("{CAUSE}\n").repeat(11));

    let run = skim_with_stub("vitest", &text, "", &["vitest", "run"]);

    assert_raw(&run, &text, "");
}

#[test]
fn a_passed_jest_run_is_one_line() {
    let run = skim_with_stub("jest", "", &jest_text(""), &["jest"]);

    assert_view(&run, "pass: 24 fail: 0 skip: 0\n");
}

/// A passed test that needed more than one try is a flaky test.
#[test]
fn a_retried_test_of_a_passed_vitest_run_stays_in_the_view() {
    let retried = format!("   ✓ {CAUSE} (retry x2) 900ms");
    let report = vitest_text(&format!("{retried}\n"));
    let view = format!("pass: 23 fail: 0 skip: 1\n{retried}\n");

    let run = skim_with_stub("vitest", &report, "", &["vitest", "run"]);
    assert_view(&run, &view);

    let run = npm_test("vitest run", &format!("{NPM_HEADER}{report}"), "");
    assert_view(&run, &view);
}

/// A total above the sum of its counts: a test or a file has no result.
#[test]
fn counts_below_their_total_keep_the_text() {
    let vitest = vitest_text("");
    for (counts, more) in [("8 passed (8)", "8 passed (9)"), ("(24)", "(25)")] {
        let report = vitest.replace(counts, more);
        assert_ne!(report, vitest);

        let run = skim_with_stub("vitest", &report, "", &["vitest", "run"]);

        assert_raw(&run, &report, "");
    }

    let jest = jest_text("");
    for (counts, more) in [
        ("8 passed, 8 total", "8 passed, 8 of 11 total"),
        ("24 passed, 24 total", "24 passed, 25 total"),
    ] {
        let report = jest.replace(counts, more);
        assert_ne!(report, jest);

        let run = skim_with_stub("jest", "", &report, &["jest"]);

        assert_raw(&run, "", &report);
    }
}

/// jest does not name a skipped file, and `skip` counts tests.
#[test]
fn skipped_files_of_a_passed_run_stay_in_the_view() {
    let suites = "Test Suites: 3 skipped, 8 passed, 8 of 11 total";
    let report = jest_text("").replace("Test Suites: 8 passed, 8 total", suites);

    let run = skim_with_stub("jest", "", &report, &["jest"]);

    assert_view(&run, &format!("pass: 24 fail: 0 skip: 0\n{suites}\n"));

    let files = "Test Files  8 passed | 3 skipped (11)";
    let report = vitest_text("").replace("Test Files  8 passed (8)", files);

    let run = skim_with_stub("vitest", &report, "", &["vitest", "run"]);

    assert_view(&run, &format!("pass: 23 fail: 0 skip: 1\n {files}\n"));
}

#[test]
fn the_describe_lines_of_a_verbose_jest_run_are_known() {
    let tests: String = (1..=8)
        .map(|n| format!("      ✓ case {n} (2 ms)\n"))
        .collect();
    let verbose = format!("  math\n    with numbers\n{tests}");

    let run = skim_with_stub("jest", "", &jest_text(&verbose), &["jest"]);

    assert_view(&run, "pass: 24 fail: 0 skip: 0\n");
}

#[test]
fn a_console_log_of_a_passed_jest_run_stays() {
    let log = format!("  console.log\n    {CAUSE}\n\n      at Object.log (src/a.test.js:3:11)\n");
    let text = jest_text(&log);

    let run = skim_with_stub("jest", "", &text, &["jest"]);

    assert_kept(&run, &text, "pass: 24 fail: 0 skip: 0\n", CAUSE);
}

fn npm_test(script: &str, stdout: &str, stderr: &str) -> Output {
    let dir = TempDir::new().expect("tempdir");
    std::fs::write(
        dir.path().join("package.json"),
        serde_json::json!({ "scripts": { "test": script } }).to_string(),
    )
    .expect("package.json");
    common::make_stub(dir.path(), "npm", stdout, stderr, 0);
    common::skim_sandboxed_std(dir.path(), &common::skim_bin())
        .args(["npm", "test"])
        .current_dir(dir.path())
        .env("PATH", common::stub_path(dir.path()))
        .stdin(std::process::Stdio::null())
        .output()
        .expect("skim must start")
}

const NPM_HEADER: &str = "\n> demo@1.0.0 test\n> vitest run\n\n";

#[test]
fn a_passed_npm_test_is_one_line() {
    let stdout = format!("{NPM_HEADER}{}", vitest_text(""));
    let run = npm_test("vitest run", &stdout, "");
    assert_view(&run, "pass: 23 fail: 0 skip: 1\n");

    // jest writes its report to stderr. The view holds it.
    let run = npm_test("jest", NPM_HEADER, &jest_text(""));
    assert_view(&run, "pass: 24 fail: 0 skip: 0\n");
}

#[test]
fn the_text_of_a_second_command_of_a_passed_npm_script_stays() {
    let stdout = format!("{NPM_HEADER}{}{CAUSE}\n", vitest_text(""));

    let run = npm_test("vitest run && node report.js", &stdout, "");

    assert_raw(&run, &stdout, "");
}

// ============================================================================
// pytest
// ============================================================================

const PYTEST_HEADER: &str = "============================= test session starts ==============================\nplatform darwin -- Python 3.12.0, pytest-8.3.0, pluggy-1.5.0\nrootdir: /w/demo\nplugins: xdist-3.6.1\ncollected 3 items\n\n";

#[test]
fn a_passed_pytest_run_is_one_line() {
    let stdout = format!(
        "{PYTEST_HEADER}tests/test_a.py ...                                                      [100%]\n\n============================== 3 passed in 0.02s ===============================\n"
    );

    let run = skim_with_stub("pytest", &stdout, "", &["pytest"]);

    assert_view(&run, "pass: 3 fail: 0 skip: 0 20ms\n");
}

#[test]
fn a_skip_reason_of_a_passed_pytest_run_stays() {
    let stdout = format!(
        "{PYTEST_HEADER}tests/test_a.py ..s                                                      [100%]\n\n=========================== short test summary info ============================\nSKIPPED [1] tests/test_a.py:9: {CAUSE}\n========================= 2 passed, 1 skipped in 0.02s =========================\n"
    );

    let run = skim_with_stub("pytest", &stdout, "", &["pytest", "-rs"]);

    assert_view(
        &run,
        &format!("pass: 2 fail: 0 skip: 1 20ms\n SKIPPED [1] tests/test_a.py:9: {CAUSE}\n"),
    );
}

#[test]
fn another_line_of_a_passed_pytest_run_stays_in_the_view() {
    let end = "============================== 3 passed in 0.02s ===============================\n";
    let dots = "tests/test_a.py ...                                                      [100%]\n";
    for middle in [
        // What a test prints with `-s`.
        format!("tests/test_a.py {CAUSE}\n..\n"),
        format!(
            "{dots}\n=============================== warnings summary ===============================\ntests/test_a.py::test_one\n  /w/demo/app.py:3: UserWarning: {CAUSE}\n"
        ),
        format!("{dots}{CAUSE}\n"),
    ] {
        let stdout = format!("{PYTEST_HEADER}{middle}{end}");

        let run = skim_with_stub("pytest", &stdout, "", &["pytest"]);

        assert_kept(&run, &stdout, "pass: 3 fail: 0 skip: 0 20ms\n", CAUSE);
    }
}

#[test]
fn a_passed_pytest_run_with_many_printed_lines_keeps_the_text() {
    let printed = format!("{CAUSE}\n").repeat(11);
    let stdout = format!(
        "{PYTEST_HEADER}{printed}tests/test_a.py ...      [100%]\n\n============================== 3 passed in 0.02s ===============================\n"
    );

    let run = skim_with_stub("pytest", &stdout, "", &["pytest", "-s"]);

    assert_raw(&run, &stdout, "");
}

// ============================================================================
// go test
// ============================================================================

/// The events of `go test -json` for one package with a test that passed. `printed`
/// is what the test writes.
fn go_events(printed: &str) -> String {
    let event = |action: &str, test: Option<&str>, output: Option<&str>| {
        let mut event = serde_json::json!({"Action": action, "Package": "example.com/demo"});
        if let Some(test) = test {
            event["Test"] = test.into();
        }
        if let Some(output) = output {
            event["Output"] = output.into();
        }
        format!("{event}\n")
    };
    let test = Some("TestOne");
    [
        event("start", None, None),
        event("run", test, None),
        event("output", test, Some("=== RUN   TestOne\n")),
        event("output", test, Some(printed)),
        event("output", test, Some("--- PASS: TestOne (0.00s)\n")),
        event("pass", test, None),
        event("output", None, Some("PASS\n")),
        event("output", None, Some("ok  \texample.com/demo\t0.20s\n")),
        event("pass", None, None),
    ]
    .concat()
}

#[test]
fn a_passed_go_test_is_short() {
    // Without a package, plain go also prints `PASS`.
    for (args, last) in [
        (["go", "test"].as_slice(), "PASS\n"),
        (&["go", "test", "./..."], ""),
    ] {
        let run = skim_with_stub("go", &go_events(""), "", args);

        let text = format!("{last}ok  \texample.com/demo\t0.20s\n");
        assert_view_without_notice(&run, &text);
    }
}

/// A filter that fits no test gives exit 0 too.
#[test]
fn a_go_package_with_no_test_to_run_says_so() {
    let line = "ok  \texample.com/demo\t0.20s [no tests to run]\n";
    let quiet = "ok  \texample.com/other\t0.20s\n";
    let tests: String = (1..=8)
        .map(|n| format!("=== RUN   TestCase{n}\n--- PASS: TestCase{n} (0.00s)\n"))
        .collect();
    let verbose = format!("{tests}PASS\n{quiet}testing: warning: no tests to run\nPASS\n{line}");

    let run = skim_with_stub("go", &verbose, "", &["go", "test", "-v", "./..."]);

    assert_kept(&run, &verbose, "pass: 8 fail: 0 skip: 0", line.trim_end());
}

#[test]
fn the_text_that_a_passed_go_test_prints_stays() {
    // Plain go prints it for the package of the local folder only.
    let printed = format!("{CAUSE}\n");

    let local = skim_with_stub("go", &go_events(&printed), "", &["go", "test"]);
    let listed = skim_with_stub("go", &go_events(&printed), "", &["go", "test", "./..."]);

    assert!(text(&local.stdout).contains(CAUSE), "{}", both(&local));
    assert!(!both(&listed).contains(CAUSE), "{}", both(&listed));
}

#[test]
fn a_line_of_go_on_stderr_stays() {
    let warning = format!("go: warning: {CAUSE}\n");

    let run = skim_with_stub("go", &go_events(""), &warning, &["go", "test", "./..."]);

    assert!(text(&run.stderr).contains(&warning), "{}", both(&run));
}

#[test]
fn the_printed_text_of_a_verbose_go_test_stays() {
    let starts: String = (1..=8)
        .map(|n| format!("=== RUN   TestCase{n}\n--- PASS: TestCase{n} (0.00s)\n"))
        .collect();
    let stdout = format!(
        "=== RUN   TestOne\n{CAUSE}\n--- PASS: TestOne (0.00s)\n{starts}PASS\nok  \texample.com/demo\t0.20s\n"
    );

    let run = skim_with_stub("go", &stdout, "", &["go", "test", "-v"]);

    assert_kept(&run, &stdout, "pass: 9 fail: 0 skip: 0", CAUSE);
}

#[test]
fn a_verbose_go_test_with_many_printed_lines_keeps_the_text() {
    let printed = format!("{CAUSE}\n").repeat(11);
    let stdout = format!(
        "=== RUN   TestOne\n{printed}--- PASS: TestOne (0.00s)\nPASS\nok  \texample.com/demo\t0.20s\n"
    );

    let run = skim_with_stub("go", &stdout, "", &["go", "test", "-v"]);

    assert_raw(&run, &stdout, "");
}

// ============================================================================
// swift test, make, npm install
// ============================================================================

#[test]
fn a_skip_reason_of_a_passed_swift_test_stays() {
    let stdout = format!(
        "Test Suite 'All tests' started at 2026-01-01 10:00:00.000.\nTest Case '-[DemoTests testOne]' started.\n/w/demo/Tests/A.swift:9: -[DemoTests testOne] : Test skipped - {CAUSE}\nTest Case '-[DemoTests testOne]' skipped (0.001 seconds).\nTest Suite 'All tests' passed at 2026-01-01 10:00:01.000.\n\t Executed 1 test, with 1 test skipped and 0 failures (0 unexpected) in 0.001 (0.002) seconds\n"
    );

    let run = skim_with_stub("swift", &stdout, "", &["swift", "test"]);

    assert!(text(&run.stdout).contains(CAUSE), "{}", both(&run));
}

const MAKE_STEPS: &str = "make[1]: Entering directory '/w/demo/lib'\ngcc -Wall -O2 -c util.c -o util.o\nar rcs libutil.a util.o\nmake[1]: Leaving directory '/w/demo/lib'\ncc -o app main.c lib/libutil.a\n";

#[test]
fn a_passed_make_with_build_steps_is_one_line() {
    let run = skim_with_stub("make", MAKE_STEPS, "", &["make"]);

    assert_view(&run, "OK warnings: 0 errors: 0\n");
}

#[test]
fn another_line_of_a_passed_make_stays_in_the_view() {
    for (stdout, stderr) in [
        (format!("{MAKE_STEPS}{CAUSE}\n"), String::new()),
        (MAKE_STEPS.to_string(), format!("{CAUSE}\n")),
    ] {
        let run = skim_with_stub("make", &stdout, &stderr, &["make"]);

        let raw = format!("{stdout}{stderr}");
        assert_kept(&run, &raw, "OK warnings: 0 errors: 0\n", CAUSE);
    }
}

/// make can ignore the failure of a command. A view says `OK errors: 0` then.
#[test]
fn an_ignored_failure_of_a_passed_make_keeps_the_text() {
    for failure in [
        "util.c:3:1: error: expected ';' before 'return'\n",
        "make: *** [Makefile:7: check] Error 1 (ignored)\n",
    ] {
        let run = skim_with_stub("make", MAKE_STEPS, failure, &["make"]);

        assert_raw(&run, MAKE_STEPS, failure);
    }
}

/// `-n` prints the commands and runs nothing: the user asks for these lines.
#[test]
fn the_commands_of_a_dry_run_of_make_stay() {
    for option in ["-n", "-Bn", "--dry-run", "--just-print", "-p"] {
        let run = skim_with_stub("make", MAKE_STEPS, "", &["make", option]);

        assert_raw(&run, MAKE_STEPS, "");
    }
    // The letters after `-C` and `-f` are a name.
    for option in ["-Cplan", "-fnew.mk", "--no-print-directory"] {
        let run = skim_with_stub("make", MAKE_STEPS, "", &["make", option]);

        assert_view(&run, "OK warnings: 0 errors: 0\n");
    }
}

/// A line of make about its targets has no short view.
#[test]
fn a_sub_make_with_nothing_to_do_keeps_the_text() {
    let stdout = format!("make[1]: Nothing to be done for 'all'.\n{CAUSE}\n");

    let run = skim_with_stub("make", &stdout, "", &["make"]);

    assert_raw(&run, &stdout, "");
}

#[test]
fn a_passed_make_with_many_other_lines_keeps_the_text() {
    let stdout = format!("{MAKE_STEPS}{}", format!("{CAUSE}\n").repeat(11));

    let run = skim_with_stub("make", &stdout, "", &["make"]);

    assert_raw(&run, &stdout, "");
}

const NPM_INSTALLED: &str = "\nadded 12 packages, removed 4 packages, changed 3 packages, and audited 132 packages in 2s\n\n2 packages are looking for funding\n  run `npm fund` for details\n\nfound 0 vulnerabilities\n";

#[test]
fn a_quiet_npm_install_is_short() {
    let run = skim_with_stub("npm", NPM_INSTALLED, "", &["npm", "install"]);

    assert_eq!(run.status.code(), Some(0));
    assert!(run.stdout.len() < NPM_INSTALLED.len(), "{}", both(&run));
    assert!(text(&run.stdout).contains("added: 12"), "{}", both(&run));
}

#[test]
fn the_text_of_an_install_script_stays() {
    let stdout = format!("\n> demo@1.0.0 postinstall\n> node setup.js\n\n{CAUSE}\n{NPM_INSTALLED}");

    let run = skim_with_stub("npm", &stdout, "", &["npm", "install"]);

    assert_kept(&run, &stdout, "npm install added: 12", CAUSE);
}

#[test]
fn an_install_with_many_lines_of_a_script_keeps_the_text() {
    let stdout = format!("{}{NPM_INSTALLED}", format!("{CAUSE}\n").repeat(11));

    let run = skim_with_stub("npm", &stdout, "", &["npm", "install"]);

    assert_raw(&run, &stdout, "");
}

/// The count of the first line fits the lines below it.
#[test]
fn the_summary_of_an_install_counts_the_warnings_on_stderr() {
    let npm = format!("npm warn deprecated {CAUSE}\nnpm warn deprecated other\n");
    let pip = format!("WARNING: {CAUSE}\n");

    let npm_run = skim_with_stub("npm", NPM_INSTALLED, &npm, &["npm", "install"]);
    let pip_run = skim_with_stub("pip", PIP_PASSED, &pip, &["pip", "install"]);

    for (run, count) in [(npm_run, "warning lines: 2"), (pip_run, "warning lines: 1")] {
        assert!(text(&run.stdout).contains(count), "{}", both(&run));
    }
}

/// One warning can have more than one line, so the count names the lines. A package can
/// have `warn` in its name.
#[test]
fn the_summary_of_an_install_counts_only_the_lines_of_a_warning() {
    let peer = "npm warn ERESOLVE overriding peer dependency\nnpm warn While resolving: a@1.0.0\n\
                npm warn Found: react@18.2.0\nnpm warn node_modules/react\n\
                npm warn   react@\"^18.2.0\" from the root project\n";
    let pip = format!(
        "{}      Successfully uninstalled pytest-warnings-0.2\n",
        PIP_PASSED.replace("demo-1.0 part-2.0", "pytest-warnings-0.3 part-2.0")
    );
    let pnpm = PNPM_PASSED.replace("+ react 18.2.0", "+ tiny-warning 1.0.3");
    let pnpm_warnings =
        " WARN  deprecated a@1.0.0\n.              |  WARN  Issues with peer dependencies found\n";
    let pip_script = "  WARNING: The script demo is installed in '/w/bin' which is not on PATH.\n";

    for (tool, stdout, stderr, count) in [
        ("npm", NPM_INSTALLED, peer, "changed: 3 warning lines: 5\n"),
        ("pip", &pip, "", "changed: 0 warnings: 0\n"),
        ("pip", &pip, pip_script, "changed: 0 warning lines: 1\n"),
        ("pnpm", &pnpm, "", "changed: 0 warnings: 0\n"),
        (
            "pnpm",
            &pnpm,
            pnpm_warnings,
            "changed: 0 warning lines: 2\n",
        ),
    ] {
        let run = skim_with_stub(tool, stdout, stderr, &[tool, "install"]);

        assert!(text(&run.stdout).contains(count), "{tool}: {}", both(&run));
        assert_eq!(
            text(&run.stderr),
            format!("{}{stderr}", common::PASSED_VIEW_NOTICE)
        );
    }
}

const YARN_OUTDATED_HEAD: &str = r#""Package","Current","Wanted","Latest","Package Type","URL""#;

/// The report of `yarn outdated --json` with this head and these rows.
fn yarn_outdated(head: &str, rows: &str) -> String {
    format!(r#"{{"type":"table","data":{{"head":[{head}],"body":[{rows}]}}}}"#) + "\n"
}

#[test]
fn a_yarn_outdated_view_shows_each_cell() {
    let lodash = r#"["lodash","4.17.15","4.17.21","4.17.22","dependencies","https://lodash.com"]"#;
    let react = r#"["react","17.0.2","17.0.2","18.2.0","devDependencies",""]"#;
    let info = "{\"type\":\"info\",\"data\":\"Color legend : \\n \\\"<red>\\\" : Major Update\"}\n";
    let table = yarn_outdated(YARN_OUTDATED_HEAD, &format!("{lodash},{react}"));

    let run = skim_with_stub(
        "yarn",
        &format!("{info}{table}"),
        "",
        &["yarn", "outdated", "--json"],
    );

    assert_view(
        &run,
        "yarn outdated 2 packages\n Color legend :\n  \"<red>\" : Major Update\n \
         Package Current Wanted Latest Type URL\n \
         lodash 4.17.15 4.17.21 4.17.22 dependencies https://lodash.com\n \
         react 17.0.2 17.0.2 18.2.0 devDependencies\n",
    );

    // The first line names the columns. A workspace adds a column.
    let head = r#""Package","Current","Wanted","Latest","Workspace","Package Type","URL""#;
    let row =
        r#"["lodash","4.17.15","4.17.21","4.17.22","web","dependencies","https://lodash.com"]"#;
    let second = r#"["react","17.0.2","17.0.2","18.2.0","app","devDependencies",""]"#;
    let rows: String = (1..=6).map(|n| format!(r#",["part-{n}","1.0.0","1.1.0","2.0.0","app","dependencies","https://example.com/{n}"]"#)).collect();
    let report = yarn_outdated(head, &format!("{row},{second}{rows}"));

    let run = skim_with_stub("yarn", &report, "", &["yarn", "outdated", "--json"]);

    assert_view(
        &run,
        &format!(
            "yarn outdated 8 packages\n \
         Package Current Wanted Latest Workspace Type URL\n \
         lodash 4.17.15 4.17.21 4.17.22 web dependencies https://lodash.com\n \
         react 17.0.2 17.0.2 18.2.0 app devDependencies\n{}",
            (1..=6)
                .map(|n| format!(
                    " part-{n} 1.0.0 1.1.0 2.0.0 app dependencies https://example.com/{n}\n"
                ))
                .collect::<String>()
        ),
    );
}

/// yarn exits 1 if a package is outdated. The view then also has a line on stderr, so it is
/// shorter than the report only with some packages.
#[test]
fn a_yarn_outdated_view_shows_at_exit_1() {
    let rows: Vec<String> = (1..=8)
        .map(|n| {
            format!(
                r#"["part-{n}","1.0.{n}","1.1.0","2.0.0","dependencies","https://example.com/{n}"]"#
            )
        })
        .collect();
    let dir = TempDir::new().expect("tempdir");
    let report = yarn_outdated(YARN_OUTDATED_HEAD, &rows.join(","));
    common::make_stub(dir.path(), "yarn", &report, "", 1);

    let run = common::skim_sandboxed_std(dir.path(), &common::skim_bin())
        .args(["yarn", "outdated", "--json"])
        .env("PATH", common::stub_path(dir.path()))
        .stdin(std::process::Stdio::null())
        .output()
        .expect("skim must start");

    assert_eq!(run.status.code(), Some(1));
    let view = text(&run.stdout);
    assert!(view.starts_with("yarn outdated 8 packages\n"), "{view}");
    for n in 1..=8 {
        let line = format!(" part-{n} 1.0.{n} 1.1.0 2.0.0 dependencies https://example.com/{n}\n");
        assert!(view.contains(&line), "{view}");
    }
}

#[test]
fn a_yarn_outdated_report_with_an_unknown_part_stays_raw() {
    let row = r#"["lodash","4.17.15","4.17.21","4.17.22","dependencies","https://lodash.com"]"#;
    let table = yarn_outdated(YARN_OUTDATED_HEAD, row);
    let text_form = "yarn outdated v1.22.19\n\
                     Package Current Wanted  Latest  Package Type URL               \n\
                     lodash  4.17.15 4.17.21 4.17.22 dependencies https://lodash.com\n\
                     Done in 0.50s.\n";
    for report in [
        // An event, a field, a column, a cell, a row and a line that skim does not know.
        format!("{{\"type\":\"warning\",\"data\":\"{CAUSE}\"}}\n{table}"),
        table.replace(
            "\"type\":\"table\"",
            &format!("\"type\":\"table\",\"more\":\"{CAUSE}\""),
        ),
        table.replace("\"URL\"", &format!("\"{CAUSE}\"")),
        table.replace("\"URL\"", "\"Latest\""),
        table.replace("\"4.17.21\"", "4"),
        table.replace("\"4.17.21\",", ""),
        table.replace("\"4.17.21\"", "\"\""),
        table.replace("\"4.17.21\"", "\"4.17.21 or 5\""),
        format!("{CAUSE}\n{table}"),
        text_form.to_string(),
    ] {
        let run = skim_with_stub("yarn", &report, "", &["yarn", "outdated"]);

        assert_raw(&run, &report, "");
    }
}

#[test]
fn a_warning_of_npm_shows_next_to_the_view() {
    let warning = format!("npm warn deprecated {CAUSE}\n");

    let run = skim_with_stub("npm", NPM_INSTALLED, &warning, &["npm", "install"]);

    assert_eq!(
        text(&run.stderr),
        format!("{}{warning}", common::PASSED_VIEW_NOTICE),
        "{}",
        both(&run)
    );
}

/// Run `skim <argv>` on piped `input`, with no program to start.
fn skim_on_pipe(argv: &[&str], input: &str) -> Output {
    let dir = TempDir::new().expect("tempdir");
    common::skim_sandboxed(dir.path())
        .args(argv)
        .write_stdin(input)
        .output()
        .expect("skim must start")
}

// ============================================================================
// Linters
// ============================================================================

#[test]
fn a_clean_eslint_run_prints_nothing() {
    let run = skim_with_stub("eslint", "", "", &["eslint", "src"]);

    assert_view_without_notice(&run, "");
}

#[test]
fn the_warnings_of_a_passed_eslint_run_show_in_the_view() {
    let message = |line: u32| serde_json::json!({"ruleId": CAUSE, "severity": 1, "message": "unused", "line": line, "column": 1});
    let report = serde_json::json!([{
        "filePath": "/w/a.js",
        "messages": (1..=8).map(message).collect::<Vec<_>>(),
        "errorCount": 0, "warningCount": 8
    }])
    .to_string();

    let run = skim_with_stub("eslint", &report, "", &["eslint", "src"]);

    let view = text(&run.stdout);
    assert_eq!(run.status.code(), Some(0));
    assert!(view.contains(CAUSE), "{}", both(&run));
    assert!(!view.starts_with('['), "a view, not the JSON: {view}");
}

#[test]
fn another_line_of_a_passed_eslint_text_stays() {
    let warnings: String = (1..=8)
        .map(|n| format!("  {n}:1  warning  Unexpected console statement  no-console\n"))
        .collect();
    let totals = "✖ 8 problems (0 errors, 8 warnings)";
    let report = format!("/w/a.js\n{warnings}\n{totals}\n{CAUSE}\n");

    let run = skim_on_pipe(&["eslint"], &report);

    assert_kept(&run, &report, "eslint 0 errors, 8 warnings", CAUSE);

    // Next to the findings, the line can be a part of a message. Then there is no view.
    let report = format!("/w/a.js\n{warnings}{CAUSE}\n\n{totals}\n");
    let run = skim_on_pipe(&["eslint"], &report);
    assert_eq!(text(&run.stdout), report);
}

const MYPY_SUCCESS: &str = "Success: no issues found in 5 source files\n";

#[test]
fn a_short_passed_mypy_text_stays_raw() {
    let run = skim_on_pipe(&["mypy"], MYPY_SUCCESS);

    assert_raw(&run, MYPY_SUCCESS, "");
}

#[test]
fn another_line_of_a_passed_mypy_run_stays() {
    let few = format!("app.py:3: note: {CAUSE}\n{MYPY_SUCCESS}");
    let many = format!("{}{MYPY_SUCCESS}", format!("{CAUSE}\n").repeat(11));

    let few_run = skim_on_pipe(&["mypy"], &few);
    let many_run = skim_on_pipe(&["mypy"], &many);

    assert!(text(&few_run.stdout).contains(CAUSE), "{}", both(&few_run));
    assert_eq!(text(&many_run.stdout), many);
}

const RUBOCOP_CLEAN: &str =
    "Inspecting 5 files\n.....\n\n5 files inspected, no offenses detected\n";

#[test]
fn a_passed_rubocop_run_is_one_line_if_that_is_shorter() {
    let run = skim_on_pipe(&["rubocop"], RUBOCOP_CLEAN);
    assert_raw(&run, RUBOCOP_CLEAN, "");

    let long = RUBOCOP_CLEAN.replace(".....", &"....................\n".repeat(20));
    let run = skim_on_pipe(&["rubocop"], &long);
    assert_view(&run, "rubocop OK 0 issues\n");
}

#[test]
fn another_line_of_a_passed_rubocop_run_stays() {
    let few = format!("warning: {CAUSE}\n{RUBOCOP_CLEAN}");
    let many = format!("{}{RUBOCOP_CLEAN}", format!("{CAUSE}\n").repeat(11));

    let few_run = skim_on_pipe(&["rubocop"], &few);
    let many_run = skim_on_pipe(&["rubocop"], &many);

    assert!(text(&few_run.stdout).contains(CAUSE), "{}", both(&few_run));
    assert_eq!(text(&many_run.stdout), many);
}

#[test]
fn a_passed_golangci_lint_run_is_short() {
    let report = r#"{"Issues":[],"Report":{"Linters":[{"Name":"govet","Enabled":true}]}}"#;

    let run = skim_with_stub("golangci-lint", report, "", &["golangci-lint", "run"]);
    // The text of golangci-lint 2 is one short line.
    let text_run = skim_on_pipe(&["golangci-lint"], "0 issues.\n");

    assert_view_without_notice(&run, "");
    assert_eq!(text(&text_run.stdout), "0 issues.\n");
}

#[test]
fn a_warning_of_a_passed_golangci_lint_run_stays() {
    let report = serde_json::json!({
        "Issues": [],
        "Report": {"Warnings": [{"Tag": "runner", "Text": CAUSE}]}
    })
    .to_string();
    let stderr = format!("level=warning msg=\"{CAUSE}\"\n");

    let run = skim_with_stub("golangci-lint", &report, &stderr, &["golangci-lint", "run"]);

    assert_eq!(run.status.code(), Some(0));
    assert_eq!(text(&run.stderr), stderr, "{}", both(&run));
}

const SWIFTLINT_PROGRESS: &str = "Linting Swift files at paths \nLinting 'A.swift' (1/3)\nLinting 'B.swift' (2/3)\nLinting 'C.swift' (3/3)\nDone linting! Found 0 violations, 0 serious in 3 files.\n";

#[test]
fn a_passed_swiftlint_run_is_one_line() {
    let run = skim_with_stub("swiftlint", "", SWIFTLINT_PROGRESS, &["swiftlint"]);
    let piped = skim_on_pipe(&["swiftlint"], SWIFTLINT_PROGRESS);

    assert_view(&run, "swiftlint OK 0 issues\n");
    assert_view(&piped, "swiftlint OK 0 issues\n");
}

#[test]
fn the_warnings_and_other_lines_of_a_passed_swiftlint_run_stay() {
    let report = serde_json::json!([{
        "character": 1, "file": "/w/A.swift", "line": 3, "reason": "too long",
        "rule_id": "line_length", "severity": "Warning", "type": "Line Length"
    }])
    .to_string();
    let progress = SWIFTLINT_PROGRESS.replace("Found 0 violations", "Found 1 violation");
    let stderr = format!("{progress}warning: {CAUSE}\n");

    let run = skim_with_stub("swiftlint", &report, &stderr, &["swiftlint"]);

    assert_eq!(run.status.code(), Some(0));
    let view = text(&run.stdout);
    assert!(view.contains("line_length"), "{}", both(&run));
    assert!(view.contains(CAUSE), "{}", both(&run));
    // The view leaves the column out.
    assert_eq!(text(&run.stderr), common::PASSED_VIEW_NOTICE);
}

const BLACK_UNCHANGED: &str = "All done! ✨ 🍰 ✨\n3 files would be left unchanged.\n";

#[test]
fn a_short_black_check_stays_raw_and_its_json_view_has_no_issues() {
    let run = skim_with_stub("black", "", BLACK_UNCHANGED, &["black", "--check", "."]);
    assert_raw(&run, "", BLACK_UNCHANGED);

    let json = skim_on_pipe(&["black", "--json"], BLACK_UNCHANGED);
    assert_eq!(json.status.code(), Some(0));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&json.stdout).unwrap(),
        serde_json::json!({"tool":"black", "errors":0, "warnings":0, "groups":[]}),
    );
}

#[test]
fn a_warning_of_a_passed_black_check_stays() {
    let few = format!("warning: {CAUSE}\n{BLACK_UNCHANGED}");
    let many = format!("{}{BLACK_UNCHANGED}", format!("{CAUSE}\n").repeat(11));

    let few_run = skim_with_stub("black", "", &few, &["black", "--check", "."]);
    let many_run = skim_with_stub("black", "", &many, &["black", "--check", "."]);

    assert!(both(&few_run).contains(CAUSE), "{}", both(&few_run));
    assert_raw(&many_run, "", &many);
}

#[test]
fn a_short_passed_oxlint_or_biome_text_stays_raw() {
    let oxlint = "Found 0 warnings and 0 errors.\nFinished in 3ms on 3 files with 93 rules using 8 threads.\n";
    let biome = "Checked 3 files in 4ms. No fixes applied.\n";

    for (tool, clean) in [("oxlint", oxlint), ("biome", biome)] {
        let few = format!("{CAUSE}\n{clean}");
        let many = format!("{}{clean}", format!("{CAUSE}\n").repeat(11));

        let run = skim_on_pipe(&[tool], clean);
        let few_run = skim_on_pipe(&[tool], &few);
        let many_run = skim_on_pipe(&[tool], &many);

        assert_raw(&run, clean, "");
        assert!(text(&few_run.stdout).contains(CAUSE), "{}", both(&few_run));
        assert_eq!(text(&many_run.stdout), many);
    }
}

const GRADLE_PASSED: &str = "Starting a Gradle Daemon (subsequent builds will be faster)\n\
> Task :compileJava\n> Task :processResources NO-SOURCE\n> Task :classes UP-TO-DATE\n\
> Task :jar\n> Task :assemble\n> Task :build\n\nBUILD SUCCESSFUL in 2s\n2 actionable tasks: 1 executed, 1 up-to-date\n";

const MAVEN_PASSED: &str = "[INFO] Scanning for projects...\n[INFO] \n\
[INFO] -----------------------< com.example:demo >------------------------\n\
[INFO] Building demo 1.0-SNAPSHOT\n[INFO]   from pom.xml\n\
[INFO] --------------------------------[ jar ]---------------------------------\n[INFO] \n\
[INFO] --- maven-compiler-plugin:3.11.0:compile (default-compile) @ demo ---\n\
[INFO] Changes detected - recompiling the module! :source\n\
[INFO] Compiling 5 source files with javac [debug target 17] to target/classes\n[INFO] \n\
[INFO] --- maven-surefire-plugin:3.1.2:test (default-test) @ demo ---\n\
[INFO] -------------------------------------------------------\n[INFO]  T E S T S\n\
[INFO] -------------------------------------------------------\n[INFO] Running com.example.AppTest\n\
[INFO] Tests run: 2, Failures: 0, Errors: 0, Skipped: 0, Time elapsed: 0.05 s -- in com.example.AppTest\n\
[INFO] \n[INFO] Results:\n[INFO] \n[INFO] Tests run: 2, Failures: 0, Errors: 0, Skipped: 0\n[INFO] \n\
[INFO] ------------------------------------------------------------------------\n[INFO] BUILD SUCCESS\n\
[INFO] ------------------------------------------------------------------------\n[INFO] Total time:  2.345 s\n\
[INFO] Finished at: 2026-01-01T00:00:00Z\n\
[INFO] ------------------------------------------------------------------------\n";

#[test]
fn a_passed_gradle_build_is_one_line() {
    let run = skim_with_stub("gradle", GRADLE_PASSED, "", &["gradle", "build"]);

    assert_view(&run, "OK warnings: 0 errors: 0\n");
}

#[test]
fn a_gradle_test_task_that_ran_no_test_stays_in_the_view() {
    let tasks = "> Task :lib:compileTestJava NO-SOURCE\n> Task :lib:test SKIPPED\n\
                 > Task :app:testDebugUnitTest NO-SOURCE\n";

    let run = skim_with_stub(
        "gradle",
        &format!("{tasks}{GRADLE_PASSED}"),
        "",
        &["gradle", "test"],
    );

    assert_view(
        &run,
        "OK warnings: 0 errors: 0\n > Task :lib:test SKIPPED\n > Task :app:testDebugUnitTest NO-SOURCE\n",
    );
}

/// gradle skips a task if a condition of the build says so. The reader can expect that it ran.
#[test]
fn a_skipped_gradle_task_of_any_name_stays_in_the_view() {
    let shown = "> Task :lib:publishMavenPublicationToReleasesRepository SKIPPED\n\
                 > Task :lib:checkstyleMain SKIPPED\n> Task :lib:testSmoke NO-SOURCE\n\
                 > Task :lib:smoke-tests NO-SOURCE\n";
    // gradle did not need to run a test task that is up to date.
    let hidden = "> Task :lib:processTestResources NO-SOURCE\n> Task :lib:testClasses UP-TO-DATE\n\
                  > Task :a:test UP-TO-DATE\n> Task :b:test FROM-CACHE\n";

    let run = skim_with_stub(
        "gradle",
        &format!("{shown}{hidden}{GRADLE_PASSED}"),
        "",
        &["gradle", "publish"],
    );

    let lines: String = shown.lines().map(|line| format!(" {line}\n")).collect();
    assert_view(&run, &format!("OK warnings: 0 errors: 0\n{lines}"));
}

/// Without its heading, a printed line does not tell its project.
#[test]
fn a_printed_line_of_a_gradle_task_keeps_its_heading() {
    let tasks = "> Task :a:printVersion\n1.2.3\n\n> Task :b:printVersion\n4.5.6\n\n";
    let footer = "Deprecated Gradle features were used in this build.\n\nBUILD SUCCESSFUL";
    let report = format!("{tasks}{GRADLE_PASSED}").replace("BUILD SUCCESSFUL", footer);

    let run = skim_with_stub("gradle", &report, "", &["gradle", "printVersion"]);

    assert_view(
        &run,
        "OK warnings: 0 errors: 0\n > Task :a:printVersion\n 1.2.3\n > Task :b:printVersion\n 4.5.6\n \
         Deprecated Gradle features were used in this build.\n",
    );
}

/// Only `BUILD SUCCESSFUL` and `BUILD FAILED` end the text of a task.
#[test]
fn a_printed_line_that_starts_with_build_keeps_its_heading() {
    let tasks = "> Task :a:stamp\nBUILD 41 written\n\n> Task :b:stamp\nBUILD 42 written\n\n";

    let run = skim_with_stub(
        "gradle",
        &format!("{tasks}{GRADLE_PASSED}"),
        "",
        &["gradle", "stamp"],
    );

    assert_view(
        &run,
        "OK warnings: 0 errors: 0\n > Task :a:stamp\n BUILD 41 written\n > Task :b:stamp\n BUILD 42 written\n",
    );
}

#[test]
fn a_gradle_warning_without_a_file_counts() {
    for warning in [
        "warning: [options] source value 8 is obsolete\n",
        "WARNING: The option setting 'android.x=true' is experimental.\n",
    ] {
        let run = skim_with_stub("gradle", GRADLE_PASSED, warning, &["gradle", "build"]);

        assert_view(&run, &format!("OK warnings: 1 errors: 0\n {warning}"));
    }
}

#[test]
fn a_passed_maven_build_is_short() {
    let run = skim_with_stub("mvn", MAVEN_PASSED, "", &["mvn", "test"]);

    assert_view(
        &run,
        "OK warnings: 0 errors: 0 2,345ms\n Tests run: 2, Failures: 0, Errors: 0, Skipped: 0\n",
    );
}

#[test]
fn a_warning_of_a_passed_jvm_build_stays() {
    for (tool, passed, warning) in [
        ("gradle", GRADLE_PASSED, format!("w: {CAUSE}")),
        ("mvn", MAVEN_PASSED, format!("[WARNING] {CAUSE}")),
    ] {
        let few = format!("{warning}\n{passed}");
        let many = format!("{}{passed}", format!("{warning}\n").repeat(11));

        let few_run = skim_with_stub(tool, &few, "", &[tool, "build"]);
        let many_run = skim_with_stub(tool, &many, "", &[tool, "build"]);

        let view = text(&few_run.stdout);
        assert!(view.contains("OK warnings: 1"), "{}", both(&few_run));
        assert!(view.contains(CAUSE), "{}", both(&few_run));
        // The view holds the warning but omits the build steps.
        assert_eq!(text(&few_run.stderr), common::PASSED_VIEW_NOTICE);
        assert_eq!(
            text(&many_run.stdout).matches(CAUSE).count(),
            11,
            "{}",
            both(&many_run)
        );
    }
}

const PLAYWRIGHT_PASSED: &str = "\nRunning 3 tests using 2 workers\n\n\
  ✓  1 [chromium] › example.spec.ts:3:1 › has title (1.2s)\n\
  ✓  2 [chromium] › example.spec.ts:8:1 › get started link (980ms)\n\
  -  3 [chromium] › example.spec.ts:13:6 › later\n\n\
  1 skipped\n  2 passed (3.4s)\n\nTo open last HTML report run:\n\n  npx playwright show-report\n";

#[test]
fn a_passed_playwright_run_is_short_and_names_a_skipped_test() {
    let run = skim_with_stub("playwright", PLAYWRIGHT_PASSED, "", &["playwright", "test"]);

    assert_view(
        &run,
        "pass: 2 fail: 0 skip: 1\n SKIP: [chromium] \u{203a} example.spec.ts:13:6 \u{203a} later\n",
    );
}

#[test]
fn a_printed_line_of_a_passed_playwright_run_stays() {
    let few = format!("{CAUSE}\n{PLAYWRIGHT_PASSED}");
    let many = format!("{}{PLAYWRIGHT_PASSED}", format!("{CAUSE}\n").repeat(11));

    let few_run = skim_with_stub("playwright", &few, "", &["playwright", "test"]);
    let many_run = skim_with_stub("playwright", &many, "", &["playwright", "test"]);

    assert!(text(&few_run.stdout).contains(CAUSE), "{}", both(&few_run));
    assert_eq!(text(&many_run.stdout), many, "{}", both(&many_run));
}

const PIP_PASSED: &str = "Collecting demo\n  Downloading demo-1.0-py3-none-any.whl (12 kB)\n\
Collecting part\n  Using cached part-2.0-py3-none-any.whl (5 kB)\n\
Installing collected packages: part, demo\nSuccessfully installed demo-1.0 part-2.0\n";

const PNPM_PASSED: &str = "Lockfile is up to date, resolution step is skipped\nPackages: +2\n++\n\
Progress: resolved 1, reused 1, downloaded 0, added 1\nProgress: resolved 2, reused 2, downloaded 0, added 2, done\n\ndependencies:\n+ react 18.2.0\n\nDone in 2.3s\n";

const YARN_PASSED: &str = "yarn install v1.22.19\n[1/4] Resolving packages...\n\
[2/4] Fetching packages...\n[3/4] Linking dependencies...\n[4/4] Building fresh packages...\n\
success Saved lockfile.\n✨  Done in 2.34s.\n";

#[test]
fn a_passed_install_is_short() {
    for (tool, stdout, view) in [
        (
            "pip",
            PIP_PASSED,
            "pip install added: 2 removed: 0 changed: 0 warnings: 0\n Successfully installed demo-1.0 part-2.0\n",
        ),
        (
            "pnpm",
            PNPM_PASSED,
            "pnpm install added: 2 removed: 0 changed: 0 warnings: 0\n dependencies:\n + react 18.2.0\n",
        ),
        (
            "yarn",
            YARN_PASSED,
            "yarn install OK\n success Saved lockfile.\n",
        ),
    ] {
        let run = skim_with_stub(tool, stdout, "", &[tool, "install"]);

        assert_view(&run, view);
    }
}

/// pip can go on after a wheel that it could not build.
#[test]
fn a_failed_step_of_a_passed_pip_install_stays() {
    let failed = "  Building wheel for demo (setup.py): finished with status 'error'\n";
    let done = failed.replace("error", "done");

    let run = skim_with_stub(
        "pip",
        &format!("{failed}{PIP_PASSED}"),
        "",
        &["pip", "install"],
    );
    let clean = skim_with_stub(
        "pip",
        &format!("{done}{PIP_PASSED}"),
        "",
        &["pip", "install"],
    );

    assert!(both(&run).contains("status 'error'"), "{}", both(&run));
    assert!(!both(&clean).contains("status 'done'"), "{}", both(&clean));
}

#[test]
fn the_version_that_pip_replaces_stays() {
    let steps = "  Attempting uninstall: demo\n    Found existing installation: demo 0.9\n    \
                 Uninstalling demo-0.9:\n      Successfully uninstalled demo-0.9\n";
    let stdout = PIP_PASSED.replace(
        "Successfully installed",
        &format!("{steps}Successfully installed"),
    );

    let run = skim_with_stub("pip", &stdout, "", &["pip", "install", "-U", "demo"]);

    assert_kept(
        &run,
        &stdout,
        "pip install added: 2",
        "Successfully uninstalled demo-0.9\n",
    );
}

#[test]
fn a_warning_of_a_passed_install_stays() {
    for (tool, passed) in [
        ("pip", PIP_PASSED),
        ("pnpm", PNPM_PASSED),
        ("yarn", YARN_PASSED),
    ] {
        let warning = format!("WARN {CAUSE}\n");
        let few = format!("{warning}{passed}");
        let stderr = format!("warning {CAUSE}\n");

        let few_run = skim_with_stub(tool, &few, "", &[tool, "install"]);
        let stderr_run = skim_with_stub(tool, passed, &stderr, &[tool, "install"]);

        let view = text(&few_run.stdout);
        // yarn 1 gives no count that a summary can hold.
        let summary = if tool == "yarn" {
            "yarn install OK"
        } else {
            "warning lines: 1"
        };
        assert!(view.contains(summary), "{}", both(&few_run));
        assert!(view.contains(CAUSE), "{}", both(&few_run));
        assert_eq!(
            text(&stderr_run.stderr),
            format!("{}{stderr}", common::PASSED_VIEW_NOTICE),
            "{}",
            both(&stderr_run)
        );
    }
}

const NPM_LS_PASSED: &str = "demo@1.0.0 /w/demo\n├── left-pad@1.3.0\n└── ms@2.1.3\n\n";

const PIP_OUTDATED: &str =
    "Package Version Latest Type\n------- ------- ------ -----\nsix     1.15.0  1.16.0 wheel\n";

#[test]
fn a_passed_list_is_short() {
    let packages: String = (1..=24).map(|n| format!("├── part-{n}@1.0.0\n")).collect();
    let tree = NPM_LS_PASSED.replace("└──", &format!("{packages}└──"));
    let ls = skim_with_stub("npm", &tree, "", &["npm", "ls"]);
    let report = include_str!("fixtures/cmd/pkg/pip_outdated.json");
    let outdated = skim_with_stub(
        "pip",
        report,
        "",
        &["pip", "list", "--outdated", "--format=json"],
    );

    assert_view(
        &ls,
        &format!(
            "npm list 26 total 0 flagged\n left-pad@1.3.0\n{} ms@2.1.3\n",
            packages.replace("├──", "")
        ),
    );
    assert_view(
        &outdated,
        "pip outdated 2 packages\n flask 2.3.0 -> 3.0.0\n requests 2.28.0 -> 2.31.0\n",
    );
}

#[test]
fn a_mark_or_a_warning_of_a_passed_list_stays() {
    let marked = NPM_LS_PASSED.replace("ms@2.1.3", "ms@2.1.3 extraneous");
    let deep = NPM_LS_PASSED.replace("└── ms@2.1.3", "└─┬ ms@2.1.3\n  └── deeper@1.0.0");
    for tree in [&marked, &deep] {
        let run = skim_with_stub("npm", tree, "", &["npm", "ls", "--all"]);

        assert_eq!(text(&run.stdout), *tree, "{}", both(&run));
    }

    let stderr = format!("WARNING: {CAUSE}\n");
    let run = skim_with_stub("pip", PIP_OUTDATED, &stderr, &["pip", "list", "--outdated"]);

    assert_eq!(text(&run.stderr), stderr, "{}", both(&run));
}

// ============================================================================
// Runs that passed and have no short view
// ============================================================================

#[test]
fn a_passed_run_without_a_proof_gives_the_text_of_the_tool() {
    let cases: [(&str, &[&str], String); 8] = [
        (
            "mvn",
            &["mvn", "dependency:tree"],
            // More lines without a known form than a view keeps.
            format!(
                "[INFO] --- dependency:3.6.0:tree (default-cli) @ demo ---\n[INFO] com.example:demo:jar:1.0\n{}[INFO] \\- {CAUSE}:jar:2.0:compile\n[INFO] BUILD SUCCESS\n",
                "[INFO] +- org.example:part:jar:1.0:compile\n".repeat(10)
            ),
        ),
        (
            "gradle",
            &["gradle", "dependencies"],
            format!(
                "> Task :dependencies\n\nruntimeClasspath\n{}\\--- {CAUSE}:2.0\n\nBUILD SUCCESSFUL in 1s\n",
                "+--- org.example:part:1.0\n".repeat(10)
            ),
        ),
        (
            "gradle",
            &["gradle", "run"],
            format!(
                "> Task :run\n{}{CAUSE}\n\nBUILD SUCCESSFUL in 1s\n",
                "a line of the program\n".repeat(10)
            ),
        ),
        (
            "npm",
            &["npm", "audit", "--audit-level=high"],
            format!(
                "# npm audit report\n\n{CAUSE}  <2.0.0\nSeverity: moderate\nfix available via `npm audit fix`\n\n1 moderate severity vulnerability\n"
            ),
        ),
        (
            "cargo",
            &["cargo", "audit"],
            format!(
                "Crate:     demo\nVersion:   1.0.0\nWarning:   unmaintained\nTitle:     {CAUSE}\n\nwarning: 1 allowed warning found\n"
            ),
        ),
        (
            "pip",
            &["pip", "install", "demo"],
            format!(
                "Collecting demo\nERROR: pip's dependency resolver found a conflict: {CAUSE}\nSuccessfully installed demo-1.0\n"
            ),
        ),
        (
            "pnpm",
            &["pnpm", "install"],
            format!("Packages: +1\n WARN  {CAUSE}\nDone in 1s\n"),
        ),
        (
            "playwright",
            &["playwright", "test"],
            format!(
                "\nRunning 2 tests using 1 worker\n\n  1) a.spec.ts:3:1 > one\n\n    Error: {CAUSE}\n\n  1 flaky\n    a.spec.ts:3:1 > one\n  1 passed (1.2s)\n"
            ),
        ),
    ];
    for (tool, argv, stdout) in cases {
        let run = skim_with_stub(tool, &stdout, "", argv);

        assert_eq!(run.status.code(), Some(0), "{argv:?}");
        assert_eq!(text(&run.stdout), stdout, "{argv:?} {}", text(&run.stderr));
    }
}
