//! A wrapped tool never prints more than the plain command, never a machine
//! format that nobody asked for, and never hides a warning without a line.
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

    fn skim_env(&self, argv: &[&str], envs: &[(&str, &str)]) -> Run {
        let mut cmd = common::skim_sandboxed_std(self.0.path(), &common::skim_bin());
        cmd.args(argv)
            .env("PATH", common::stub_path(self.0.path()))
            .envs(envs.iter().copied());
        Run::from(common::run_bounded(cmd))
    }

    fn skim(&self, argv: &[&str]) -> Run {
        self.skim_env(argv, &[])
    }

    /// skim as the tool itself, through a PATH wrapper.
    fn wrapper(&self, argv: &[&str], envs: &[(&str, &str)]) -> Run {
        let links = TempDir::new().unwrap();
        let link = links.path().join(argv[0]);
        std::os::unix::fs::symlink(common::skim_bin(), &link).unwrap();
        let mut cmd = common::skim_sandboxed_std(self.0.path(), &link);
        cmd.args(&argv[1..])
            .env("PATH", common::stub_path(self.0.path()))
            .envs(envs.iter().copied());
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

#[test]
fn cargo_test_names_the_hidden_compiler_warnings() {
    let warnings = read("cargo_warnings.stderr");
    for (failed, code) in [(0, 0), (1, 101)] {
        let tools = Tools::new();
        let out = libtest(20, failed);
        tools.stub("cargo", CARGO_JSON, (&out, ""), (&out, &warnings), code);

        let run = tools.skim(&["cargo", "test"]);

        assert_eq!(run.code, Some(code));
        assert!(run.stdout.starts_with("pass: 20"), "{}", run.stdout);
        assert!(
            run.stderr.contains(
                "[skim] cargo: 2 warnings not shown \u{2014} SKIM_PASSTHROUGH=1 for full output"
            ),
            "exit {code}: {}",
            run.stderr
        );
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
// cargo build, check, clippy
// ============================================================================

#[test]
fn cargo_check_shows_plain_text_when_the_summary_is_longer() {
    let tools = Tools::new();
    let json = "{\"reason\":\"compiler-message\",\"message\":{\"rendered\":\"warning: tiny\\n\\n\",\
                \"level\":\"warning\",\"message\":\"tiny\",\"code\":null,\"spans\":[],\"children\":[]}}\n\
                {\"reason\":\"build-finished\",\"success\":true}\n";
    let done = "    Finished in 0.1s\n";
    let plain = format!("warning: tiny\n\n{done}");
    tools.stub("cargo", CARGO_JSON, (json, done), ("", &plain), 0);

    let run = tools.skim(&["cargo", "check"]);

    assert_eq!(run.code, Some(0));
    assert_eq!(run.stdout, "");
    assert_eq!(run.stderr, plain);
}

#[test]
fn cargo_check_keeps_the_format_that_the_caller_asked_for() {
    let tools = Tools::new();
    let json = "{\"reason\":\"compiler-artifact\",\"fresh\":true}\n";
    tools.stub("cargo", CARGO_JSON, (json, ""), ("", ""), 0);

    let run = tools.skim(&["cargo", "check", CARGO_JSON]);

    assert_eq!(run.stdout, json);
}

#[test]
fn passthrough_reaches_the_build_tools_without_a_terminal() {
    let tools = Tools::new();
    let warnings = read("cargo_warnings.stderr");
    tools.stub("cargo", CARGO_JSON, ("{}\n", ""), ("", &warnings), 0);
    tools.stub(
        "make",
        "never",
        ("", ""),
        ("cc -c a.c\n", "a.c:1:1: warning: x\n"),
        2,
    );
    let on = [("SKIM_PASSTHROUGH", "1")];

    for argv in [&["cargo", "check"][..], &["cargo", "b"], &["make"]] {
        let plain = tools.plain(argv);
        for (surface, run) in [
            ("explicit", tools.skim_env(argv, &on)),
            ("wrapper", tools.wrapper(argv, &on)),
        ] {
            assert_eq!(run.stdout, plain.stdout, "{surface} {argv:?}");
            assert_eq!(run.stderr, plain.stderr, "{surface} {argv:?}");
            assert_eq!(run.code, plain.code, "{surface} {argv:?}");
        }
    }
}

#[test]
fn build_notice_names_the_way_that_works() {
    let tools = Tools::new();
    let (json, plain) = (read("cargo_warnings.json"), read("cargo_warnings.stderr"));
    tools.stub("cargo", CARGO_JSON, (&json, ""), ("", &plain), 0);

    let run = tools.skim(&["cargo", "check"]);

    assert!(run.stdout.contains("warnings: 2"), "{}", run.stdout);
    assert!(
        run.stderr.contains("2 diagnostics summarised")
            && run.stderr.contains("SKIM_PASSTHROUGH=1 for full output"),
        "{}",
        run.stderr
    );
    assert!(!run.stderr.contains("directly"), "{}", run.stderr);
    assert_not_longer(&run, &tools.plain(&["cargo", "check"]));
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
fn a_failed_vitest_run_shows_no_json_report() {
    let tools = Tools::new();
    let json = include_str!("fixtures/cmd/test/vitest_fail.json");
    let noise = "stderr | a.test.js\nconsole noise of a failing test\n";
    tools.stub("vitest", "--reporter=json", (json, noise), ("", ""), 1);

    let run = tools.skim(&["vitest", "run"]);

    assert_eq!(run.code, Some(1));
    assert!(run.stdout.contains("FAIL: "), "{}", run.stdout);
    assert!(run.stdout.contains("console noise of a failing test"));
    assert!(!run.stdout.contains("numFailedTests"), "{}", run.stdout);
    assert!(!run.stdout.contains("assertionResults"), "{}", run.stdout);
}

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
    assert!(!run.stdout.contains("testResults"), "{}", run.stdout);
}

#[test]
fn a_failed_playwright_run_shows_the_errors_and_no_json_report() {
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
    assert!(!run.stdout.contains("\"stats\""), "{}", run.stdout);
}

#[test]
fn cypress_shows_the_failures_of_each_spec_and_no_json_report() {
    let tools = Tools::new();
    let spec = |name: &str, passes: usize| {
        format!(
            "{{\n  \"stats\": {{\"passes\": {passes}, \"failures\": 1, \"pending\": 0}},\n  \"tests\": [\
             {{\"fullTitle\": \"{name} works\", \"err\": {{\"message\": \"{name} broke\"}}}}],\n  \
             \"failures\": [{{\"fullTitle\": \"{name} works\", \"err\": {{\"message\": \"{name} broke\"}}}},\
             {{\"fullTitle\": \"{name} before each hook\", \"err\": {{\"message\": \"{name} hook broke\"}}}}]\n}}\n"
        )
    };
    let json = format!("{}{}", spec("login", 2), spec("cart", 3));
    tools.stub("cypress", "json", (&json, ""), ("", ""), 2);

    let run = tools.skim(&["cypress", "run"]);

    assert_eq!(run.code, Some(2));
    assert!(run.stdout.starts_with("pass: 5 fail: 2"), "{}", run.stdout);
    for text in [
        "login broke",
        "cart broke",
        "login hook broke",
        "cart hook broke",
    ] {
        assert!(run.stdout.contains(text), "{text}: {}", run.stdout);
    }
    assert!(!run.stdout.contains("\"stats\""), "{}", run.stdout);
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
fn a_linter_that_is_silent_when_clean_stays_silent() {
    let tools = Tools::new();
    let eslint = r#"[{"filePath":"/w/a.js","messages":[],"errorCount":0,"warningCount":0}]"#;
    tools.stub("eslint", "json", (eslint, ""), ("", ""), 0);
    tools.stub(
        "golangci-lint",
        "json",
        (r#"{"Issues":[],"Report":{}}"#, ""),
        ("", ""),
        0,
    );

    for argv in [&["eslint", "a.js"][..], &["golangci-lint", "run"]] {
        let run = tools.skim(argv);
        assert_eq!(run.code, Some(0), "{argv:?}");
        assert_eq!(run.all(), "", "{argv:?}");
    }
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

/// The hint counts too: a short plain report is served as it is.
#[test]
fn a_short_failure_report_is_not_longer_than_the_plain_command() {
    let tools = Tools::new();
    let plain = "Checking formatting...\n";
    let err = "[warn] a.js\n[warn] Code style issues found in the above file. Run Prettier with --write to fix.\n";
    tools.stub("prettier", "never", ("", ""), (plain, err), 1);

    let run = tools.skim(&["prettier", "--check", "a.js"]);

    assert_eq!(run.code, Some(1));
    assert!(run.all().contains("a.js"));
    assert_not_longer(&run, &tools.plain(&["prettier", "--check", "a.js"]));
}
