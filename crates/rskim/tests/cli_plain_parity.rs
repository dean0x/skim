//! What skim shows of `cargo test`, `go test`, the JavaScript test tools and
//! `ruff check`: the errors and the counts of the plain command, and one line for
//! each group of hidden warnings.
//!
//! The stub tools answer like the real ones: they print the machine format
//! only when skim (or the caller) asks for it, and the plain text otherwise.
//! So a test that sees JSON on skim's stdout proves that skim asked for it and
//! then showed it.
#![cfg(unix)]

use std::path::Path;
use tempfile::TempDir;
mod common;

/// What one run printed, and its exit code.
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Run {
    fn from(output: std::process::Output) -> Self {
        Self {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn bytes(&self) -> usize {
        self.stdout.len() + self.stderr.len()
    }

    fn all(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }
}

/// A folder with stub tools at the front of PATH.
struct Tools(TempDir);

impl Tools {
    fn new() -> Self {
        Self(TempDir::new().unwrap())
    }

    /// A tool that prints `machine` when an argument matches `flag` (a shell
    /// pattern) and `plain` otherwise. Each answer is (stdout, stderr).
    fn stub(
        &self,
        name: &str,
        flag: &str,
        machine: (&str, &str),
        plain: (&str, &str),
        code: i32,
    ) -> &Self {
        for (kind, (out, err)) in [("machine", machine), ("plain", plain)] {
            std::fs::write(self.file(name, kind, "out"), out).unwrap();
            std::fs::write(self.file(name, kind, "err"), err).unwrap();
        }
        let script = format!(
            "#!/bin/sh\nkind=plain\nfor a in \"$@\"; do case \"$a\" in {flag}) kind=machine;; esac; done\n\
             cat '{dir}/{name}.'$kind.out\ncat '{dir}/{name}.'$kind.err >&2\nexit {code}\n",
            dir = self.0.path().display(),
        );
        common::write_stub_script(self.0.path(), name, &script);
        self
    }

    fn file(&self, name: &str, kind: &str, stream: &str) -> std::path::PathBuf {
        self.0.path().join(format!("{name}.{kind}.{stream}"))
    }

    fn plain(&self, argv: &[&str]) -> Run {
        let mut cmd = std::process::Command::new(self.0.path().join(argv[0]));
        cmd.args(&argv[1..]);
        Run::from(common::run_bounded(cmd))
    }

    fn skim(&self, argv: &[&str]) -> Run {
        let mut cmd = common::skim_sandboxed_std(self.0.path(), &common::skim_bin());
        cmd.args(argv).env("PATH", common::stub_path(self.0.path()));
        Run::from(common::run_bounded(cmd))
    }
}

fn assert_not_longer(skim: &Run, plain: &Run) {
    assert!(
        skim.bytes() <= plain.bytes(),
        "skim printed {} bytes, the plain command {}\n--- skim\n{}\n--- plain\n{}",
        skim.bytes(),
        plain.bytes(),
        skim.all(),
        plain.all()
    );
}

fn read(path: &str) -> String {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plain_parity");
    std::fs::read_to_string(base.join(path)).unwrap()
}

// ============================================================================
// cargo test
// ============================================================================

const CARGO_JSON: &str = "--message-format=json";

#[test]
fn cargo_test_shows_the_compile_error_as_plain_text() {
    let tools = Tools::new();
    let (json, json_err) = (read("cargo_error.json"), read("cargo_error.json.stderr"));
    let plain = read("cargo_error.stderr");
    tools.stub("cargo", CARGO_JSON, (&json, &json_err), ("", &plain), 101);

    let run = tools.skim(&["cargo", "test"]);

    assert_eq!(run.code, Some(101));
    assert!(!run.all().contains("\"reason\""), "{}", run.all());
    assert!(run.all().contains("error[E0308]: mismatched types"));
    assert!(run.all().contains("expected `i64`, found `&str`"));
    assert_not_longer(&run, &tools.plain(&["cargo", "test"]));
}

#[test]
fn cargo_test_list_is_not_longer_than_the_plain_list() {
    let tools = Tools::new();
    let list = "tests::a: test\ntests::b: test\n\n2 tests, 0 benchmarks\n";
    let progress =
        "    Finished `test` profile target(s) in 0.00s\n     Running unittests src/lib.rs\n";
    let artifact = format!("{{\"reason\":\"compiler-artifact\",\"fresh\":true}}\n{list}");
    tools.stub(
        "cargo",
        CARGO_JSON,
        (&artifact, progress),
        (list, progress),
        0,
    );

    let run = tools.skim(&["cargo", "test", "--", "--list"]);

    assert_eq!(run.code, Some(0));
    assert!(run.stdout.contains(list), "{}", run.stdout);
    assert!(!run.all().contains("\"reason\""));
    assert_not_longer(&run, &tools.plain(&["cargo", "test", "--", "--list"]));
}

fn libtest(passed: usize, failed: usize) -> String {
    let mut text = format!("\nrunning {} tests\n", passed + failed);
    for i in 0..passed {
        text.push_str(&format!("test tests::adds_a_pair_{i:02} ... ok\n"));
    }
    if failed > 0 {
        text.push_str(
            "test tests::breaks ... FAILED\n\nfailures:\n\n---- tests::breaks stdout ----\n\n\
             thread 'tests::breaks' panicked at src/lib.rs:6:5:\nassertion failed\n\n\nfailures:\n    tests::breaks\n",
        );
    }
    let word = if failed > 0 { "FAILED" } else { "ok" };
    text.push_str(&format!(
        "\ntest result: {word}. {passed} passed; {failed} failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\n"
    ));
    text
}

/// The stderr of a failed run shows, so no warning is hidden there.
#[test]
fn cargo_test_names_the_hidden_compiler_warnings() {
    let notice = "[skim] cargo: 2 warnings not shown \u{2014} SKIM_PASSTHROUGH=1 for full output";
    let warnings = read("cargo_warnings.stderr");
    for (failed, code) in [(0, 0), (1, 101)] {
        let tools = Tools::new();
        let out = libtest(20, failed);
        tools.stub("cargo", CARGO_JSON, (&out, ""), (&out, &warnings), code);

        let run = tools.skim(&["cargo", "test"]);

        assert_eq!(run.code, Some(code));
        assert!(run.stdout.starts_with("pass: 20"), "{}", run.stdout);
        let shown = (
            run.stderr.contains(notice),
            run.stderr.matches(warnings.trim()).count(),
        );
        let expected = if code == 0 { (true, 0) } else { (false, 1) };
        assert_eq!(shown, expected, "exit {code}: {}", run.stderr);
        assert_not_longer(&run, &tools.plain(&["cargo", "test"]));
    }
}

#[test]
fn cargo_test_without_warnings_prints_no_notice() {
    let tools = Tools::new();
    let out = libtest(20, 0);
    let progress = "   Compiling demo v0.1.0 (/tmp/demo)\n    Finished `test` profile in 0.10s\n";
    tools.stub("cargo", CARGO_JSON, (&out, progress), (&out, progress), 0);

    let run = tools.skim(&["cargo", "test"]);

    assert!(run.stdout.starts_with("pass: 20"));
    assert_eq!(run.stderr, "");
}

// ============================================================================
// cargo check
// ============================================================================

#[test]
fn cargo_check_keeps_the_format_that_the_caller_asked_for() {
    let tools = Tools::new();
    let json = "{\"reason\":\"compiler-artifact\",\"fresh\":true}\n";
    tools.stub("cargo", CARGO_JSON, (json, ""), ("", ""), 0);

    let run = tools.skim(&["cargo", "check", CARGO_JSON]);

    assert_eq!(run.stdout, json);
}

// ============================================================================
// go test
// ============================================================================

fn go(json: &str, plain: (&str, &str), code: i32) -> (Run, Run) {
    let tools = Tools::new();
    tools.stub("go", "-json", (json, ""), plain, code);
    let argv = ["go", "test", "./..."];
    (tools.skim(&argv), tools.plain(&argv))
}

#[test]
fn go_test_shows_a_build_failure_and_keeps_the_exit_code() {
    let build = "# example.com/bad [example.com/bad.test]\n\
                 ./a_test.go:6:12: cannot use \"2\" (untyped string constant) as int value in argument to Add\n";
    let (run, plain) = go(
        &read("go_build_failure.json"),
        ("FAIL\texample.com/bad [build failed]\nFAIL\n", build),
        1,
    );

    assert_eq!(run.code, Some(1));
    assert!(run.stdout.contains(build), "{}", run.stdout);
    assert!(run.stdout.contains("[build failed]"));
    assert!(!run.all().contains("\"Action\""), "{}", run.all());
    assert_not_longer(&run, &plain);
}

#[test]
fn go_test_shows_a_build_failure_next_to_a_failed_test() {
    let (run, plain) = go(
        &read("go_mixed_failure.json"),
        (
            &read("go_mixed_failure.stdout"),
            &read("go_mixed_failure.stderr"),
        ),
        1,
    );

    assert_eq!(run.code, Some(1));
    assert!(
        run.stdout.contains("undefined: undefined_x"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("a_test.go:7: no"), "{}", run.stdout);
    assert!(!run.all().contains("\"Action\""), "{}", run.all());
    assert_not_longer(&run, &plain);
}

#[test]
fn go_test_of_one_package_is_not_longer_than_go() {
    let json = "{\"Action\":\"start\",\"Package\":\"example.com/ok\"}\n\
        {\"Action\":\"run\",\"Package\":\"example.com/ok\",\"Test\":\"TestAdd\"}\n\
        {\"Action\":\"output\",\"Package\":\"example.com/ok\",\"Test\":\"TestAdd\",\"Output\":\"=== RUN   TestAdd\\n\"}\n\
        {\"Action\":\"pass\",\"Package\":\"example.com/ok\",\"Test\":\"TestAdd\",\"Elapsed\":0}\n\
        {\"Action\":\"output\",\"Package\":\"example.com/ok\",\"Output\":\"PASS\\n\"}\n\
        {\"Action\":\"output\",\"Package\":\"example.com/ok\",\"Output\":\"ok  \\texample.com/ok\\t0.131s\\n\"}\n\
        {\"Action\":\"pass\",\"Package\":\"example.com/ok\",\"Elapsed\":0.131}\n";
    let (run, plain) = go(json, ("ok  \texample.com/ok\t0.131s\n", ""), 0);

    assert_eq!(run.code, Some(0));
    assert_eq!(run.stdout, plain.stdout);
}

// ============================================================================
// vitest, playwright, cypress
// ============================================================================

#[test]
fn a_vitest_file_that_does_not_load_keeps_its_error() {
    let tools = Tools::new();
    let json = "{\"numPassedTests\":1,\"numFailedTests\":0,\"numPendingTests\":0,\"testResults\":[\
        {\"name\":\"/w/ok.test.js\",\"status\":\"passed\",\"message\":\"\",\"assertionResults\":[\
        {\"status\":\"passed\",\"fullName\":\"ok\",\"failureMessages\":[]}]},\
        {\"name\":\"/w/a.test.js\",\"status\":\"failed\",\"message\":\"Failed to load url ./nope.js\",\
        \"assertionResults\":[]}]}";
    tools.stub("vitest", "--reporter=json", (json, ""), ("", ""), 1);

    let run = tools.skim(&["vitest", "run"]);

    assert_eq!(run.code, Some(1));
    assert!(run.stdout.starts_with("pass: 1 fail: 1"), "{}", run.stdout);
    assert!(run.stdout.contains("FAIL: /w/a.test.js"), "{}", run.stdout);
    assert!(run.stdout.contains("Failed to load url ./nope.js"));
}

#[test]
fn a_failed_playwright_run_shows_the_errors_outside_the_tests() {
    let tools = Tools::new();
    let json = r#"{
  "suites": [{"title": "a.spec.ts", "specs": [
    {"title": "logs in", "tests": [{"status": "unexpected", "results": [
      {"status": "failed", "error": {"message": "expected 1 to be 2"}}]}]}]}],
  "errors": [{"message": "SyntaxError: b.spec.ts: Unexpected token"}],
  "stats": {"expected": 0, "unexpected": 1, "flaky": 0, "skipped": 0, "duration": 12.0}
}
"#;
    tools.stub("playwright", "--reporter=json", (json, ""), ("", ""), 1);

    let run = tools.skim(&["playwright", "test"]);

    assert_eq!(run.code, Some(1));
    assert!(run.stdout.contains("FAIL: logs in"), "{}", run.stdout);
    assert!(run.stdout.contains("expected 1 to be 2"));
    assert!(run.stdout.contains("SyntaxError: b.spec.ts"));
}

#[test]
fn cypress_counts_and_shows_the_failures_of_each_spec() {
    let tools = Tools::new();
    let spec = |name: &str, passes: usize| {
        format!(
            "{{\n  \"stats\": {{\"passes\": {passes}, \"failures\": 2, \"pending\": 0}},\n  \"tests\": [\
             {{\"fullTitle\": \"{name} works\", \"err\": {{\"message\": \"{name} broke\"}}}}],\n  \
             \"failures\": [{{\"fullTitle\": \"{name} works\", \"err\": {{\"message\": \"{name} broke\"}}}},\
             {{\"fullTitle\": \"{name} before each hook\", \"err\": {{\"message\": \"{name} hook broke\"}}}}]\n}}\n"
        )
    };
    let json = format!("{}{}", spec("login", 2), spec("cart", 3));
    tools.stub("cypress", "json", (&json, ""), ("", ""), 2);

    let run = tools.skim(&["cypress", "run"]);

    assert_eq!(run.code, Some(2));
    assert!(run.stdout.starts_with("pass: 5 fail: 4"), "{}", run.stdout);
    for text in [
        "login broke",
        "cart broke",
        "login hook broke",
        "cart hook broke",
    ] {
        assert!(run.stdout.contains(text), "{text}: {}", run.stdout);
    }
}

// ============================================================================
// Linters
// ============================================================================

#[test]
fn a_clean_ruff_check_prints_no_json() {
    let tools = Tools::new();
    tools.stub("ruff", "json", ("[]", ""), ("All checks passed!\n", ""), 0);

    let run = tools.skim(&["ruff", "check", "."]);
    assert_eq!(run.stdout, "ruff OK 0 issues\n");
    assert_not_longer(&run, &tools.plain(&["ruff", "check", "."]));

    let asked = tools.skim(&["ruff", "check", "--output-format", "json", "."]);
    assert_eq!(asked.stdout, "[]");
}

#[test]
fn a_failed_linter_without_an_issue_prints_no_json() {
    let tools = Tools::new();
    tools.stub(
        "ruff",
        "json",
        ("[]", "ruff failed: bad cache\n"),
        ("", ""),
        1,
    );

    let run = tools.skim(&["ruff", "check", "."]);

    assert_eq!(run.code, Some(1));
    assert!(
        run.all().contains("ruff failed: bad cache"),
        "{}",
        run.all()
    );
    assert!(!run.stdout.contains("[]"), "{}", run.stdout);
}

#[test]
fn a_linter_names_the_hidden_warnings_of_its_stderr() {
    let tools = Tools::new();
    let warning = "warning: `one-blank-line-before-class` (D203) and `no-blank-line-before-class` are incompatible.\n";
    tools.stub(
        "ruff",
        "json",
        ("[]", warning),
        ("All checks passed!\n", warning),
        0,
    );

    let run = tools.skim(&["ruff", "check", "."]);

    assert_eq!(run.stdout, "ruff OK 0 issues\n");
    assert_eq!(
        run.stderr,
        "[skim] ruff: 1 warning not shown \u{2014} SKIM_PASSTHROUGH=1 for full output\n"
    );
    assert_not_longer(&run, &tools.plain(&["ruff", "check", "."]));
}
