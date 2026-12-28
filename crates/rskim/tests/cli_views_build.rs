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

/// The run gave only the view `view` on stdout, and nothing on stderr.
#[track_caller]
fn assert_view(run: &Output, view: &str) {
    assert_eq!(run.status.code(), Some(0));
    assert_eq!(text(&run.stdout), view);
    assert_eq!(text(&run.stderr), "");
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

    assert_eq!(text(&run.stderr), stderr);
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
    assert_eq!(text(&run.stderr), stderr);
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

    assert_raw(&run, "", &report);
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

    assert_raw(&run, &text, "");
}

#[test]
fn a_passed_jest_run_is_one_line() {
    let run = skim_with_stub("jest", "", &jest_text(""), &["jest"]);

    assert_view(&run, "pass: 24 fail: 0 skip: 0\n");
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

    assert_raw(&run, "", &text);
}

/// A folder with a `package.json` whose test script is `script`, and a stub `npm`.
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
