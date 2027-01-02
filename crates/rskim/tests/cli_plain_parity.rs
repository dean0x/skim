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

    fn skim_command(&self, argv: &[&str], envs: &[(&str, &str)]) -> std::process::Command {
        let mut cmd = common::skim_sandboxed_std(self.0.path(), &common::skim_bin());
        cmd.args(argv)
            .env("PATH", common::stub_path(self.0.path()))
            .envs(envs.iter().copied());
        cmd
    }

    fn skim_env(&self, argv: &[&str], envs: &[(&str, &str)]) -> Run {
        Run::from(common::run_bounded(self.skim_command(argv, envs)))
    }

    fn skim(&self, argv: &[&str]) -> Run {
        self.skim_env(argv, &[])
    }

    fn skim_with_stdin(
        &self,
        argv: &[&str],
        envs: &[(&str, &str)],
        stdin: impl Into<std::process::Stdio>,
    ) -> Run {
        let mut cmd = self.skim_command(argv, envs);
        cmd.stdin(stdin);
        Run::from(common::run_bounded_with_stdin(cmd, common::RUN_TIMEOUT))
    }

    /// skim as the tool itself, through a PATH wrapper.
    fn wrapper(&self, argv: &[&str], envs: &[(&str, &str)]) -> Run {
        Run::from(self.wrapper_output(argv, envs))
    }

    fn wrapper_output(&self, argv: &[&str], envs: &[(&str, &str)]) -> std::process::Output {
        let links = TempDir::new().unwrap();
        let link = links.path().join(argv[0]);
        std::os::unix::fs::symlink(common::skim_bin(), &link).unwrap();
        let mut cmd = common::skim_sandboxed_std(self.0.path(), &link);
        cmd.args(&argv[1..])
            .env("PATH", common::stub_path(self.0.path()))
            .envs(envs.iter().copied());
        common::run_bounded(cmd)
    }

    fn on_surface(&self, wrapper: bool, argv: &[&str]) -> Run {
        if wrapper {
            self.wrapper(argv, &[])
        } else {
            self.skim(argv)
        }
    }
}

const PASSTHROUGH: [(&str, &str); 1] = [("SKIM_PASSTHROUGH", "1")];

fn outcome(run: &Run) -> (&str, &str, i32) {
    (&run.stdout, &run.stderr, run.code.unwrap())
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

/// The stderr of a run shows next to its view if it holds more than steps of cargo.
#[test]
fn cargo_test_shows_the_compiler_warnings_one_time() {
    let warnings = read("cargo_warnings.stderr");
    for (failed, code) in [(0, 0), (1, 101)] {
        let tools = Tools::new();
        let out = libtest(20, failed);
        tools.stub("cargo", CARGO_JSON, (&out, ""), (&out, &warnings), code);

        let run = tools.skim(&["cargo", "test"]);

        assert_eq!(run.code, Some(code));
        assert!(run.stdout.starts_with("pass: 20"), "{}", run.stdout);
        let shown = run.stderr.matches(warnings.trim()).count();
        assert_eq!(shown, 1, "exit {code}: {}", run.stderr);
        assert_not_longer(&run, &tools.plain(&["cargo", "test"]));
    }
}

#[test]
fn cargo_test_view_without_warnings_prints_one_notice() {
    let tools = Tools::new();
    let out = libtest(20, 0);
    let progress = "   Compiling demo v0.1.0 (/tmp/demo)\n    \
                    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.10s\n";
    tools.stub("cargo", CARGO_JSON, (&out, progress), (&out, progress), 0);

    let run = tools.skim(&["cargo", "test"]);

    assert!(run.stdout.starts_with("pass: 20"));
    assert_eq!(run.stderr, common::PASSED_VIEW_NOTICE);
}

// ============================================================================
// cargo build, check, clippy
// ============================================================================

const TINY_WARNING: &str = "{\"reason\":\"compiler-message\",\"message\":{\"rendered\":\"warning: tiny\\n\\n\",\
    \"level\":\"warning\",\"message\":\"tiny\",\"code\":null,\"spans\":[],\"children\":[]}}\n\
    {\"reason\":\"build-finished\",\"success\":true}\n";

#[test]
fn cargo_check_shows_plain_text_when_the_summary_is_longer() {
    let tools = Tools::new();
    let done = "    Finished in 0.1s\n";
    let plain = format!("warning: tiny\n\n{done}");
    tools.stub("cargo", CARGO_JSON, (TINY_WARNING, done), ("", &plain), 0);

    let run = tools.skim(&["cargo", "check"]);

    assert_eq!(run.code, Some(0));
    assert_eq!(run.stdout, "");
    assert_eq!(run.stderr, plain);
}

/// A failed run whose summary is not complete: the text of cargo, and each line
/// that is not an event of cargo.
#[test]
fn a_failed_cargo_build_shows_no_json_events() {
    let tools = Tools::new();
    let unknown = "{\"reason\":\"new-event\",\"why\":\"disk full\"}\n";
    let json = format!("a line of a tool\n{unknown}{TINY_WARNING}");
    let error = "error: could not compile `demo` (lib)\n";
    tools.stub("cargo", CARGO_JSON, (&json, error), ("", error), 101);

    let run = tools.skim(&["cargo", "build"]);

    assert_eq!(run.code, Some(101));
    assert_eq!(run.stdout, format!("a line of a tool\n{unknown}"));
    assert_eq!(run.stderr, format!("warning: tiny\n\n{error}"));
}

/// Skim shortens each text here, so a run that ignores the variable does not give it.
#[test]
fn passthrough_reaches_the_build_tools_without_a_terminal() {
    let (json, warnings) = (read("cargo_warnings.json"), read("cargo_warnings.stderr"));
    // Skim keeps the words of `cargo fmt`, and removes only their color.
    let diff = "\u{1b}[31m-    let sum=add( 1,2 );\u{1b}[0m\n";
    let gradle = "> Task :app:compileJava UP-TO-DATE\n".repeat(20) + "BUILD SUCCESSFUL in 2s\n";
    let make = "cc -O2 -c src/a.c -o build/a.o\n".repeat(20);
    let maven = "[INFO] Downloading from central: https://example.com/a.pom\n".repeat(20)
        + "[INFO] BUILD SUCCESS\n";
    let tsc = "src/a.ts(1,5): error TS2304: Cannot find name 'user'.\n".repeat(40);
    let unused = "src/a.c:3:1: warning: unused variable 'x' [-Wunused-variable]\n";
    for (argv, plain, code) in [
        (&["cargo", "build"][..], ("", warnings.as_str()), 0),
        (&["cargo", "b"], ("", &warnings), 0),
        (&["cargo", "check"], ("", &warnings), 0),
        (&["cargo", "c"], ("", &warnings), 0),
        (&["cargo", "clippy"], ("", &warnings), 0),
        (&["cargo", "fmt"], (diff, ""), 1),
        (&["gradle"], (&gradle, ""), 0),
        (&["gradlew"], (&gradle, ""), 0),
        (&["make"], (&make, unused), 0),
        (&["mvn"], (&maven, ""), 0),
        (&["mvnw"], (&maven, ""), 0),
        (&["tsc"], (&tsc, ""), 2),
    ] {
        let tools = Tools::new();
        tools.stub(argv[0], CARGO_JSON, (&json, ""), plain, code);
        let expected = (plain.0, plain.1, code);

        let short = tools.skim(argv);
        assert!(short.bytes() < plain.0.len() + plain.1.len(), "{argv:?}");
        assert_ne!(outcome(&short), expected, "{argv:?}");

        let explicit = tools.skim_env(argv, &PASSTHROUGH);
        assert_eq!(outcome(&explicit), expected, "explicit: {argv:?}");
        let wrapper = tools.wrapper(argv, &PASSTHROUGH);
        assert_eq!(outcome(&wrapper), expected, "wrapper: {argv:?}");
    }
}

#[test]
fn a_passed_build_with_warnings_shows_the_text_of_cargo() {
    let tools = Tools::new();
    let (json, plain) = (read("cargo_warnings.json"), read("cargo_warnings.stderr"));
    tools.stub("cargo", CARGO_JSON, (&json, ""), ("", &plain), 0);

    let run = tools.skim(&["cargo", "check"]);

    assert_eq!(run.stdout, "");
    let helps = "help: if this is intentional";
    assert!(run.stderr.contains(helps), "{}", run.stderr);
    assert!(plain.contains(helps));
}

/// A warning of cargo itself is on stderr, and no summary has it.
#[test]
fn a_good_cargo_build_keeps_the_warnings_of_cargo() {
    let tools = Tools::new();
    let finished = "{\"reason\":\"build-finished\",\"success\":true}\n";
    let progress = "   Compiling demo v0.1.0 (/tmp/demo)\n".repeat(20);
    let err = format!("warning: unused manifest key: package.nme\n{progress}");
    tools.stub("cargo", CARGO_JSON, (finished, &err), ("", &err), 0);

    let run = tools.skim(&["cargo", "build"]);

    assert_eq!(
        run.stdout,
        "OK warnings: 0 errors: 0\n warning: unused manifest key: package.nme\n"
    );
    assert_eq!(run.stderr, common::PASSED_VIEW_NOTICE);
}

/// With `--all-targets`, cargo gives the JSON of a message for the library and for its
/// tests, and prints its text once.
#[test]
fn cargo_shows_a_message_of_two_targets_once() {
    let twice = |json: &str| {
        let is_message = |line: &&str| line.contains("\"compiler-message\"");
        let messages: Vec<&str> = json.lines().filter(is_message).collect();
        format!("{}\n{json}", messages.join("\n"))
    };
    let argv = ["cargo", "clippy", "--all-targets"];

    // The plain text is shorter than the summary.
    let tools = Tools::new();
    let done = "    Finished in 0.1s\n";
    let plain = format!("warning: tiny\n\n{done}");
    let json = twice(TINY_WARNING);
    tools.stub("cargo", CARGO_JSON, (&json, done), ("", &plain), 0);
    let run = tools.skim(&argv);
    assert_eq!((run.stdout.as_str(), run.stderr), ("", plain));

    // A warning has no short view.
    let tools = Tools::new();
    let (json, plain) = (read("cargo_warnings.json"), read("cargo_warnings.stderr"));
    tools.stub("cargo", CARGO_JSON, (&twice(&json), ""), ("", &plain), 0);
    let run = tools.skim(&argv);
    assert_eq!(run.stdout, "");
    let once = run.stderr.matches("let left_over = 1;").count();
    assert_eq!((once, plain.matches("let left_over = 1;").count()), (1, 1));
}

/// Run skim, and check that the recorded run saved nothing: the reader got the text of
/// the tool.
fn skim_records_no_saving(tools: &Tools, argv: &[&str]) -> Run {
    let db = tools.0.path().join("analytics.db");
    let envs = [
        ("SKIM_DISABLE_ANALYTICS", "0"),
        ("SKIM_ANALYTICS_DB", db.to_str().unwrap()),
    ];
    let run = tools.skim_env(argv, &envs);
    let row: (String, i64, i64) = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT parse_tier, raw_tokens, compressed_tokens FROM token_savings",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(row.0, "passthrough");
    assert!(row.1 > 0);
    assert_eq!(row.1, row.2);
    run
}

#[test]
fn a_cargo_run_that_shows_the_plain_text_records_no_saving() {
    let tools = Tools::new();
    let done = "    Finished in 0.1s\n";
    let json = "{\"reason\":\"compiler-artifact\",\"fresh\":true}\n".repeat(20);
    tools.stub("cargo", CARGO_JSON, (&json, done), ("", ""), 0);

    let run = skim_records_no_saving(&tools, &["cargo", "check"]);

    assert_eq!(run.stdout, "");
}

/// Skim changes nothing in the JSON of a caller who asked for it.
#[test]
fn a_failed_cargo_build_keeps_the_json_that_the_caller_asked_for() {
    let tools = Tools::new();
    let json = format!("a line of a tool\n{TINY_WARNING}{TINY_WARNING}");
    let error = "error: could not compile `demo` (lib)\n";
    tools.stub("cargo", CARGO_JSON, (&json, error), ("", ""), 101);

    let run = tools.skim(&["cargo", "build", CARGO_JSON]);

    assert_eq!(run.code, Some(101));
    assert_eq!(run.stdout, json);
    assert_eq!(run.stderr, error);
}

/// No build tool is a filter: skim starts the tool, and the tool reads the pipe.
#[test]
fn a_build_tool_gets_the_piped_text() {
    let tools = Tools::new();
    let pipe = tools.0.path().join("pipe");
    std::fs::write(&pipe, "piped text\n").unwrap();
    for argv in [
        &["cargo", "build"][..],
        &["cargo", "b"],
        &["cargo", "check"],
        &["cargo", "c"],
        &["cargo", "fmt"],
        &["cargo", "clippy"],
        &["gradle"],
        &["gradlew"],
        &["make"],
        &["mvn"],
        &["mvnw"],
        &["tsc"],
    ] {
        let script = "#!/bin/sh\necho the tool runs\ncat\n";
        common::write_stub_script(tools.0.path(), argv[0], script);
        let run = tools.skim_with_stdin(argv, &[], std::fs::File::open(&pipe).unwrap());
        let expected = ("the tool runs\npiped text\n", "", 0);
        assert_eq!(outcome(&run), expected, "{argv:?}");
    }
}

/// The view of a good make run holds each warning. The stderr of a failed run shows next
/// to its summary or its text. So each warning shows one time, and no line counts it.
#[test]
fn a_build_tool_shows_each_warning_one_time() {
    let steps = "cc -O2 -c src/a.c -o build/a.o\n".repeat(20);
    let errors: String = (1..=40)
        .map(|line| format!("src/a.ts({line},5): error TS2304: Cannot find name 'user'.\n"))
        .collect();
    let warnings = "src/a.c:3:1: warning: unused variable 'x' [-Wunused-variable]\n\
                    Makefile:5: warning: overriding commands for target 'clean'\n";
    for (tool, out, code, start) in [
        ("make", &steps, 0, "OK warnings: 2 errors: 0\n"),
        ("make", &steps, 2, "cc -O2"),
        ("tsc", &errors, 2, "FAILED warnings: 0 errors: 40\n"),
    ] {
        let tools = Tools::new();
        tools.stub(tool, "*", (out, warnings), (out, warnings), code);

        let run = tools.skim(&[tool]);

        assert_eq!(run.code, Some(code));
        assert!(run.stdout.starts_with(start), "{}", run.stdout);
        for warning in warnings.lines() {
            let shown = [&run.stdout, &run.stderr].map(|text| text.matches(warning).count());
            assert_eq!(shown[0] + shown[1], 1, "{}{}", run.stdout, run.stderr);
        }
        assert!(!run.stderr.contains("not shown"), "{}", run.stderr);
        assert_not_longer(&run, &tools.plain(&[tool]));
    }
}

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

/// `go test -cover` of go 1.27.4: packages with tests, without tests and without
/// statements.
#[test]
fn go_test_shows_the_coverage_of_each_package() {
    let tools = Tools::new();
    let (mut json, mut text) = (read("go_cover.json"), read("go_cover.stdout"));
    let (extra_json, extra_text) = (json.clone(), text.clone());
    for shop in ["billing", "sales", "returns"] {
        json += &extra_json.replace("/shop/", &format!("/{shop}/"));
        text += &extra_text.replace("/shop/", &format!("/{shop}/"));
    }
    tools.stub("go", "-json", (&json, ""), (&text, ""), 0);
    let argv = ["go", "test", "-cover", "./..."];
    let run = tools.skim(&argv);

    let view = "example.com/shop/invoice\tcoverage: 100.0% of statements\n\
                example.com/shop/ledger\tcoverage: 25.0% of statements\n\
                example.com/shop/onlytest\tcoverage: [no statements]\n\
                example.com/shop/notest\tcoverage: 0.0% of statements\n";
    let coverage: String = ["shop", "billing", "sales", "returns"]
        .into_iter()
        .map(|shop| view.replace("/shop/", &format!("/{shop}/")))
        .collect();
    assert_eq!(
        run.stdout,
        format!("pass: 12 fail: 0 skip: 0 264ms\n{coverage}")
    );
    assert_eq!(
        (run.stderr.as_str(), run.code),
        (common::PASSED_VIEW_NOTICE, Some(0))
    );
    assert_not_longer(&run, &tools.plain(&argv));
}

/// Without a package argument, the `ok` line of go has no coverage.
#[test]
fn go_test_of_the_current_folder_shows_the_coverage() {
    let ok = "ok  \texample.com/shop/ledger\t0.129s\n";
    let plain = format!("PASS\ncoverage: 25.0% of statements\n{ok}");
    let tools = Tools::new();
    let json = read("go_cover_folder.json");
    tools.stub("go", "-json", (&json, ""), (&plain, ""), 0);
    let run = tools.skim(&["go", "test", "-cover"]);

    assert_eq!(run.stdout, format!("coverage: 25.0% of statements\n{ok}"));
    assert_eq!((run.stderr.as_str(), run.code), ("", Some(0)));
}

// ============================================================================
// vitest, playwright, cypress
// ============================================================================

const VITEST_FAIL: &str = include_str!("fixtures/cmd/test/vitest_fail.json");

#[test]
fn a_piped_jest_report_shows_the_summary() {
    let tools = Tools::new();
    let path = tools.0.path().join("report.json");
    std::fs::write(&path, VITEST_FAIL).unwrap();

    let report = std::fs::File::open(path).unwrap();
    let run = tools.skim_with_stdin(&["jest"], &[], report);

    assert_eq!(run.code, Some(1));
    let summary =
        "pass: 1 fail: 1 skip: 1\n FAIL: math > divides\n  Expected 0, received Infinity\n";
    assert!(run.stdout.starts_with(summary), "{}", run.stdout);
}

/// Skim adds nothing to a failed vitest run: no summary, no report and no line
/// about the report.
#[test]
fn a_failed_vitest_run_shows_the_plain_text() {
    let tools = Tools::new();
    let (out, err, report) = common::vitest_run("to_equal");
    common::make_vitest_stub(tools.0.path(), &out, &err, &report, 1);

    let run = tools.skim(&["vitest", "run"]);

    let plain = tools.plain(&["vitest", "run"]);
    assert_eq!((run.code, plain.code), (Some(1), Some(1)));
    assert_eq!(run.stdout, plain.stdout);
    assert_eq!(run.stderr, plain.stderr);
}

/// The counts replace the text, so a run with many files is not longer.
#[test]
fn a_vitest_run_that_passes_shows_its_counts_only() {
    let tools = Tools::new();
    let (out, _, report) = common::vitest_run("pass");
    let file = " ✓ t/pass.test.js (2 tests | 1 skipped) 2ms\n";
    assert!(out.contains(file));
    for text in [out.clone(), out.replace(file, &file.repeat(200))] {
        common::make_vitest_stub(tools.0.path(), &text, "", &report, 0);

        let run = tools.skim(&["vitest", "run"]);

        assert_eq!(run.code, Some(0));
        assert_eq!(run.stdout, "pass: 1 fail: 0 skip: 1\n");
        assert_eq!(run.stderr, common::PASSED_VIEW_NOTICE);
    }
}

#[test]
fn a_json_report_that_the_caller_asked_for_stays() {
    let tools = Tools::new();
    tools.stub("vitest", "--reporter=json", (VITEST_FAIL, ""), ("", ""), 1);

    let run = tools.skim(&["vitest", "run", "--reporter=json"]);

    assert_eq!(run.code, Some(1));
    assert_eq!(
        (run.stdout.as_str(), run.stderr.as_str()),
        (VITEST_FAIL, "")
    );
}

#[test]
fn a_piped_report_next_to_an_unknown_line_stays() {
    let tools = Tools::new();
    let out = format!("the database is not there\n{VITEST_FAIL}");
    let path = tools.0.path().join("report.json");
    std::fs::write(&path, &out).unwrap();

    let report = std::fs::File::open(path).unwrap();
    let run = tools.skim_with_stdin(&["jest"], &[], report);

    assert_eq!(run.code, Some(1));
    assert!(run.stdout.contains("FAIL: math"), "{}", run.stdout);
    assert!(run.stdout.contains(out.trim()), "{}", run.stdout);
}

#[test]
fn a_jest_file_that_does_not_load_keeps_its_error() {
    let tools = Tools::new();
    let json = "{\"numPassedTests\":1,\"numFailedTests\":0,\"numPendingTests\":0,\"testResults\":[\
        {\"name\":\"/w/ok.test.js\",\"status\":\"passed\",\"message\":\"\",\"assertionResults\":[\
        {\"status\":\"passed\",\"fullName\":\"ok\",\"failureMessages\":[]}]},\
        {\"name\":\"/w/a.test.js\",\"status\":\"failed\",\"message\":\"Failed to load url ./nope.js\",\
        \"assertionResults\":[]}]}";
    let path = tools.0.path().join("report.json");
    std::fs::write(&path, json).unwrap();

    let report = std::fs::File::open(path).unwrap();
    let run = tools.skim_with_stdin(&["jest"], &[], report);

    assert_eq!(run.code, Some(1));
    assert!(run.stdout.starts_with("pass: 1 fail: 1"), "{}", run.stdout);
    assert!(run.stdout.contains("FAIL: /w/a.test.js"), "{}", run.stdout);
    assert!(run.stdout.contains("Failed to load url ./nope.js"));
}

#[test]
fn a_piped_playwright_report_shows_the_errors_outside_the_tests() {
    let tools = Tools::new();
    let json = r#"{
  "suites": [{"title": "a.spec.ts", "specs": [
    {"title": "logs in", "tests": [{"status": "unexpected", "results": [
      {"status": "failed", "error": {"message": "expected 1 to be 2"}}]}]}]}],
  "errors": [{"message": "SyntaxError: b.spec.ts: Unexpected token"}],
  "stats": {"expected": 0, "unexpected": 1, "flaky": 0, "skipped": 0, "duration": 12.0}
}
"#;
    let path = tools.0.path().join("report.json");
    std::fs::write(&path, json).unwrap();

    let report = std::fs::File::open(path).unwrap();
    let run = tools.skim_with_stdin(&["playwright", "test"], &[], report);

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
    let path = tools.0.path().join("report.json");
    std::fs::write(&path, &json).unwrap();

    let report = std::fs::File::open(path).unwrap();
    let run = tools.skim_with_stdin(&["cypress", "run"], &[], report);

    assert_eq!(run.code, Some(1));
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
    assert_eq!(outcome(&run), ("All checks passed!\n", "", 0));

    let asked = tools.skim(&["ruff", "check", "--output-format", "json", "."]);
    assert_eq!(asked.stdout, "[]");

    let data = tools.skim(&["ruff", "check", ".", "--json"]);
    assert!(data.stdout.contains(r#""errors":0"#), "{}", data.stdout);
}

#[test]
fn a_failed_linter_without_an_issue_prints_no_json() {
    let tools = Tools::new();
    let cause = "ruff failed: bad config\n";
    // 1 is the code of ruff for findings, and 2 the one for a bad config file.
    for code in [1, 2] {
        tools.stub("ruff", "json", ("[]", cause), ("", cause), code);

        let run = tools.skim(&["ruff", "check", "."]);
        assert_eq!(run.code, Some(code));
        assert_eq!((&*run.stdout, &*run.stderr), ("", cause), "{code}");

        let asked = tools.skim(&["ruff", "check", "--output-format", "json", "."]);
        assert_eq!(
            (asked.stdout.trim_end(), &*asked.stderr),
            ("[]", cause),
            "{code}"
        );
    }
}

#[test]
fn a_linter_shows_the_warnings_of_its_stderr() {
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

    assert_eq!(outcome(&run), ("All checks passed!\n", warning, 0));
}

// ============================================================================
// Runs that pass: exact stdout, stderr and exit code
// ============================================================================

/// Run `argv` over a stub that prints `tool` as (stdout, stderr) and exits with 0,
/// and compare what skim shows with `expected`, also as (stdout, stderr).
fn assert_shows(argv: &[&str], tool: (&str, &str), expected: (&str, &str)) {
    let tools = Tools::new();
    tools.stub(argv[0], "*", tool, tool, 0);
    let run = tools.skim(argv);
    assert_eq!(
        (run.stdout.as_str(), run.stderr.as_str()),
        expected,
        "{argv:?}"
    );
    assert_eq!(run.code, Some(0), "{argv:?}");
}

const GOLANGCI_CLEAN: &str = r#"{"Issues":[],"Report":{"Linters":[]}}"#;

#[test]
fn a_linter_run_that_passes_shows_its_count_and_no_json() {
    let convention = r#"{"files":[{"path":"a.rb","offenses":[{"cop_name":"Style/StringLiterals","severity":"convention","message":"Prefer single quotes.","location":{"start_line":3}}]}],"summary":{"offense_count":1}}"#;
    let cases: &[(&[&str], &str, &str)] = &[
        (&["oxlint", "."], "[]", "oxlint OK 0 issues\n"),
        (
            &["rubocop"],
            r#"{"files":[{"path":"a.rb","offenses":[]}],"summary":{"offense_count":0}}"#,
            "rubocop OK 0 issues\n",
        ),
        (
            &["rubocop", "--fail-level", "error"],
            convention,
            "rubocop 0 errors, 1 warnings\n Style/StringLiterals (1 warning):\n  a.rb:3\n",
        ),
    ];
    for (argv, stdout, view) in cases {
        assert_shows(
            argv,
            (stdout, ""),
            (
                view,
                if *stdout == convention {
                    common::PASSED_VIEW_NOTICE
                } else {
                    ""
                },
            ),
        );
    }

    // SwiftLint writes its progress to stderr, and the view stands for it.
    let progress = "Linting Swift files in current working directory\nLinting 'a.swift' (1/1)\n\
                    Done linting! Found 0 violations, 0 serious in 1 file.\n";
    assert_shows(
        &["swiftlint"],
        ("", progress),
        ("swiftlint OK 0 issues\n", common::PASSED_VIEW_NOTICE),
    );
    let empty = ("[\n\n]", "");
    assert_shows(&["swiftlint", "--reporter", "json"], empty, empty);
}

const ESLINT_CLEAN: &str =
    r#"[{"filePath":"/w/a.js","messages":[],"errorCount":0,"warningCount":0}]"#;

/// These tools print nothing when they find nothing.
#[test]
fn a_linter_that_is_silent_when_clean_stays_silent() {
    for (argv, report) in [
        (&["eslint", "a.js"][..], ESLINT_CLEAN),
        (&["eslint", "--no-error-on-unmatched-pattern", "b"], "[]"),
        (&["golangci-lint", "run"], GOLANGCI_CLEAN),
        (&["golangci-lint", "run"], r#"{"Issues":null}"#),
    ] {
        let tools = Tools::new();
        tools.stub(argv[0], "json", (report, ""), ("", ""), 0);

        let run = tools.skim(argv);
        assert_eq!((run.code, run.all().as_str()), (Some(0), ""), "{argv:?}");

        let json = tools.skim(&[argv, &["--json"]].concat());
        assert!(json.stdout.contains(r#""errors":0"#), "{}", json.stdout);
    }
}

/// The plain command of a clean run prints only what it has on stderr. So that text shows
/// as it is: with its escape codes, with its last byte, and with no line about warnings.
#[test]
fn a_silent_linter_run_shows_the_stderr_of_the_tool_as_it_is() {
    let not_checked = "level=error msg=\"[linters_context] typechecking error: pattern ./...: \
                       directory prefix . does not contain main module\"\n";
    let old_linter = "level=warning msg=\"[runner] The linter 'scopelint' is deprecated\"\n";
    let node = "(node:4711) ESLintIgnoreWarning: The \".eslintignore\" file is no longer supported.\n\
                (Use `node --trace-warnings ...` to show where the warning was created)\n";
    for (argv, report, error) in [
        (["golangci-lint", "run"], GOLANGCI_CLEAN, not_checked),
        (["golangci-lint", "run"], GOLANGCI_CLEAN, old_linter),
        (["eslint", "."], ESLINT_CLEAN, node),
        (["eslint", "."], ESLINT_CLEAN, "  ! 3 plugins loaded\n"),
        (
            ["eslint", "."],
            ESLINT_CLEAN,
            "\u{1b}[33mwarning\u{1b}[39m: a plugin is old\n\n\tno line end",
        ),
    ] {
        let tools = Tools::new();
        tools.stub(argv[0], "*json*", (report, error), ("", error), 0);
        assert_eq!(outcome(&tools.plain(&argv)), ("", error, 0));
        for wrapper in [false, true] {
            let run = tools.on_surface(wrapper, &argv);
            assert_eq!(outcome(&run), ("", error, 0), "{argv:?}");
        }

        // A program that reads the JSON view gets the data, and the stderr apart from it.
        let json = tools.skim(&[argv[0], argv[1], "--json"]);
        assert!(json.stdout.contains(r#""errors":0"#), "{}", json.stdout);
        assert!(json.stderr.ends_with(error), "{}", json.stderr);
    }
}

/// An empty report is a pass only with exit code 0. Else the JSON report shows.
#[test]
fn a_failed_linter_with_an_empty_report_is_not_silent() {
    for (argv, report) in [
        (&["eslint", "--format", "json", "a.js"][..], ESLINT_CLEAN),
        (&["golangci-lint", "run"], GOLANGCI_CLEAN),
    ] {
        for error in ["", "a plugin did not load\n"] {
            let tools = Tools::new();
            tools.stub(argv[0], "json", (report, error), ("", error), 1);

            let run = tools.skim(argv);

            assert_eq!(run.code, Some(1), "{argv:?}");
            assert_eq!(
                (run.stdout.trim_end(), run.stderr.as_str()),
                (report, error)
            );
        }
    }

    // As typed, ESLint has no report. Its reason shows, and no view says that it passed.
    let error = "a plugin did not load\n";
    let tools = Tools::new();
    tools.stub("eslint", "json", (ESLINT_CLEAN, error), ("", error), 1);
    assert_eq!(outcome(&tools.skim(&["eslint", "a.js"])), ("", error, 1));
    let data = tools.skim(&["eslint", "a.js", "--json"]);
    assert!(!data.stdout.contains(r#""errors":0"#), "{}", data.stdout);
    assert!(data.stderr.ends_with(error), "{}", data.stderr);
}

fn eslint_clean_files() -> String {
    let files: Vec<_> = (1..=8)
        .map(|n| {
            serde_json::json!({
                "filePath": format!("/project/src/file{n}.js"), "messages": [],
                "errorCount": 0, "warningCount": 0
            })
        })
        .collect();
    serde_json::to_string(&files).unwrap()
}

const GOLANGCI_CLEAN_TYPED: &str = r#"{"Issues":[],"Report":{"Linters":[{"Name":"errcheck","Enabled":true,"EnabledByDefault":true},{"Name":"govet","Enabled":true,"EnabledByDefault":true},{"Name":"staticcheck","Enabled":true,"EnabledByDefault":true}]}}"#;

/// The caller sees a line for a report that the caller asked for: typed, or in the
/// pipe, where no exit code proves a pass.
#[test]
fn a_clean_lint_report_that_the_caller_asked_for_gets_a_line() {
    let eslint = eslint_clean_files();
    for (typed, piped, report, view) in [
        (
            &["eslint", "--format", "json", "a.js"][..],
            &["eslint"][..],
            eslint.as_str(),
            "eslint OK 0 issues\n",
        ),
        (
            &["golangci-lint", "run", "--out-format", "json"],
            &["golangci-lint"],
            GOLANGCI_CLEAN_TYPED,
            "golangci-lint OK 0 issues\n",
        ),
    ] {
        assert_shows(typed, (report, ""), (view, common::PASSED_VIEW_NOTICE));

        let folder = TempDir::new().unwrap();
        let output = common::skim_sandboxed(folder.path())
            .args(piped)
            .write_stdin(report)
            .output()
            .unwrap();
        let notice = if piped[0] == "eslint" {
            common::PASSED_VIEW_NOTICE
        } else {
            ""
        };
        assert_eq!(outcome(&Run::from(output)), (view, notice, 0), "{piped:?}");
    }
}

// ============================================================================
// Runs that fail: the hint is a part of the view
// ============================================================================

/// One place that rustfmt would change.
const RUSTFMT_DIFF: &str = "Diff in /w/src/main.rs:15:\n fn main() {\n-    let sum=add( 1,2 );\n\
                            +    let sum = add(1, 2);\n     show(sum);\n }\n";

/// The summary alone is shorter than each of these reports. With its hint it is not.
#[test]
fn a_short_failure_report_is_not_longer_than_the_plain_command() {
    let prettier = "Checking formatting...\n[warn] a.js\n\
                    [warn] Code style issues found in the above file. Run Prettier with --write to fix.\n";
    let ruff = "Would reformat: src/main.py\nWould reformat: src/utils.py\n\
                Would reformat: src/other.py\n3 files would be reformatted, 3 files left unchanged\n";
    for (argv, stdout) in [
        (["rustfmt", "--check", "a.rs"], RUSTFMT_DIFF),
        (["prettier", "--check", "a.js"], prettier),
        (["ruff", "format", "--check"], ruff),
    ] {
        let tools = Tools::new();
        let error = "a line of the tool\n";
        tools.stub(argv[0], "*", (stdout, error), (stdout, error), 1);

        let run = skim_records_no_saving(&tools, &argv);

        assert_eq!(run.code, Some(1), "{argv:?}");
        assert_eq!(
            (run.stdout.as_str(), run.stderr.as_str()),
            (stdout, error),
            "{argv:?}"
        );
    }
}

#[test]
fn a_long_failure_report_gets_a_summary_and_one_hint() {
    let tools = Tools::new();
    let error = "a line of the tool\n";
    let report = RUSTFMT_DIFF.repeat(4);
    tools.stub("rustfmt", "*", (&report, error), (&report, error), 1);

    let run = tools.skim(&["rustfmt", "--check", "a.rs"]);

    assert_eq!(run.code, Some(1));
    assert!(
        run.stdout.starts_with("rustfmt 0 errors, 4 warnings\n"),
        "{}",
        run.stdout
    );
    assert_eq!(
        run.stderr,
        format!("[skim] compressed output (exit 1). SKIM_PASSTHROUGH=1 for full output.\n{error}")
    );
    assert_not_longer(&run, &tools.plain(&["rustfmt", "--check", "a.rs"]));
}

// ============================================================================
// Failed test runs: the size of the whole view
// ============================================================================

/// A failed run that prints `extra` more lines about tests that passed.
struct FailedRun {
    argv: &'static [&'static str],
    /// The machine format that skim asks for, if any.
    machine: fn(usize) -> Option<String>,
    plain: fn(usize) -> String,
    /// The first numbers of extra lines that give the text of the tool and the summary.
    extra: std::ops::Range<usize>,
}

fn swift_text(extra: usize) -> String {
    let passed: String = (0..extra)
        .map(|i| format!("Test Case '-[L.T t{i}]' passed (0.001 seconds).\n"))
        .collect();
    format!(
        "Test Suite 'All tests' started at 2026-01-01 00:00:00.000\n{passed}\
         Test Case '-[L.T bad]' started.\n\
         /w/T.swift:15: error: -[L.T bad] : XCTAssertEqual failed: (\"1\") is not equal to (\"2\")\n\
         Test Case '-[L.T bad]' failed (0.003 seconds).\n\
         Test Suite 'All tests' failed at 2026-01-01 00:00:00.008.\n\
         \t Executed {} tests, with 1 failure (1 unexpected) in 0.004 (0.008) seconds\n",
        extra + 1
    )
}

fn pytest_text(extra: usize) -> String {
    let passed: String = (0..extra)
        .map(|i| format!("t.py::test_good_{i} PASSED [ 50%]\n"))
        .collect();
    format!(
        "{passed}t.py::test_bad FAILED [100%]\n\
         === FAILURES ===\n___ test_bad ___\nt.py:5: in test_bad\n    assert 1 == 2\n\
         E   assert 1 == 2\n=== short test summary info ===\n\
         FAILED t.py::test_bad - assert 1 == 2\n1 failed, {extra} passed in 0.01s\n"
    )
}

/// The packages that passed, and a package with a failed test and a line that no test
/// explains.
fn go_run(extra: usize) -> (String, String) {
    let (mut events, mut text) = (String::new(), String::new());
    for i in 0..extra {
        let ok = format!("ok  \tex.com/a{i}\t0.1s\n");
        events += &format!(
            "{{\"Action\":\"output\",\"Package\":\"ex.com/a{i}\",\"Output\":{ok:?}}}\n\
             {{\"Action\":\"pass\",\"Package\":\"ex.com/a{i}\"}}\n"
        );
        text += &ok;
    }
    let lines = [
        (true, "--- FAIL: TestBad (0.00s)\n"),
        (true, "    b_test.go:7: no\n"),
        (false, "a line of the test program\n"),
        (false, "FAIL\n"),
        (false, "FAIL\tex.com/b\t0.2s\n"),
    ];
    for (of_test, line) in lines {
        let test = if of_test { "\"Test\":\"TestBad\"," } else { "" };
        events += &format!(
            "{{\"Action\":\"output\",\"Package\":\"ex.com/b\",{test}\"Output\":{line:?}}}\n"
        );
        text += line;
    }
    events += "{\"Action\":\"fail\",\"Package\":\"ex.com/b\",\"Test\":\"TestBad\"}\n\
               {\"Action\":\"fail\",\"Package\":\"ex.com/b\"}\n";
    (events, text + "FAIL\n")
}

const FAILED_RUNS: [FailedRun; 3] = [
    FailedRun {
        argv: &["swift", "test"],
        machine: |_| None,
        plain: swift_text,
        extra: 40..60,
    },
    FailedRun {
        argv: &["pytest", "t.py"],
        machine: |_| None,
        plain: pytest_text,
        extra: 0..12,
    },
    FailedRun {
        argv: &["go", "test", "./..."],
        machine: |extra| Some(go_run(extra).0),
        plain: |extra| go_run(extra).1,
        extra: 0..20,
    },
];

/// Each line that skim prints counts: the hint, the summary and the failure context. If
/// they are longer than the text of the tool, only that text shows.
///
/// jest, playwright and cypress are the exception. skim asks them for JSON, so it does not
/// have the text of the plain command, and it can print more than that command.
#[test]
fn a_failed_test_run_is_not_longer_than_the_plain_command() {
    const NOTE: &str = "a line of the tool\n";
    let hint = format!("[skim] compressed output (exit 1). {HINT}{NOTE}");
    for run in FAILED_RUNS {
        let mut views = (0, 0);
        for extra in run.extra {
            let plain = (run.plain)(extra);
            let machine = (run.machine)(extra).unwrap_or_else(|| plain.clone());
            let tools = Tools::new();
            tools.stub(run.argv[0], "-json", (&machine, NOTE), (&plain, NOTE), 1);

            let skim = tools.skim(run.argv);

            let at = format!("{:?} with {extra} lines", run.argv);
            assert_eq!(skim.code, Some(1), "{at}");
            assert!(
                skim.bytes() <= plain.len() + NOTE.len(),
                "{at}: skim printed {} bytes, the plain command {}",
                skim.bytes(),
                plain.len() + NOTE.len()
            );
            if skim.stdout.starts_with("pass: ") {
                views.0 += 1;
                assert_eq!(skim.stderr, hint, "{at}");
            } else {
                views.1 += 1;
                assert_eq!(skim.stderr, NOTE, "{at}");
                // The events of go do not have its last line.
                let without_last_line = plain.strip_suffix("FAIL\n");
                let is_own_text =
                    [Some(plain.as_str()), without_last_line].contains(&Some(skim.stdout.as_str()));
                assert!(is_own_text, "{at}: {}", skim.stdout);
            }
        }
        assert!(views.0 > 0 && views.1 > 0, "{:?}: {views:?}", run.argv);
    }
}

/// The reader gets the text of the tool one time, and skim records no saving.
#[test]
fn a_short_failed_test_run_shows_the_text_of_the_tool_once() {
    for (argv, text) in [
        (["swift", "test"], swift_text(1)),
        (["dotnet", "test"], read("../cmd/test/dotnet_fail.txt")),
    ] {
        let tools = Tools::new();
        let error = "a line of the tool\n";
        tools.stub(argv[0], "*", (&text, error), (&text, error), 1);

        let run = skim_records_no_saving(&tools, &argv);

        assert_eq!(outcome(&run), (text.as_str(), error, 1), "{argv:?}");
    }
}

/// vitest gets no added argument, so its text shows.
#[test]
fn a_short_failed_vitest_run_shows_its_text() {
    let report =
        r#"{"numFailedTests":0,"testResults":[{"name":"t","status":"failed","message":"no"}]}"#;
    let tools = Tools::new();
    let text = " FAIL  a.test.js > t\nno\n";
    common::make_vitest_stub(tools.0.path(), text, "", report, 1);
    let run = tools.skim(&["vitest", "run"]);
    assert_eq!(outcome(&run), (text, "", 1));
}

/// A test can write a warning on the stderr of vitest. The view holds it.
#[test]
fn a_vitest_run_that_passes_shows_a_warning_of_its_stderr() {
    let tools = Tools::new();
    let (out, _, report) = common::vitest_run("pass");
    let warning = "\u{1b}[33mwarning\u{1b}[39m: a timer is open\n";
    common::make_vitest_stub(tools.0.path(), &out, warning, &report, 0);

    let run = tools.skim(&["vitest", "run"]);

    assert_eq!(run.code, Some(0));
    assert_eq!(
        run.stdout,
        "pass: 1 fail: 0 skip: 1\nwarning: a timer is open\n"
    );
    assert_eq!(run.stderr, common::PASSED_VIEW_NOTICE);
}

/// The stderr of each tool shows as it is, next to its view.
#[test]
fn a_run_that_passes_shows_the_warnings_of_its_stderr() {
    let eslint = eslint_clean_files();
    let npm = "\nadded 5 packages, removed 1 package, changed 3 packages, and audited 60 packages in 1s\n\n\
               12 packages are looking for funding\n  run `npm fund` for details\n\nfound 0 vulnerabilities\n";
    for (argv, tool, view) in [
        (
            &["golangci-lint", "run", "--out-format", "json"][..],
            (
                GOLANGCI_CLEAN_TYPED,
                "level=warning msg=\"[runner] The linter 'scopelint' is deprecated\"\n\
                 level=info msg=\"[runner] level=warning hides nothing here\"\n",
            ),
            "golangci-lint OK 0 issues\n",
        ),
        // The form of Node, and its hint on the next line.
        (
            &["eslint", "--format", "json", "."],
            (
                eslint.as_str(),
                "(node:4711) ESLintIgnoreWarning: The \".eslintignore\" file is no longer supported.\n\
                 (Use `node --trace-warnings ...` to show where the warning was created)\n",
            ),
            "eslint OK 0 issues\n",
        ),
        (
            &["npm", "install"],
            (
                npm,
                "npm warn deprecated glob@7.2.3: old\nnpm warn deprecated rimraf@3.0.2: old\n",
            ),
            "npm install added: 5 removed: 1 changed: 3 warning lines: 2\n",
        ),
        (
            &["pytest"],
            (
                include_str!("fixtures/cmd/test/pytest_pass.txt"),
                "warning: a plugin is old\n",
            ),
            "pass: 5 fail: 0 skip: 0 120ms\n",
        ),
    ] {
        assert_shows(
            argv,
            tool,
            (view, &format!("{}{}", common::PASSED_VIEW_NOTICE, tool.1)),
        );
    }
}

/// The findings are on stderr here, next to a warning about the run. A list by rule has
/// no place for that warning, so the text of the tool shows.
#[test]
fn a_finding_and_a_warning_of_swiftlint_on_stderr_stay() {
    let issue = "a.swift:1:2: warning: Line is too long (line_length)\n";
    let mixed = format!("warning: rule 'x' is not known\n{issue}");
    for stderr in [issue, &mixed] {
        assert_shows(&["swiftlint"], ("", stderr), ("", stderr));
    }
}

// ============================================================================
// Failed runs of mypy and golangci-lint: each text form has each message
// ============================================================================

const HINT: &str = "SKIM_PASSTHROUGH=1 for full output.\n";

/// mypy gives the notes of an error in `hint`, and a note about another place in an
/// entry of its own.
const MYPY_REPORT: &str = r#"{"file": "app/api.py", "line": 41, "column": 11, "end_line": 41, "end_column": 15, "message": "Argument 1 to \"load\" has incompatible type \"str\"; expected \"int\"", "hint": null, "code": "arg-type", "severity": "error"}
{"file": "app/api.py", "line": 52, "column": 9, "end_line": 52, "end_column": 13, "message": "Argument 1 to \"total\" has incompatible type \"list[int]\"; expected \"list[float]\"", "hint": "\"list\" is invariant -- see https://mypy.readthedocs.io/en/stable/common_issues.html#variance\nConsider using \"Sequence\" instead, which is covariant", "code": "arg-type", "severity": "error"}
{"file": "app/api.py", "line": 60, "column": 4, "end_line": 60, "end_column": 20, "message": "Unexpected keyword argument \"limit\" for \"rows\"", "hint": null, "code": "call-arg", "severity": "error"}
{"file": "app/db.py", "line": 9, "column": 0, "end_line": 12, "end_column": 8, "message": "\"rows\" defined here", "hint": null, "code": "call-arg", "severity": "note"}
"#;
const MYPY_PLAIN: &str = r#"app/api.py:41: error: Argument 1 to "load" has incompatible type "str"; expected "int"  [arg-type]
app/api.py:52: error: Argument 1 to "total" has incompatible type "list[int]"; expected "list[float]"  [arg-type]
app/api.py:52: note: "list" is invariant -- see https://mypy.readthedocs.io/en/stable/common_issues.html#variance
app/api.py:52: note: Consider using "Sequence" instead, which is covariant
app/api.py:60: error: Unexpected keyword argument "limit" for "rows"  [call-arg]
app/db.py:9: note: "rows" defined here
Found 3 errors in 1 file (checked 2 source files)
"#;
const MYPY_VIEW: &str = r#"app/api.py
 41 error: Argument 1 to "load" has incompatible type "str"; expected "int" [arg-type]
 52 error: Argument 1 to "total" has incompatible type "list[int]"; expected "list[float]" [arg-type]
  note: "list" is invariant -- see https://mypy.readthedocs.io/en/stable/common_issues.html#variance
  note: Consider using "Sequence" instead, which is covariant
 60 error: Unexpected keyword argument "limit" for "rows" [call-arg]
app/db.py
 9 note: "rows" defined here
"#;

const GOLANGCI_REPORT: &str = r#"{"Issues":[{"FromLinter":"govet","Text":"printf: fmt.Printf format %d has arg name of wrong type string","Severity":"","SourceLines":["\tfmt.Printf(\"%d\\n\", name)"],"Pos":{"Filename":"cmd/main.go","Offset":310,"Line":42,"Column":2},"ExpectNoLint":false,"ExpectedNoLintLinter":""},{"FromLinter":"typecheck","Text":"cannot use s (variable of type *Store) as Reader value in argument to run: *Store does not implement Reader (wrong type for method Read)\n\t\thave Read()\n\t\twant Read(int)","Severity":"","SourceLines":["\trun(s)"],"Pos":{"Filename":"cmd/main.go","Offset":420,"Line":55,"Column":6},"ExpectNoLint":false,"ExpectedNoLintLinter":""}],"Report":{"Linters":[{"Name":"govet","Enabled":true}]}}
"#;
const GOLANGCI_PLAIN: &str = "cmd/main.go:42:2: printf: fmt.Printf format %d has arg name of wrong type string (govet)\n\
\tfmt.Printf(\"%d\\n\", name)\n\
\t^\n\
cmd/main.go:55:6: cannot use s (variable of type *Store) as Reader value in argument to run: *Store does not implement Reader (wrong type for method Read)\n\
\t\thave Read()\n\
\t\twant Read(int) (typecheck)\n\
\trun(s)\n\
\t    ^\n";
const GOLANGCI_VIEW: &str = "cmd/main.go\n \
42:2 printf: fmt.Printf format %d has arg name of wrong type string [govet]\n  \
\tfmt.Printf(\"%d\\n\", name)\n \
55:6 cannot use s (variable of type *Store) as Reader value in argument to run: *Store does not implement Reader (wrong type for method Read) [typecheck]\n  \
\t\thave Read()\n  \
\t\twant Read(int)\n  \
\trun(s)\n";

#[test]
fn a_failed_run_of_mypy_or_golangci_lint_shows_each_message_with_its_place() {
    let syntax = r#"{"file": "app/api.py", "line": 3, "column": 0, "message": "invalid syntax", "hint": null, "code": "syntax", "severity": "error"}
"#;
    let syntax_plain = "app/api.py:3: error: invalid syntax  [syntax]\n\
                        Found 1 error in 1 file (errors prevented further checking)\n";
    let syntax_view =
        "app/api.py\n 3 error: invalid syntax [syntax]\n(errors prevented further checking)\n";
    for (argv, code, report, plain, view) in [
        (["mypy", "app"], 1, MYPY_REPORT, MYPY_PLAIN, MYPY_VIEW),
        // mypy stops at this error.
        (["mypy", "app"], 2, syntax, syntax_plain, syntax_view),
        (
            ["golangci-lint", "run"],
            1,
            GOLANGCI_REPORT,
            GOLANGCI_PLAIN,
            GOLANGCI_VIEW,
        ),
    ] {
        let tools = Tools::new();
        let error = "a line of the tool\n";
        tools.stub(argv[0], "json", (report, error), (plain, error), code);

        let run = tools.skim(&argv);

        assert_eq!(run.code, Some(code), "{argv:?}");
        assert_eq!(run.stdout, view, "{argv:?}");
        assert_eq!(run.stderr, error, "{argv:?}");
        assert_not_longer(&run, &tools.plain(&argv));
    }
}

/// A part of the report that skim does not know can hold the cause. The unit tests in
/// `cmd/lint/mod.rs` have the other kinds of such a part.
#[test]
fn a_failed_run_of_mypy_or_golangci_lint_with_an_unknown_part_shows_the_json_report() {
    let field = MYPY_REPORT.replacen("\"hint\": null", "\"hint\": null, \"related\": \"x\"", 1);
    let linter_error = GOLANGCI_REPORT.replacen("\"Report\":{", "\"Report\":{\"Error\":\"x\",", 1);
    for (argv, report) in [
        (["mypy", "app"], field),
        (["golangci-lint", "run"], linter_error),
    ] {
        assert!(![MYPY_REPORT, GOLANGCI_REPORT].contains(&report.as_str()));
        let tools = Tools::new();
        tools.stub(argv[0], "json", (&report, ""), ("", ""), 1);

        let run = tools.skim(&argv);

        assert_eq!(run.code, Some(1), "{argv:?}");
        assert_eq!(run.all(), report, "{argv:?}");
    }
}

/// The fields of the JSON view keep their meaning, and `messages` is new.
#[test]
fn the_json_view_has_the_messages_next_to_the_places() {
    for (argv, report, group) in [
        (
            ["mypy", "app", "--json"],
            MYPY_REPORT,
            serde_json::json!({
                "rule": "call-arg", "count": 1, "severity": "Info",
                "locations": ["app/db.py:9"],
                "messages": ["note: \"rows\" defined here"],
            }),
        ),
        (
            ["golangci-lint", "run", "--json"],
            GOLANGCI_REPORT,
            serde_json::json!({
                "rule": "govet", "count": 1, "severity": "Warning",
                "locations": ["cmd/main.go:42"],
                "messages": ["printf: fmt.Printf format %d has arg name of wrong type string"],
            }),
        ),
    ] {
        let tools = Tools::new();
        tools.stub(argv[0], "json", (report, ""), ("", ""), 1);

        let run = tools.skim(&argv);

        let view: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
        let groups = view["groups"].as_array().unwrap();
        assert!(groups.contains(&group), "{}", run.stdout);
    }
}

// ============================================================================
// mypy with notes only: a pass in the plain form, and exit code 1 with JSON
// ============================================================================

const MYPY_NOTE: &str = r#"{"file": "app/api.py", "line": 3, "column": 12, "end_line": 3, "end_column": 13, "message": "Revealed type is \"builtins.int\"", "hint": null, "code": "misc", "severity": "note"}
"#;

#[test]
fn a_mypy_run_with_notes_only_passes_and_shows_each_note() {
    let unchecked = "By default the bodies of untyped functions are not checked, consider using --check-untyped-defs";
    let two = format!(
        r#"{MYPY_NOTE}{{"file": "app/db.py", "line": -1, "column": -1, "end_line": -1, "end_column": -1, "message": "{unchecked}", "hint": null, "code": "annotation-unchecked", "severity": "note"}}
"#
    );
    let plain_note = "app/api.py:3: note: Revealed type is \"builtins.int\"\n";
    let plain_notes = format!("{plain_note}app/db.py: note: {unchecked}  [annotation-unchecked]\n");
    let note = "app/api.py\n 3 note: Revealed type is \"builtins.int\"\n";
    let notes = format!("{note}app/db.py\n note: {unchecked} [annotation-unchecked]\n");
    for (report, plain, count, notes) in [
        (MYPY_NOTE, plain_note, "1 note", note),
        (&two, &plain_notes, "2 notes", &notes),
    ] {
        let tools = Tools::new();
        let plain = format!("{plain}Success: no issues found in 1 source file\n");
        tools.stub("mypy", "json", (report, ""), (&plain, ""), 1);
        let view = format!("mypy 0 errors, {count}\n{notes}");
        for on_wrapper in [false, true] {
            let run = tools.on_surface(on_wrapper, &["mypy", "app"]);
            assert_eq!(outcome(&run), (view.as_str(), "", 0));
            assert_not_longer(&run, &tools.plain(&["mypy", "app"]));
        }

        let json = tools.skim(&["mypy", "app", "--json"]);
        let view: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
        assert_eq!((&view["errors"], json.code), (&0.into(), Some(0)));
        assert!(
            json.stdout.contains("note: Revealed type"),
            "{}",
            json.stdout
        );
    }
}

/// In doubt, the exit code of mypy stays, and with it the text of mypy.
#[test]
fn a_mypy_run_that_can_have_an_error_keeps_its_exit_code() {
    let error = MYPY_REPORT.lines().next().unwrap();
    let line = format!("{MYPY_NOTE}app/models.py: a plugin did not load\n");
    let other_json = format!("{MYPY_NOTE}{{\"x\": 1}}\n");
    let blank = format!("{MYPY_NOTE}\n");
    let field = MYPY_NOTE.replacen("\"hint\"", "\"related\": \"x\", \"hint\"", 1);
    let no_file = MYPY_NOTE.replacen("\"app/api.py\"", "null", 1);
    let empty_file = MYPY_NOTE.replacen("app/api.py", "", 1);
    let no_line = MYPY_NOTE.replacen("\"line\": 3", "\"line\": null", 1);
    let severity = MYPY_NOTE.replacen("\"note\"", "\"warning\"", 1);
    for (report, stderr, code) in [
        (line.as_str(), "", 1),
        (&other_json, "", 1),
        (&blank, "", 1),
        (&field, "", 1),
        (&no_file, "", 1),
        (&empty_file, "", 1),
        (&no_line, "", 1),
        (&severity, "", 1),
        ("", "", 1),
        (MYPY_NOTE, "a plugin did not load\n", 1),
        (MYPY_NOTE, "", 2),
        (MYPY_NOTE, "", 3),
    ] {
        let tools = Tools::new();
        tools.stub("mypy", "json", (report, stderr), ("", ""), code);
        let run = tools.skim(&["mypy", "app"]);
        assert_eq!(outcome(&run), (report, stderr, code));
    }

    let tools = Tools::new();
    let mixed = format!("{MYPY_NOTE}{error}\n");
    tools.stub("mypy", "json", (&mixed, ""), ("", ""), 1);
    let run = tools.skim(&["mypy", "app"]);
    assert_eq!(run.code, Some(1));
    let start = "app/api.py\n 3 note: Revealed type is \"builtins.int\"\n 41 error: Argument 1 ";
    assert!(run.stdout.starts_with(start), "{}", run.stdout);
}

/// The plain command of this caller exits with 1 too.
#[test]
fn a_typed_format_of_mypy_keeps_the_exit_code() {
    for typed in [
        &["--output", "json"][..],
        &["--output=json"],
        &["-O", "json"],
        &["-Ojson"],
    ] {
        let tools = Tools::new();
        tools.stub("mypy", "*json*", (MYPY_NOTE, ""), ("", ""), 1);
        let run = tools.skim(&[&["mypy"], typed, &["app"]].concat());
        assert_eq!(outcome(&run), (MYPY_NOTE, "", 1), "{typed:?}");
    }
}

/// The JSON of a clean mypy run is empty. A program that asked for it gets no other text.
#[test]
fn a_clean_mypy_run_gets_a_line_only_if_skim_added_the_format() {
    let tools = Tools::new();
    let success = "Success: no issues found in 1 source file\n";
    tools.stub("mypy", "*json", ("", ""), (success, ""), 0);
    for typed in [
        &["--output", "json"][..],
        &["--output=json"],
        &["-O", "json"],
        &["-Ojson"],
    ] {
        let argv = [&["mypy"], typed, &["src"]].concat();
        let (run, plain) = (tools.skim(&argv), tools.plain(&argv));
        assert_eq!(outcome(&run), outcome(&plain), "{typed:?}");
    }
    // The name of a folder is not a format.
    for path in ["src", "json"] {
        let run = tools.skim(&["mypy", path]);
        assert_eq!(outcome(&run), ("mypy OK 0 issues\n", "", 0), "{path}");
    }
}

// ============================================================================
// golangci-lint 2: it does not know the format argument that skim adds
// ============================================================================

/// The stderr of golangci-lint 2 for `--out-format`, with exit code 3, and its releases:
/// one line from cobra and one from `cmd/golangci-lint/main.go`. No check starts.
const GOLANGCI_REFUSALS: [(&str, &str); 2] = [
    (
        "2.0.0 to 2.1.6",
        "Error: unknown flag: --out-format\n\
         Failed executing command with error: unknown flag: --out-format\n",
    ),
    ("2.2.0 to 2.16.0", GOLANGCI_REFUSAL),
];

const GOLANGCI_REFUSAL: &str = "Error: unknown flag: --out-format\n\
    The command is terminated due to an error: unknown flag: --out-format\n";

fn golangci(known: (&str, &str, i32), answer: (&str, &str, i32)) -> Tools {
    logged("golangci-lint", "--out-format*", known, answer)
}

/// A stub tool that writes the arguments of each start to a log. It gives `known` as
/// (stdout, stderr, exit code) if an argument matches `flag` (a shell pattern). Without
/// one it gives `answer`, and writes a line to a second log, as a tool that changes
/// files. A negative exit code is the signal that ends the tool.
fn logged(name: &str, flag: &str, known: (&str, &str, i32), answer: (&str, &str, i32)) -> Tools {
    let tools = Tools::new();
    let dir = tools.0.path().to_path_buf();
    for (kind, (out, err, _)) in [("known", known), ("answer", answer)] {
        std::fs::write(dir.join(format!("{kind}.out")), out).unwrap();
        std::fs::write(dir.join(format!("{kind}.err")), err).unwrap();
    }
    let script = format!(
        "#!/bin/sh\ncd '{}' || exit 9\necho \"$*\" >> starts.log\nkind=answer code={}\n\
         for a in \"$@\"; do case \"$a\" in {flag}) kind=known code={};; esac; done\n\
         [ $kind = known ] || echo changed >> changes.log\n\
         cat $kind.out\ncat $kind.err >&2\n\
         [ $code -ge 0 ] || kill $code $$\nexit $code\n",
        dir.display(),
        answer.2,
        known.2,
    );
    common::write_stub_script(&dir, name, &script);
    tools
}

/// The arguments of each start since the last call.
fn starts(tools: &Tools) -> Vec<String> {
    take_log(tools, "starts.log")
}

fn take_log(tools: &Tools, name: &str) -> Vec<String> {
    let log = tools.0.path().join(name);
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(log);
    text.lines().map(String::from).collect()
}

#[test]
fn golangci_lint_2_gives_the_answer_of_the_typed_command() {
    let issue = "main.go:5:2: ineffectual assignment to x (ineffassign)\n\tx := 1\n\t^\n\
                 1 issues:\n* ineffassign: 1\n";
    let warning = "level=warning msg=\"[runner] The linter 'x' is deprecated\"\n";
    let config = "Error: can't load config: unsupported version of the configuration: \"\"\n\
                  Failed executing command with error: can't load config: unsupported version of the configuration: \"\"\n";
    for (releases, refusal) in GOLANGCI_REFUSALS {
        for answer in [
            ("0 issues.\n", "", 0),
            ("0 issues.\n", warning, 0),
            // `--issues-exit-code=0`
            (issue, "", 0),
            (issue, "", 1),
            (issue, warning, 1),
            ("", config, 3),
        ] {
            let tools = golangci(("", refusal, 3), answer);
            for on_wrapper in [false, true] {
                let run = tools.on_surface(on_wrapper, &["golangci-lint", "run", "./..."]);
                assert_eq!(outcome(&run), answer, "{releases}");
                let expected = ["run ./... --out-format json", "run ./..."];
                assert_eq!(starts(&tools), expected, "{releases}");
            }
        }
    }

    // skim adds `run`, and that word stays.
    let tools = golangci(("", GOLANGCI_REFUSAL, 3), (issue, "", 1));
    assert_eq!(
        outcome(&tools.skim(&["golangci-lint", "./..."])),
        (issue, "", 1)
    );
    assert_eq!(starts(&tools), ["run ./... --out-format json", "run ./..."]);

    let json = tools.skim(&["golangci-lint", "run", "--json"]);
    let view: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
    assert_eq!((&view["raw"], json.code), (&issue.into(), Some(1)));

    skim_records_no_saving(&tools, &["golangci-lint", "run"]);
}

/// The second run is the last one, whatever it prints.
#[test]
fn golangci_lint_starts_at_most_two_times() {
    let refusal = ("", GOLANGCI_REFUSAL, 3);
    let tools = golangci(refusal, refusal);
    assert_eq!(outcome(&tools.skim(&["golangci-lint", "run"])), refusal);
    assert_eq!(starts(&tools), ["run --out-format json", "run"]);
}

/// The refused start changes no file, so only the second start does.
#[test]
fn golangci_lint_2_fixes_the_files_one_time() {
    let answer = ("0 issues.\n", "", 0);
    let tools = golangci(("", GOLANGCI_REFUSAL, 3), answer);
    for (argv, expected) in [
        (
            &["golangci-lint", "run", "--fix"][..],
            ["run --fix --out-format json", "run --fix"],
        ),
        (
            &["golangci-lint", "run", "--fix", "--", "./..."],
            ["run --fix --out-format json -- ./...", "run --fix -- ./..."],
        ),
    ] {
        for on_wrapper in [false, true] {
            let run = tools.on_surface(on_wrapper, argv);
            assert_eq!(outcome(&run), answer, "{argv:?}");
            assert_eq!(starts(&tools), expected);
            assert_eq!(take_log(&tools, "changes.log"), ["changed"]);
        }
    }
}

#[test]
fn a_signal_that_ends_the_second_run_of_golangci_lint_shows_one_time() {
    let issue = "main.go:5:2: ineffectual assignment to x (ineffassign)\n";
    let tools = golangci(("", GOLANGCI_REFUSAL, 3), (issue, "", -15));
    let run = tools.skim(&["golangci-lint", "run"]);
    assert_eq!((run.stdout.as_str(), run.code), (issue, Some(1)));
    let notices = run.stderr.matches("killed by signal").count();
    assert_eq!(
        (notices, run.stderr.lines().count()),
        (1, 1),
        "{}",
        run.stderr
    );
    assert_eq!(starts(&tools), ["run --out-format json", "run"]);
}

/// The words around the refusal and the exit code can change in a later release.
#[test]
fn golangci_lint_starts_again_for_each_text_that_refuses_the_added_argument() {
    let answer = ("0 issues.\n", "", 0);
    let more = format!("level=warning msg=\"x\"\n{GOLANGCI_REFUSAL}");
    for refusal in [
        ("", "Error: unknown flag: --out-format\n", 3),
        ("", &more, 3),
        ("", GOLANGCI_REFUSAL, 1),
    ] {
        let tools = golangci(refusal, answer);
        let run = tools.skim(&["golangci-lint", "run"]);
        assert_eq!(outcome(&run), answer, "{refusal:?}");
        assert_eq!(starts(&tools), ["run --out-format json", "run"]);
    }
}

/// Only a refusal of the argument that skim added starts a second run.
#[test]
fn another_failure_of_golangci_lint_starts_no_second_run() {
    let other = GOLANGCI_REFUSAL.replace("--out-format", "--print-issued-lines");
    for failure in [
        ("", other.as_str(), 3),
        ("", GOLANGCI_REFUSAL, 0),
        ("cmd/main.go:1:1: x (govet)\n", GOLANGCI_REFUSAL, 3),
    ] {
        let tools = golangci(failure, ("the second run\n", "", 0));
        let run = tools.skim(&["golangci-lint", "run"]);
        assert_eq!(starts(&tools), ["run --out-format json"], "{failure:?}");
        assert_eq!(run.code, Some(failure.2), "{failure:?}");
        assert!(!run.all().contains("the second run"), "{}", run.all());
        if failure.2 != 0 {
            assert_eq!(outcome(&run), failure);
        }
    }

    // A tool that a signal ended did not refuse the argument.
    let tools = golangci(("", GOLANGCI_REFUSAL, -15), ("the second run\n", "", 0));
    let run = tools.skim(&["golangci-lint", "run"]);
    assert_eq!((run.stdout.as_str(), run.code), ("", Some(1)));
    assert_eq!(starts(&tools), ["run --out-format json"]);

    // Version 1 knows the argument.
    let tools = golangci((GOLANGCI_REPORT, "", 1), ("the second run\n", "", 0));
    assert_eq!(tools.skim(&["golangci-lint", "run"]).stdout, GOLANGCI_VIEW);
    assert_eq!(starts(&tools), ["run --out-format json"]);
}

/// The caller chose the output, so the command runs once and its answer stays.
#[test]
fn a_typed_format_of_golangci_lint_starts_no_second_run() {
    let refusal = ("", GOLANGCI_REFUSAL, 3);
    let tools = golangci(refusal, ("the second run\n", "", 0));
    for typed in [
        &["run", "--out-format", "json"][..],
        &["run", "--out-format=tab", "./..."],
    ] {
        let run = tools.skim(&[&["golangci-lint"], typed].concat());
        assert_eq!(outcome(&run), refusal, "{typed:?}");
        assert_eq!(starts(&tools), [typed.join(" ")]);
    }

    // The report of version 2, without its count.
    let answer = (GOLANGCI_REPORT, "", 1);
    let tools = golangci(refusal, answer);
    for typed in [
        &["run", "--output.json.path", "stdout", "--show-stats=false"][..],
        &["run", "--output.json.path=stdout", "./..."],
        &["run", "--output.text.print-issued-lines=false"],
    ] {
        let argv = [&["golangci-lint"], typed].concat();
        for on_wrapper in [false, true] {
            let run = tools.on_surface(on_wrapper, &argv);
            assert_eq!(outcome(&run), answer, "{typed:?}");
            assert_eq!(starts(&tools), [typed.join(" ")]);
        }
    }
}

// ============================================================================
// SKIM_PASSTHROUGH=1 without a path: stdin can hold piped text, so skim reads it first
// ============================================================================

/// An empty stdin holds no text, so skim starts the tool.
#[test]
fn passthrough_without_a_path_starts_the_typed_command() {
    let report = ("{}\n", "", 1);
    let refusal = ("", GOLANGCI_REFUSAL, 3);
    let without_arguments = [
        "aws",
        "biome",
        "dprint",
        "eslint",
        "golangci-lint",
        "mypy",
        "oxlint",
        "rubocop",
        "ruff",
        "sqlite3",
        "swiftlint",
    ]
    .map(|tool| (vec![tool], "*", report));
    let both_versions = [refusal, (GOLANGCI_REPORT, "", 1)]
        .map(|known| (vec!["golangci-lint", "run"], "--out-format*", known));
    let biome = BIOME_WORDS.map(|word| (vec!["biome", word], "--reporter*", report));

    let commands = without_arguments.into_iter().chain(both_versions);
    for (argv, added, known) in commands.chain(biome) {
        let answer = ("a line of the tool\n", "a warning of the tool\n", 1);
        let tools = logged(argv[0], added, known, answer);
        for (surface, run) in [
            ("explicit", tools.skim_env(&argv, &PASSTHROUGH)),
            ("wrapper", tools.wrapper(&argv, &PASSTHROUGH)),
        ] {
            assert_eq!(outcome(&run), answer, "{surface} {argv:?}");
        }
        assert_eq!(starts(&tools), [argv[1..].join(" "), argv[1..].join(" ")]);
    }
}

/// The test runners, and one linter. Each byte stays, also one that is not UTF-8.
/// `skim playwright` and `skim cypress` are the forms that the hook writes for
/// `playwright test` and `cypress run`.
#[test]
fn passthrough_without_a_path_gives_each_byte_of_the_typed_command() {
    let script = "#!/bin/sh\nprintf 'args: %s\\n%s %s\\n\\377no line end' \
                  \"$*\" \"$CARGO_TERM_COLOR\" \"$DOTNET_CLI_UI_LANGUAGE\"\n\
                  printf 'a warning \\377' >&2\nexit 3\n";
    // The settings of the user stay too.
    let envs = [
        PASSTHROUGH[0],
        ("CARGO_TERM_COLOR", "always"),
        ("DOTNET_CLI_UI_LANGUAGE", "de"),
    ];
    for (argv, typed) in [
        (&["cargo", "test"][..], "test"),
        (&["cargo", "nextest", "run"], "nextest run"),
        (&["go", "test"], "test"),
        (&["pytest"], ""),
        (&["vitest", "run"], "run"),
        (&["jest"], ""),
        (&["playwright", "test"], "test"),
        (&["cypress", "run"], "run"),
        (&["dotnet", "test"], "test"),
        (&["swift", "test"], "test"),
        (&["mypy"], ""),
    ] {
        let tools = Tools::new();
        common::write_stub_script(tools.0.path(), argv[0], script);
        let check = |form: &str, run: std::process::Output| {
            let start = format!("args: {typed}\nalways de\n");
            let shown = (&*run.stdout, &*run.stderr, run.status.code());
            let stdout = [start.as_bytes(), b"\xffno line end"].concat();
            assert_eq!(
                shown,
                (&*stdout, &b"a warning \xff"[..], Some(3)),
                "{form}: {argv:?}"
            );
        };
        let explicit = |argv: &[&str]| common::run_bounded(tools.skim_command(argv, &envs));

        check("explicit", explicit(argv));
        check("wrapper", tools.wrapper_output(argv, &envs));
        if matches!(argv[0], "playwright" | "cypress") {
            check("hook", explicit(&argv[..1]));
        }
    }
}

/// A node tool that is not on PATH starts from the project, or through npx. No other tool
/// is on this PATH, so an `npx` of the host can not start.
#[test]
fn passthrough_without_a_path_finds_a_node_tool_of_the_project() {
    let script = "#!/bin/sh\nprintf '%s\\377' \"$*\"\nexit 3\n";
    let tools = Tools::new();
    let envs = [PASSTHROUGH[0], ("PATH", tools.0.path().to_str().unwrap())];
    let local = tools.0.path().join("node_modules/.bin");
    std::fs::create_dir_all(&local).unwrap();
    let run = || {
        let run = common::run_bounded(tools.skim_command(&["vitest", "run"], &envs));
        (run.stdout, run.status.code())
    };

    let missing = common::run_bounded(tools.skim_command(&["vitest", "run"], &envs));
    assert_eq!(missing.status.code(), Some(1));
    let error = String::from_utf8(missing.stderr).unwrap();
    assert!(error.contains("vitest") && error.contains("npm install -D vitest"));

    common::write_stub_script(tools.0.path(), "npx", script);
    assert_eq!(run(), (b"--no-install vitest run\xff".to_vec(), Some(3)));

    common::write_stub_script(&local, "vitest", script);
    assert_eq!(run(), (b"run\xff".to_vec(), Some(3)));
}

/// skim keeps at most 64 MiB of a run that it compresses. This run is not one.
#[test]
fn passthrough_without_a_path_has_no_size_limit() {
    const SIZE: usize = 64 * 1024 * 1024 + 1;
    for argv in [["cargo", "test"], ["vitest", "run"]] {
        let tools = Tools::new();
        let script = format!("#!/bin/sh\nhead -c {SIZE} /dev/zero\nexit 3\n");
        common::write_stub_script(tools.0.path(), argv[0], &script);

        let mut cmd = tools.skim_command(&argv, &PASSTHROUGH);
        let run = cmd.stdin(std::process::Stdio::null()).output().unwrap();

        let stderr = String::from_utf8(run.stderr).unwrap();
        assert_eq!((run.stdout.len(), &*stderr), (SIZE, ""), "{argv:?}");
        assert_eq!(run.status.code(), Some(3), "{argv:?}");
    }
}

/// A query does not wait for the end of a silent pipe.
#[test]
fn passthrough_with_a_silent_pipe_starts_the_typed_command() {
    let tools = logged(
        "tree",
        "*",
        ("|-- a\n", "", 0),
        ("\u{251c}\u{2500} a\n", "", 0),
    );
    let run = tools.skim_with_stdin(&["tree"], &PASSTHROUGH, std::process::Stdio::piped());
    assert_eq!(
        (run.stdout.as_str(), run.code),
        ("\u{251c}\u{2500} a\n", Some(0))
    );
    assert_eq!(starts(&tools), [""]);
}

/// The subcommands of biome that have a parser. A command with one of them and no path can
/// have piped text.
const BIOME_WORDS: [&str; 4] = ["check", "ci", "format", "lint"];

#[test]
fn passthrough_gives_piped_text_back_and_starts_no_tool() {
    let biome = BIOME_WORDS.map(|word| vec!["biome", word]);
    let others = [vec!["golangci-lint", "run"], vec!["mypy"], vec!["biome"]];
    for argv in others.iter().chain(&biome) {
        let tools = logged(argv[0], "*", ("", "", 1), ("", "", 1));
        let pipe = tools.0.path().join("pipe");
        std::fs::write(&pipe, "a.py:1: error: x  [misc]").unwrap();
        let stdin = std::fs::File::open(&pipe).unwrap();
        let run = tools.skim_with_stdin(argv, &PASSTHROUGH, stdin);
        assert_eq!(outcome(&run), ("a.py:1: error: x  [misc]", "", 0));
        assert!(starts(&tools).is_empty(), "{argv:?}");
    }
}

/// The line in the view of piped text names `SKIM_PASSTHROUGH=1`, so that command must give
/// the text back. An install must not start. Without piped text, the typed command starts.
#[test]
fn passthrough_gives_piped_text_of_a_subcommand_back_and_starts_no_tool() {
    for (tool, words) in [
        ("npm", "install i ci audit outdated ls list test t"),
        ("pnpm", "install i audit outdated"),
        ("pip", "install check list"),
        ("yarn", "install add remove i audit outdated"),
        ("ruff", "check format"),
        ("dprint", "check fmt"),
    ] {
        for word in words.split(' ') {
            let tools = logged(tool, "*", ("typed\n", "", 0), ("typed\n", "", 0));
            let pipe = tools.0.path().join("pipe");
            for (text, shown, started) in [("a line\n", "a line\n", false), ("", "typed\n", true)] {
                std::fs::write(&pipe, text).unwrap();
                let stdin = std::fs::File::open(&pipe).unwrap();
                let run = tools.skim_with_stdin(&[tool, word], &PASSTHROUGH, stdin);
                assert_eq!(outcome(&run), (shown, "", 0), "{tool} {word}");
                let starts = starts(&tools);
                assert_eq!(!starts.is_empty(), started, "{tool} {word}: {starts:?}");
                assert!(starts.iter().all(|args| args.trim() == word), "{starts:?}");
            }
        }
    }
}

// ============================================================================
// biome and oxlint: the JSON report of the current versions
// ============================================================================

const BIOME_VIEW: &str = "biome 4 errors, 1 warnings\n \
    assist/source/organizeImports (1 error):\n  src/app.ts:1\n \
    format (1 error):\n  src/name.ts:0\n \
    lint/style/useTemplate (1 info):\n  src/list.ts:3\n \
    lint/suspicious/noDebugger (1 error):\n  src/list.ts:2\n \
    lint/suspicious/noDoubleEquals (1 error):\n  src/app.ts:5\n \
    lint/suspicious/noExplicitAny (1 warning):\n  src/list.ts:1\n";

/// The report is a test snapshot in the oxlint repository at tag `oxlint_v1.94.0`:
/// `apps/oxlint/src/snapshots/fixtures__cli__output_formatter_diagnostic_--format=json test.js@oxlint.snap`.
const OXLINT_VIEW: &str = "oxlint 1 errors, 2 warnings\n \
    eslint(no-debugger) (1 error):\n  test.js:5\n \
    eslint(no-unused-vars) (2 warnings):\n  test.js:1\n  test.js:1\n";

/// The line that biome prints only because skim asked for JSON is the first one here.
fn without_first_line(text: &str) -> &str {
    text.split_once('\n').unwrap().1
}

/// Recorded runs of biome 2.4.4 and 2.6.9 on the same files, and of oxlint.
#[test]
fn a_failed_run_of_biome_or_oxlint_gets_a_summary_with_file_line_and_rule() {
    let biome = |version: &str| {
        let [json, error] =
            ["json", "json.stderr"].map(|kind| read(&format!("biome_{version}_fail.{kind}")));
        assert!(error.lines().next().unwrap().contains("experimental"));
        (json, error)
    };
    let (new, old) = (biome("2_6"), biome("2_4"));
    let plain = ("", &*read("biome_2_6_fail.stderr"));
    let check = without_first_line(&new.1);
    assert_eq!(check, without_first_line(&old.1));
    let oxlint = (read("oxlint_1_94_fail.json"), String::new());
    let oxlint_plain = read("oxlint_1_94_fail.stdout");
    for (argv, report, plain, view, error) in [
        (["biome", "check", "src"], &new, plain, BIOME_VIEW, check),
        (["biome", "lint", "src"], &new, plain, BIOME_VIEW, check),
        (["biome", "check", "src"], &old, plain, BIOME_VIEW, check),
        (
            ["oxlint", "--threads=1", "test.js"],
            &oxlint,
            (&*oxlint_plain, ""),
            OXLINT_VIEW,
            "",
        ),
    ] {
        let tools = Tools::new();
        tools.stub(argv[0], "*json*", (&report.0, &report.1), plain, 1);

        let run = tools.skim(&argv);

        assert_eq!(run.code, Some(1), "{argv:?}");
        assert_eq!(run.stdout, view, "{argv:?}");
        let hint = format!("[skim] compressed output (exit 1). {HINT}{error}");
        assert_eq!(run.stderr, hint, "{argv:?}");
        assert_not_longer(&run, &tools.plain(&argv));
    }
}

/// A part of the report that skim does not know can hold the cause.
#[test]
fn a_failed_run_of_biome_or_oxlint_with_an_unknown_part_shows_the_json_report() {
    let biome = read("biome_2_6_fail.json");
    let oxlint = read("oxlint_1_94_fail.json");
    let mut cases = Vec::new();
    for (tool, report, part, unknown) in [
        (
            "biome",
            &biome,
            "\"command\"",
            "\"crash\":\"m\",\"command\"",
        ),
        ("biome", &biome, "\"matches\"", "\"crashes\":1,\"matches\""),
        (
            "biome",
            &biome,
            "\"advices\"",
            "\"cause\":\"m\",\"advices\"",
        ),
        ("oxlint", &oxlint, "\"help\"", "\"cause\": \"m\",\"help\""),
        (
            "oxlint",
            &oxlint,
            "\"number_of_files\"",
            "\"crash\": \"m\",\"number_of_files\"",
        ),
    ] {
        assert!(report.contains(part), "{tool}: {part}");
        cases.push((tool, report.replacen(part, unknown, 1)));
    }
    for (tool, report) in cases {
        let tools = Tools::new();
        tools.stub(tool, "*json*", (&report, ""), ("", ""), 1);

        let run = tools.skim(&[tool, if tool == "biome" { "check" } else { "src" }]);

        assert_eq!(run.code, Some(1), "{tool}");
        assert_eq!(run.all(), report, "{tool}");
    }
}

/// biome says on stderr why it failed without a finding. Its report has only zeros.
#[test]
fn a_biome_run_without_files_shows_the_reason_and_no_report() {
    let tools = Tools::new();
    let (json, error) = (
        read("biome_2_6_none.json"),
        read("biome_2_6_none.json.stderr"),
    );
    let plain = read("biome_2_6_none.stderr");
    tools.stub("biome", "*json*", (&json, &error), ("", &plain), 1);

    let run = tools.skim(&["biome", "check", "src"]);

    assert_eq!(run.code, Some(1));
    assert!(error.contains("No files were processed"));
    assert_eq!(
        (run.stdout.as_str(), run.stderr.as_str()),
        ("", without_first_line(&error))
    );
    assert_not_longer(&run, &tools.plain(&["biome", "check", "src"]));

    // The data for `--json` says it too.
    let run = tools.skim(&["biome", "check", "src", "--json"]);
    let view: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!((&view["no_files"], run.code), (&true.into(), Some(1)));
}

/// Recorded runs of biome 2.6.9. `--no-errors-on-unmatched` gives exit code 0 and no reason.
#[test]
fn a_biome_run_that_checked_no_file_says_so_and_keeps_its_exit_code() {
    let json = read("biome_2_6_none.json");
    let error = read("biome_2_6_none.json.stderr");
    let note = format!("{}\n", error.lines().next().unwrap());
    let plain = "Checked 0 files in 597\u{b5}s. No fixes applied.\n";
    let own_line = "biome: no files checked\n";
    // The second run failed without a reason.
    for code in [0, 1] {
        let tools = Tools::new();
        tools.stub("biome", "*json*", (&json, &note), ("", plain), code);
        let argv = ["biome", "check", "--no-errors-on-unmatched", "src"];

        let run = tools.skim(&argv);
        assert_eq!(outcome(&run), (own_line, "", code));
        assert_not_longer(&run, &tools.plain(&argv));

        let run = tools.skim(&["biome", "check", "src", "--json"]);
        let view: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
        assert_eq!((&view["no_files"], run.code), (&true.into(), Some(code)));
    }
}

/// The count of fixed files stays in a short report on either stream.
#[test]
fn short_biome_format_reports_stay_raw() {
    let warning = "biome.json:1:11 deserialize  DEPRECATED  \u{2501}\u{2501}\n\n  \
                   ! The property experimentalScannerIgnores is deprecated.\n\n\
                   Formatted 1 file in 1169\u{b5}s. Fixed 1 file.\n";
    let checked = "Checked 1 file in 921\u{b5}s. No fixes applied.\n";
    for text in [
        "Formatted 2 files in 914\u{b5}s. Fixed 2 files.\n",
        "Formatted 3 files in 1s. Fixed 1 file.\n",
        "Formatted 1 file in 825\u{b5}s. No fixes applied.\n",
    ] {
        for tool in [(text, ""), ("", text)] {
            assert_shows(&["biome", "format", "--write", "src"], tool, tool);
        }
    }
    for (option, text, view) in [
        (
            "--write",
            "Formatted 0 files in 597\u{b5}s. No fixes applied.\n",
            "biome: no files checked\n",
        ),
        // A line that the summary does not tell.
        ("--write", warning, warning),
        ("--colors=off", checked, checked),
    ] {
        for tool in [(text, ""), ("", text)] {
            assert_shows(&["biome", "format", option, "src"], tool, (view, ""));
        }
    }
}

#[test]
fn the_json_view_of_biome_format_has_the_number_of_fixed_files() {
    let tools = Tools::new();
    let text = "Formatted 3 files in 914\u{b5}s. Fixed 2 files.\n";
    tools.stub("biome", "*", ("", text), ("", text), 0);

    let run = tools.skim(&["biome", "format", "--write", "src", "--json"]);

    let view: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(view["files_formatted"], 3);
    assert_eq!(view["notes"], serde_json::json!(["changed files: 2"]));
}

/// Piped text has no exit code. Recorded from biome 2.6.9: one file is not formatted, and
/// one does not parse.
#[test]
fn piped_text_of_a_failed_biome_format_is_no_success() {
    let text = "src/c.js:1:7 parse \u{2501}\u{2501}\n\n  \
                \u{d7} Expected an identifier, an array pattern, or an object pattern but instead \
                found '='.\n\nFormatted 3 files in 1009\u{b5}s. Fixed 1 file.\nFound 3 errors.\n\
                format \u{2501}\u{2501}\n\n  \
                \u{d7} Some errors were emitted while running checks.\n\n";
    let run = common::skim_sandboxed(TempDir::new().unwrap().path())
        .args(["biome", "format"])
        .write_stdin(text)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(run.stdout).unwrap(), text);
    assert_eq!(run.status.code(), Some(1));
}

/// Recorded runs with exit code 0. A warning or a note is not a failure.
#[test]
fn a_biome_run_that_passes_shows_its_warnings_and_no_json() {
    let report = |counts: &str, diagnostics: &str| {
        format!(
            r#"{{"summary":{{"changed":0,"unchanged":1,"matches":0,"duration":1692792,{counts},"skipped":0,"suggestedFixesSkipped":0,"diagnosticsNotPrinted":0,"scannerDuration":264500}},"diagnostics":[{diagnostics}],"command":"check"}}"#
        )
    };
    let place = r#""location":{"path":"src/a.ts","start":{"line":2,"column":8},"end":{"line":2,"column":14}},"advices":[]}"#;
    let warning = format!(
        r#"{{"severity":"warning","message":"This variable unused is unused.","category":"lint/correctness/noUnusedVariables",{place}"#
    );
    let info = format!(
        r#"{{"severity":"info","message":"Template literals are preferred over string concatenation.","category":"lint/style/useTemplate",{place}"#
    );
    let unused = format!(
        r#"{{"severity":"warning","message":"Suppression comment has no effect. Remove the suppression or make sure you are suppressing the correct rule.","category":"suppressions/unused",{place}"#
    );
    let note = "The `json` and `json-pretty` reporters are experimental and may change in patch releases.\n";
    let argv = &["biome", "check", "src"][..];
    for (report, view) in [
        (
            report(r#""errors":0,"warnings":0,"infos":0"#, ""),
            "biome OK 0 issues\n",
        ),
        (
            report(r#""errors":0,"warnings":1,"infos":0"#, &warning),
            "biome 0 errors, 1 warnings\n lint/correctness/noUnusedVariables (1 warning):\n  src/a.ts:2\n",
        ),
        (
            report(r#""errors":0,"warnings":0,"infos":1"#, &info),
            "biome 0 errors, 0 warnings\n lint/style/useTemplate (1 info):\n  src/a.ts:2\n",
        ),
        (
            report(r#""errors":0,"warnings":1,"infos":0"#, &unused),
            "biome 0 errors, 1 warnings\n suppressions/unused (1 warning):\n  src/a.ts:2\n",
        ),
    ] {
        assert_shows(
            argv,
            (&report, note),
            (
                view,
                if view == "biome OK 0 issues\n" {
                    ""
                } else {
                    common::PASSED_VIEW_NOTICE
                },
            ),
        );
    }

    // biome skipped this file, and only the message tells why. So the JSON report shows.
    let too_large = report(
        r#""errors":0,"warnings":1,"infos":0"#,
        r#"{"severity":"warning","message":"The size of the file is 1.6 MiB, which exceeds the configured maximum of 1.0 MiB for this project.","category":"check","location":{"path":"src/a.ts","start":{"line":0,"column":0},"end":{"line":0,"column":0}},"advices":[]}"#,
    );
    assert_shows(argv, (&too_large, note), (&too_large, ""));

    let deprecated = "biome.json:1:14 deserialize  DEPRECATED  \u{2501}\u{2501}\n\n  \
                      ! The property experimentalScannerIgnores is deprecated.\n  \n";
    assert_shows(
        argv,
        (
            &report(r#""errors":0,"warnings":0,"infos":0"#, ""),
            &format!("{deprecated}\n{note}"),
        ),
        ("biome OK 0 issues\n", &format!("{deprecated}\n")),
    );
}

/// biome marks a warning with `!`. It shows on each surface, and so does the same line of
/// another tool.
#[test]
fn a_line_with_the_warning_mark_of_biome_shows() {
    let line = "  ! The property experimentalScannerIgnores is deprecated.\n";
    let clean = r#"{"summary":{"changed":0,"unchanged":1,"matches":0,"duration":1692792,"errors":0,"warnings":0,"infos":0,"skipped":0,"suggestedFixesSkipped":0,"diagnosticsNotPrinted":0,"scannerDuration":264500},"diagnostics":[],"command":"check"}"#;
    let on_path = Tools::new();
    on_path.stub("biome", "*", (clean, line), (clean, line), 0);
    // The project has its own copy, and this npx gives the answer of it.
    let in_project = Tools::new();
    in_project.stub("npx", "*", (clean, line), (clean, line), 0);
    let bin = in_project.0.path().join("node_modules/.bin");
    std::fs::create_dir_all(&bin).unwrap();
    common::write_stub_script(&bin, "biome", "#!/bin/sh\nexit 1\n");
    for run in [
        on_path.skim(&["biome", "check", "src"]),
        on_path.wrapper(&["biome", "check", "src"], &[]),
        in_project.skim(&["biome", "check", "--via-npx", "src"]),
    ] {
        assert_eq!(run.stdout, "biome OK 0 issues\n", "{}", run.stderr);
        assert_eq!(run.stderr, line);
        assert_eq!(run.code, Some(0));
    }

    let eslint = "  ! 3 plugins loaded\n";
    assert_shows(
        &["eslint", "--format", "json", "."],
        (&eslint_clean_files(), eslint),
        (
            "eslint OK 0 issues\n",
            &format!("{}{eslint}", common::PASSED_VIEW_NOTICE),
        ),
    );
}

#[test]
fn an_oxlint_run_that_passes_shows_its_warnings_and_no_json() {
    let report = |diagnostics: &str| {
        format!(
            "{{ \"diagnostics\": [{diagnostics}],\n              \"number_of_files\": 1,\n              \
             \"number_of_rules\": null,\n              \"threads_count\": 1,\n              \
             \"start_time\": 0.019\n            }}\n"
        )
    };
    // oxlint 1.0 also has the empty lists `causes` and `related`.
    let warning = r#"{"message": "Function 'foo' is declared but never used.","code": "eslint(no-unused-vars)","severity": "warning","causes": [],"url": "https://oxc.rs/docs/guide/usage/linter/rules/eslint/no-unused-vars.html","help": "Consider removing this declaration.","filename": "test.js","labels": [{"label": "'foo' is declared here","span": {"offset": 9,"length": 3,"line": 1,"column": 10}}],"related": []}"#;
    // This finding has no rule, so the JSON report shows.
    let unused = r#"{"message": "Unused eslint-disable directive (no problems were reported).","severity": "warning","filename": "disable-directive.js","labels": [{"span": {"offset": 231,"length": 39,"line": 9,"column": 1}}]}"#;
    let no_rule = report(unused);
    for (report, view) in [
        (report(""), "oxlint OK 0 issues\n"),
        (
            report(warning),
            "oxlint 0 errors, 1 warnings\n eslint(no-unused-vars) (1 warning):\n  test.js:1\n",
        ),
        (no_rule.clone(), no_rule.as_str()),
    ] {
        assert_shows(
            &["oxlint", "test.js"],
            (&report, ""),
            (
                view,
                if view.starts_with("oxlint 0 errors") {
                    common::PASSED_VIEW_NOTICE
                } else {
                    ""
                },
            ),
        );
    }
}

/// What `handle_no_files_found` in `apps/oxlint/src/lint.rs` prints at the tag
/// `oxlint_v1.94.0`: a line and the report with exit code 1, and only the report with exit
/// code 0 for `--no-error-on-unmatched-pattern`. oxlint 1.0 and 1.30 always give only the
/// report, with exit code 0.
#[test]
fn an_oxlint_run_that_checked_no_file_says_so_and_keeps_its_exit_code() {
    let report = "{ \"diagnostics\": [],\n              \"number_of_files\": 0,\n              \
                  \"number_of_rules\": 107,\n              \"threads_count\": 8,\n              \
                  \"start_time\": 0.003\n            }\n            ";
    let end = "Finished in 3ms on 0 files with 107 rules using 8 threads.\n";
    let line = "No files found to lint. Please check your paths and ignore patterns.\n";
    let own_line = "oxlint: no files checked\n";
    for (option, line, code, view) in [
        ("--threads=8", line, 1, line),
        ("--no-error-on-unmatched-pattern", "", 0, own_line),
        // A failed run without the line of oxlint.
        ("--threads=8", "", 1, own_line),
    ] {
        let tools = Tools::new();
        let [json, plain] = [report, end].map(|text| format!("{line}{text}"));
        tools.stub("oxlint", "*json*", (&json, ""), (&plain, ""), code);
        let argv = ["oxlint", option, "src"];

        let run = tools.skim(&argv);
        assert_eq!(outcome(&run), (view, "", code));
        assert_not_longer(&run, &tools.plain(&argv));

        let run = tools.skim(&["oxlint", option, "src", "--json"]);
        let view: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
        assert_eq!((&view["no_files"], run.code), (&true.into(), Some(code)));
    }
}

/// With `--write`, `changed` and `suggestedFixesSkipped` can be above 0. The plain text of
/// both is the one of `crates/biome_cli/src/reporter/terminal.rs` in biome 2.6.9. The run
/// changes files, so skim starts biome one time.
#[test]
fn a_biome_run_that_writes_names_the_changed_files_and_the_skipped_fixes() {
    let biome = &LINTERS[3];
    let argv = ["biome", "check", "--write", "src"];
    let clean = "biome OK 0 issues\n";
    let list = format!("{LONG_PATH}\n 3:8 error: {} [", biome.message);
    let both = "changed files: 3\nskipped suggested fixes: 2\n";
    for (count, changed, skipped, view, numbers) in [
        (0, 1, 0, clean, "changed files: 1\n"),
        (0, 0, 1, clean, "skipped suggested fixes: 1\n"),
        (3, 3, 2, &list, both),
        (3, 0, 0, &list, ""),
        (30, 3, 2, "biome 30 errors, 0 warnings\n", both),
    ] {
        let answer = (biome.answer)(&findings(biome, count, count == 3, false, LONG_PATH));
        let report = answer
            .json
            .0
            .replace("\"changed\":0", &format!("\"changed\":{changed}"))
            .replace("Skipped\":0", &format!("Skipped\":{skipped}"));
        let mut plain = answer.plain.1.replace("Checked 0 files", "Checked 1 file");
        if changed > 0 {
            let fixed = format!("Fixed {}.", plural(changed, "file"));
            plain = plain.replace("No fixes applied.", &fixed);
        }
        if skipped > 0 {
            plain = format!(
                "Skipped {skipped} suggested fixes.\nIf you wish to apply the suggested (unsafe) \
                 fixes, use the command biome check --write --unsafe\n\n{plain}"
            );
        }
        let (note, mut error) = answer.json.1.split_once('\n').unwrap();
        let mut hint = format!("[skim] compressed output (exit 1). {HINT}");
        if count == 0 {
            // Only a failed run prints these lines.
            plain.truncate(plain.find("\nFound 0 errors.").unwrap() + 1);
            (error, hint) = ("", String::new());
        }
        let code = i32::from(count > 0);
        let json = (&*report, &*format!("{note}\n{error}"), code);
        let tools = logged("biome", "*json*", json, ("", &plain, code));

        let run = tools.skim(&argv);

        assert_eq!(starts(&tools), ["check --write src --reporter=json"]);
        assert_eq!(
            (run.code, &*run.stderr),
            (Some(code), &*format!("{hint}{error}"))
        );
        assert!(run.stdout.starts_with(view), "{}", run.stdout);
        assert!(run.stdout.ends_with(numbers), "{}", run.stdout);
        let named = ["changed files", "skipped suggested"].map(|name| run.stdout.contains(name));
        assert_eq!(named, [changed > 0, skipped > 0], "{}", run.stdout);
        if count == 0 {
            assert_eq!(
                run.stdout.len(),
                view.len() + numbers.len(),
                "{}",
                run.stdout
            );
        }
        assert_not_longer(&run, &tools.plain(&argv));

        // The view for a program has the same facts.
        let run = tools.skim(&["biome", "check", "--write", "src", "--json"]);
        let view: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
        let notes = view["notes"].as_array().into_iter().flatten();
        let notes: String = notes
            .map(|note| format!("{}\n", note.as_str().unwrap()))
            .collect();
        assert_eq!(notes, numbers);
    }

    // biome fails for another reason, and only the report has the numbers.
    let answer = (biome.answer)(&[]);
    let report = answer.json.0.replace("\"changed\":0", "\"changed\":3");
    let tools = logged("biome", "*json*", (&report, "a reason\n", 1), ("", "", 1));
    assert_eq!(outcome(&tools.skim(&argv)), (&*report, "a reason\n", 1));
}

/// The caller asked for JSON, so the line of biome about it stays.
#[test]
fn the_note_about_the_json_reporter_stays_for_a_caller_who_asked_for_json() {
    let tools = Tools::new();
    let (json, error) = (
        read("biome_2_6_fail.json"),
        read("biome_2_6_fail.json.stderr"),
    );
    tools.stub("biome", "*json*", (&json, &error), ("", ""), 1);

    let run = tools.skim(&["biome", "check", "--reporter=json", "src"]);

    assert_eq!(run.code, Some(1));
    assert!(run.stderr.ends_with(&error), "{}", run.stderr);
}

// ============================================================================
// Failed runs of the linters: a summary, a list, or the text of the tool
// ============================================================================

/// One finding. The functions below make the report of each linter from it.
struct Finding {
    file: String,
    line: usize,
    rule: String,
    message: String,
    severity: &'static str,
}

/// What a linter prints for some findings, each as (stdout, stderr).
struct Answer {
    json: (String, String),
    plain: (String, String),
}

struct Linter {
    argv: [&'static str; 2],
    /// The name of the rule with this number.
    rule: fn(usize) -> String,
    message: &'static str,
    /// The place and the severity in the list.
    label: fn(&Finding) -> String,
    /// The lines below a finding in the list.
    source: &'static str,
    /// Whether the list has each fact that the plain text gives for a finding.
    hides_nothing: bool,
    answer: fn(&[Finding]) -> Answer,
}

const LINTERS: [Linter; 5] = [
    Linter {
        argv: ["eslint", "src"],
        rule: |n| format!("no-rule-{n}"),
        message: "'total' is assigned a value but never used.",
        label: |f| format!("{}:5 {}", f.line, f.severity),
        source: "",
        hides_nothing: true,
        answer: |findings| eslint_answer(findings, false),
    },
    Linter {
        argv: ["mypy", "app"],
        rule: |n| format!("code-{n}"),
        message: "Incompatible return value type (got \"str\", expected \"int\")",
        label: |f| format!("{} {}", f.line, f.severity),
        source: "",
        hides_nothing: true,
        answer: mypy_answer,
    },
    Linter {
        argv: ["golangci-lint", "run"],
        rule: |n| format!("linter{n}"),
        message: "Error return value of `os.Remove` is not checked",
        label: |f| format!("{}:2", f.line),
        source: "  \tos.Remove(path)\n",
        hides_nothing: true,
        answer: |findings| golangci_answer(findings, "", 2, &["\tos.Remove(path)"]),
    },
    Linter {
        argv: ["biome", "check"],
        rule: |n| format!("lint/suspicious/noRule{n}"),
        message: "Using == may be unsafe if you are relying on type coercion.",
        label: |f| format!("{}:8 {}", f.line, f.severity),
        source: "",
        hides_nothing: false,
        answer: |findings| biome_answer(findings, usize::MAX),
    },
    Linter {
        argv: ["oxlint", "src"],
        rule: |n| format!("eslint(no-rule-{n})"),
        message: "`debugger` statement is not allowed",
        label: |f| format!("{}:1 {}", f.line, f.severity),
        source: "",
        hides_nothing: false,
        answer: oxlint_answer,
    },
];

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

fn files_of(findings: &[Finding]) -> impl Iterator<Item = &[Finding]> {
    findings.chunk_by(|a, b| a.file == b.file)
}

/// The JSON report of ESLint 9, and its default text: `stylish.js` with `text-table`.
fn eslint_answer(findings: &[Finding], fixable: bool) -> Answer {
    let mut report = Vec::new();
    let mut plain = String::from("\n");
    for file in files_of(findings) {
        let messages: Vec<_> = file
            .iter()
            .map(|f| {
                serde_json::json!({
                    "ruleId": f.rule, "severity": if f.severity == "error" { 2 } else { 1 },
                    "message": f.message, "line": f.line, "column": 5, "endLine": f.line,
                    "endColumn": 10, "nodeType": "Identifier", "messageId": "unexpected",
                })
            })
            .collect();
        let errors = file.iter().filter(|f| f.severity == "error").count();
        let warnings = file.len() - errors;
        report.push(serde_json::json!({
            "filePath": file[0].file, "messages": messages, "suppressedMessages": [],
            "errorCount": errors, "fatalErrorCount": 0, "warningCount": warnings,
            "fixableErrorCount": if fixable { errors } else { 0 },
            "fixableWarningCount": if fixable { warnings } else { 0 },
            "source": "const total = 1;\n", "usedDeprecatedRules": [],
        }));
        let line_width = file.iter().map(|f| f.line.to_string().len()).max().unwrap();
        let kind_width = file.iter().map(|f| f.severity.len()).max().unwrap();
        plain += &format!("{}\n", file[0].file);
        for f in file {
            let message = f.message.trim_end_matches('.');
            plain += &format!(
                "  {:>line_width$}:5  {:<kind_width$}  {message}  {}\n",
                f.line, f.severity, f.rule
            );
        }
        plain += "\n";
    }
    let errors = findings.iter().filter(|f| f.severity == "error").count();
    let (errors, warnings) = (
        plural(errors, "error"),
        plural(findings.len() - errors, "warning"),
    );
    plain += &format!(
        "\u{2716} {} ({errors}, {warnings})\n",
        plural(findings.len(), "problem")
    );
    if fixable {
        plain +=
            &format!("  {errors} and {warnings} potentially fixable with the `--fix` option.\n");
    }
    Answer {
        json: (serde_json::to_string(&report).unwrap(), String::new()),
        plain: (format!("{plain}\n"), String::new()),
    }
}

fn mypy_answer(findings: &[Finding]) -> Answer {
    let (mut json, mut plain) = (String::new(), String::new());
    for f in findings {
        let entry = serde_json::json!({
            "file": f.file, "line": f.line, "column": 11, "end_line": f.line, "end_column": 15,
            "message": f.message, "hint": null, "code": f.rule, "severity": f.severity,
        });
        json += &format!("{entry}\n");
        plain += &format!(
            "{}:{}: {}: {}  [{}]\n",
            f.file, f.line, f.severity, f.message, f.rule
        );
    }
    let files = files_of(findings).count();
    plain += &format!(
        "Found {} in {} (checked {})\n",
        plural(findings.len(), "error"),
        plural(files, "file"),
        plural(files, "source file")
    );
    Answer {
        json: (json, String::new()),
        plain: (plain, String::new()),
    }
}

/// golangci-lint 1: `pkg/printers/text.go`. It marks the column below one source line.
fn golangci_answer(findings: &[Finding], severity: &str, column: usize, source: &[&str]) -> Answer {
    let mut issues = Vec::new();
    let mut plain = String::new();
    for f in findings {
        issues.push(serde_json::json!({
            "FromLinter": f.rule, "Text": f.message, "Severity": severity, "SourceLines": source,
            "Pos": {"Filename": f.file, "Offset": 310, "Line": f.line, "Column": column},
            "ExpectNoLint": false, "ExpectedNoLintLinter": "",
        }));
        let place = match column {
            0 => format!("{}:{}", f.file, f.line),
            _ => format!("{}:{}:{column}", f.file, f.line),
        };
        plain += &format!("{place}: {} ({})\n", f.message, f.rule);
        for line in source {
            plain += &format!("{line}\n");
        }
        if source.len() == 1 && column > 0 {
            let blank = |c| if c == '\t' { '\t' } else { ' ' };
            let before: String = source[0].chars().take(column - 1).map(blank).collect();
            plain += &format!("{before}^\n");
        }
    }
    let report = serde_json::json!({"Issues": issues, "Report": {"Linters": []}});
    Answer {
        json: (format!("{report}\n"), String::new()),
        plain: (plain, String::new()),
    }
}

/// biome 2.6 with the text around the finding `noDoubleEquals` of the recorded run. It
/// prints at most `limit` findings and counts the others.
fn biome_answer(findings: &[Finding], limit: usize) -> Answer {
    let shown = &findings[..findings.len().min(limit)];
    let hidden = findings.len() - shown.len();
    let recorded = read("biome_2_6_fail.stderr");
    let block = recorded.split("noDoubleEquals").nth(1).unwrap();
    let (_, block) = block.split_once('\n').unwrap();
    let (block, _) = block.split_once("src/list.ts").unwrap();
    let mut plain = String::new();
    let mut diagnostics = Vec::new();
    for f in shown {
        let title = format!("{}:{}:8 {} ", f.file, f.line, f.rule);
        let fill = 100_usize.saturating_sub(title.len());
        plain += &format!("{title}{}\n{block}", "\u{2501}".repeat(fill));
        diagnostics.push(serde_json::json!({
            "severity": f.severity, "message": f.message, "category": f.rule,
            "location": {"path": f.file, "start": {"line": f.line, "column": 8},
                         "end": {"line": f.line, "column": 10}},
            "advices": [],
        }));
    }
    if hidden > 0 {
        plain += &format!(
            "The number of diagnostics exceeds the limit allowed. Use --max-diagnostics to \
             increase it.\nDiagnostics not shown: {hidden}.\n"
        );
    }
    let files = files_of(findings).count();
    let error = read("biome_2_6_fail.json.stderr");
    plain += &format!(
        "Checked {} in 1835\u{b5}s. No fixes applied.\nFound {}.\n{}",
        plural(files, "file"),
        plural(findings.len(), "error"),
        without_first_line(&error)
    );
    let report = serde_json::json!({
        "summary": {
            "changed": 0, "unchanged": files, "matches": 0, "duration": 1636875,
            "errors": findings.len(), "warnings": 0, "infos": 0, "skipped": 0,
            "suggestedFixesSkipped": 0, "diagnosticsNotPrinted": hidden, "scannerDuration": 314750,
        },
        "diagnostics": diagnostics, "command": "check",
    });
    Answer {
        json: (report.to_string(), error),
        plain: (String::new(), plain),
    }
}

/// oxlint 1.94 with the text around the finding `no-debugger` of the snapshot.
fn oxlint_answer(findings: &[Finding]) -> Answer {
    let mut diagnostics = Vec::new();
    let mut plain = String::new();
    for f in findings {
        let page = f.rule.replace('(', "/").replace(')', ".html");
        let page = format!("https://oxc.rs/docs/guide/usage/linter/rules/{page}");
        diagnostics.push(serde_json::json!({
            "message": f.message, "code": f.rule, "severity": f.severity, "url": page,
            "help": "Remove the debugger statement", "filename": f.file,
            "labels": [{"span": {"offset": 38, "length": 9, "line": f.line, "column": 1}}],
        }));
        plain += &format!(
            "\n  x {}: {}\n   ,-[{}:{}:1]\n {} | debugger;\n   : ^^^^^^^^^\n   `----\n  \
             help: Remove the debugger statement\n",
            f.rule, f.message, f.file, f.line, f.line
        );
    }
    let files = files_of(findings).count();
    plain += &format!(
        "\nFound 0 warnings and {}.\nFinished in 3ms on {} with 2 rules using 1 threads.\n",
        plural(findings.len(), "error"),
        plural(files, "file")
    );
    let report = serde_json::json!({
        "diagnostics": diagnostics, "number_of_files": files, "number_of_rules": 2,
        "threads_count": 1, "start_time": 0.019,
    });
    Answer {
        json: (report.to_string(), String::new()),
        plain: (plain, String::new()),
    }
}

const SHORT_PATH: &str = "src/a.ts";
const LONG_PATH: &str =
    "/work/storefront/packages/checkout-web/src/components/payment/form-rows/a.ts";

/// `count` errors. With `rules` or `files`, each one has its own rule or file.
fn findings(linter: &Linter, count: usize, rules: bool, files: bool, path: &str) -> Vec<Finding> {
    (0..count)
        .map(|n| Finding {
            file: if files {
                path.replace("a.ts", &format!("a{n}.ts"))
            } else {
                path.to_string()
            },
            line: 3 + n,
            rule: (linter.rule)(if rules { n } else { 0 }),
            message: linter.message.to_string(),
            severity: "error",
        })
        .collect()
}

fn run_answer(argv: &[&str], answer: &Answer, code: i32) -> Run {
    let tools = Tools::new();
    let [json, plain] =
        [&answer.json, &answer.plain].map(|(out, err)| (out.as_str(), err.as_str()));
    tools.stub(argv[0], "*json*", json, plain, code);
    let run = tools.skim(argv);
    assert_eq!(run.code, Some(code), "{argv:?}");
    run
}

/// Run each mix of rules, files and paths with some counts of findings, and name each
/// run that prints more than `limit` percent of the plain text.
fn sizes_above(limit: usize, linter: &Linter, answer: fn(&[Finding]) -> Answer) -> Vec<String> {
    let mut faults = Vec::new();
    for count in [1, 2, 3, 20, 100] {
        for (rules, files) in [(false, false), (false, true), (true, false), (true, true)] {
            for path in [SHORT_PATH, LONG_PATH] {
                let answer = answer(&findings(linter, count, rules, files, path));
                let skim = run_answer(&linter.argv, &answer, 1).bytes();
                let plain = answer.plain.0.len() + answer.plain.1.len();
                if skim * 100 > plain * limit {
                    faults.push(format!(
                        "{} {count}, own rules {rules}, own files {files}, path of {}: \
                         {skim} bytes, plain {plain}",
                        linter.argv[0],
                        path.len()
                    ));
                }
            }
        }
    }
    faults
}

#[test]
fn a_failed_linter_run_is_not_longer_than_the_plain_command() {
    let faults: Vec<String> = LINTERS
        .iter()
        .flat_map(|linter| sizes_above(100, linter, linter.answer))
        .collect();
    assert!(
        faults.is_empty(),
        "{} faults:\n{}",
        faults.len(),
        faults.join("\n")
    );
}

/// The hint about more output costs less than the line about `--fix`. biome prints at
/// most 20 findings, and then its JSON report shows.
#[test]
fn a_linter_run_with_a_hint_or_a_limit_is_not_longer_than_the_plain_command() {
    let [eslint, _, _, biome, _] = &LINTERS;
    let faults = [
        sizes_above(100, eslint, |findings| eslint_answer(findings, true)),
        sizes_above(100, biome, |findings| biome_answer(findings, 20)),
    ]
    .concat();
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// The plain text of golangci-lint is shorter in three rare cases, by less than 10%:
/// its config sets the severity `error`, which that text does not name, or the finding
/// has no column or more than one source line, so there is no line with a mark.
#[test]
fn a_rare_golangci_lint_run_is_at_most_10_percent_longer_than_the_plain_command() {
    let golangci = &LINTERS[2];
    let faults = [
        sizes_above(110, golangci, |findings| {
            golangci_answer(findings, "error", 2, &["\tos.Remove(path)"])
        }),
        sizes_above(110, golangci, |findings| {
            golangci_answer(findings, "", 0, &["\tos.Remove(path)"])
        }),
        sizes_above(110, golangci, |findings| {
            golangci_answer(findings, "", 2, &["\tos.Remove(", "\t\tpath,", "\t)"])
        }),
    ]
    .concat();
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// The JSON report that the caller asked for has a view with the place, the message and the
/// rule of each finding. The text of ESLint shows as it is, because a view of findings that
/// are not the same is not clearly shorter.
#[test]
fn an_eslint_run_has_each_finding_with_its_place_message_and_rule() {
    let eslint = &LINTERS[0];
    let mut findings = findings(eslint, 20, true, false, LONG_PATH);
    let second = LONG_PATH.replace("a.ts", "b.ts");
    for finding in &mut findings[15..] {
        finding.file = second.clone();
    }
    let answer = eslint_answer(&findings, false);

    let plain = run_answer(&eslint.argv, &answer, 1);
    assert_eq!(outcome(&plain), (answer.plain.0.as_str(), "", 1));

    let mut view = String::from("eslint 20 errors, 0 warnings\n");
    for (index, f) in findings.iter().enumerate() {
        if index == 0 || index == 15 {
            view += &format!("{}\n", f.file);
        }
        view += &format!(" {}:5 {} [{}]\n", f.line, f.message, f.rule);
    }
    let asked = run_answer(&ESLINT_JSON, &answer, 1);
    assert_eq!(outcome(&asked), (view.as_str(), "", 1));
}

/// ESLint with the JSON report that the caller asked for.
const ESLINT_JSON: [&str; 4] = ["eslint", "--format", "json", "src"];

/// The linters with a list by file. The view of ESLint is another one.
fn linters_with_a_list() -> &'static [Linter] {
    &LINTERS[1..]
}

/// The list names the file one time for each run of findings in it, and has the place,
/// the message and the rule of each finding.
#[test]
fn the_list_has_each_finding_with_its_place_message_and_rule() {
    for linter in linters_with_a_list() {
        let mut findings = findings(linter, 20, true, false, LONG_PATH);
        for finding in &mut findings[15..] {
            finding.file = LONG_PATH.replace("a.ts", "b.ts");
        }
        let answer = (linter.answer)(&findings);

        let run = run_answer(&linter.argv, &answer, 1);

        let mut expected = String::new();
        for (index, f) in findings.iter().enumerate() {
            if index == 0 || index == 15 {
                expected += &format!("{}\n", f.file);
            }
            let label = (linter.label)(f);
            let end = if label.ends_with("error") { ":" } else { "" };
            expected += &format!(" {label}{end} {} [{}]\n", f.message, f.rule);
            expected += linter.source;
        }
        let tool = linter.argv[0];
        for (line, wanted) in run.stdout.lines().zip(expected.lines()) {
            assert_eq!(line, wanted, "{tool}");
        }
        assert_eq!(run.stdout.len(), expected.len(), "{tool}");
        let hint = format!("[skim] compressed output (exit 1). {HINT}");
        let hint = if linter.hides_nothing { "" } else { &hint };
        assert!(run.stderr.starts_with(hint), "{tool}: {}", run.stderr);
        assert_eq!(
            run.stderr.len(),
            hint.len() + answer_error(&answer),
            "{tool}"
        );
    }
}

/// The size of the stderr that skim shows next to its view. The first line of biome is
/// about the JSON that skim asked for.
fn answer_error(answer: &Answer) -> usize {
    let error = &answer.json.1;
    if error.is_empty() {
        0
    } else {
        without_first_line(error).len()
    }
}

/// The plain text of ESLint tells how many findings `--fix` can change. The view of a JSON
/// report does not.
#[test]
fn an_eslint_list_without_the_fixable_findings_gets_the_hint() {
    let eslint = &LINTERS[0];
    let answer = eslint_answer(&findings(eslint, 3, true, false, LONG_PATH), true);
    let plain = run_answer(&eslint.argv, &answer, 1);
    assert_eq!(outcome(&plain), (answer.plain.0.as_str(), "", 1));

    let run = run_answer(&ESLINT_JSON, &answer, 1);
    let mut view = format!("eslint 3 errors, 0 warnings\n{LONG_PATH}\n");
    for (line, rule) in [(3, "no-rule-0"), (4, "no-rule-1"), (5, "no-rule-2")] {
        view += &format!(" {line}:5 {} [{rule}]\n", eslint.message);
    }
    let hint = format!("[skim] compressed output (exit 1). {HINT}");
    assert_eq!(outcome(&run), (view.as_str(), hint.as_str(), 1));
}

/// A message and a file name with control characters. The JSON text has no real control
/// character, so they are there only after skim reads it. For ESLint, ruff and SwiftLint see
/// `a_json_report_never_moves_the_cursor_or_starts_a_line` in `cli_views_lint.rs`.
#[test]
fn a_report_never_moves_the_cursor_or_starts_a_line() {
    let odd_message = "x\u{1b}[2K\ry\nSECOND";
    let file = |n: usize| format!("a{n}\u{1b}[2K\r\nSECOND.ts");
    let shown_file = "a0\\x1B[2K\\x0D\\x0ASECOND.ts";
    let odd_findings = |linter: &Linter, count: usize| -> Vec<Finding> {
        (0..count)
            .map(|n| Finding {
                file: file(n),
                line: 3,
                rule: (linter.rule)(0),
                message: odd_message.to_string(),
                severity: "error",
            })
            .collect()
    };
    for linter in linters_with_a_list() {
        let tool = linter.argv[0];
        for (count, is_list) in [(1, true), (30, false)] {
            let answer = (linter.answer)(&odd_findings(linter, count));

            let run = run_answer(&linter.argv, &answer, 1);

            let (first, rest) = run.stdout.split_once('\n').unwrap();
            assert_eq!(first == shown_file, is_list, "{tool}: {first:?}");
            assert!(is_list || first.starts_with(tool), "{tool}: {first:?}");
            for line in rest.lines() {
                assert!(line.starts_with(' '), "{tool} {count}: {line:?}");
            }
            assert!(run.stdout.contains(shown_file), "{tool} {count}");
            assert!(!run.all().contains(['\u{1b}', '\r']), "{tool} {count}");
            if is_list {
                assert!(rest.contains("x\\x1B[2K\\x0Dy ["), "{tool}: {rest}");
                assert!(rest.contains("\n  SECOND\n"), "{tool}: {rest}");
            }
        }

        // The data for a program is exact, and it has less than the list.
        let argv = [linter.argv[0], linter.argv[1], "--json"];
        let answer = (linter.answer)(&odd_findings(linter, 1));
        let run = run_answer(&argv, &answer, 1);
        let view: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
        let group = &view["groups"][0];
        assert_eq!(group["locations"][0], format!("{}:3", file(0)), "{tool}");
        if ["mypy", "golangci-lint"].contains(&tool) {
            assert_eq!(group["messages"][0], odd_message, "{tool}");
        }
        assert!(run.stderr.contains(HINT), "{tool}: {}", run.stderr);
    }
}

/// One rule with two severities: no error shows below a count of warnings.
#[test]
fn an_error_never_shows_as_a_warning_of_the_same_rule() {
    let issue = |line: usize, severity: &str| {
        serde_json::json!({
            "FromLinter": "revive", "Text": "exported: func Run needs a comment",
            "Severity": severity, "SourceLines": ["func Run() {"],
            "Pos": {"Filename": "cmd/main.go", "Offset": 310, "Line": line, "Column": 1},
        })
    };
    let answer = |count: usize| {
        let issues: Vec<_> = (1..=count)
            .flat_map(|n| [issue(n * 2, "warning"), issue(n * 2 + 1, "error")])
            .collect();
        Answer {
            json: (
                serde_json::json!({"Issues": issues, "Report": {}}).to_string(),
                String::new(),
            ),
            plain: (String::new(), String::new()),
        }
    };
    let argv = ["golangci-lint", "run"];

    let list = run_answer(&argv, &answer(1), 1);
    assert_eq!(
        list.stdout,
        "cmd/main.go\n 2:1 exported: func Run needs a comment [revive]\n  func Run() {\n \
         3:1 error: exported: func Run needs a comment [revive]\n  func Run() {\n"
    );

    let summary = run_answer(&argv, &answer(10), 1).stdout;
    assert!(
        summary.starts_with(
            "golangci-lint 10 errors, 10 warnings\n revive (10 errors):\n  cmd/main.go:3: "
        ),
        "{summary}"
    );
    assert!(
        summary.contains("\n revive (10 warnings):\n  cmd/main.go:2: "),
        "{summary}"
    );
}

/// Only the message tells what is wrong in a file that does not parse.
#[test]
fn a_file_that_does_not_parse_shows_with_its_message() {
    let clean = r#"{"filePath":"/w/clean.js","messages":[],"suppressedMessages":[],"errorCount":0,"fatalErrorCount":0,"warningCount":0,"fixableErrorCount":0,"fixableWarningCount":0,"usedDeprecatedRules":[]}"#;
    let bad = r#"{"filePath":"/w/bad.js","messages":[{"ruleId":null,"fatal":true,"severity":2,"message":"Parsing error: Unexpected token ;","line":1,"column":9,"nodeType":null}],"suppressedMessages":[],"errorCount":1,"fatalErrorCount":1,"warningCount":0,"fixableErrorCount":0,"fixableWarningCount":0,"source":"let x = ;\n","usedDeprecatedRules":[]}"#;
    let normal = r#"{"filePath":"/w/other.js","messages":[{"ruleId":"no-var","severity":2,"message":"Unexpected var, use let or const instead.","line":4,"column":1,"nodeType":"VariableDeclaration"}],"suppressedMessages":[],"errorCount":1,"fatalErrorCount":0,"warningCount":0,"fixableErrorCount":0,"fixableWarningCount":0,"source":"var y;\n","usedDeprecatedRules":[]}"#;
    let error_line = "/w/bad.js\n  1:9  error  Parsing error: Unexpected token ;\n\n";
    let view = "/w/bad.js\n 1:9 Parsing error: Unexpected token ;\n";
    let answer = |json: String, plain: String| Answer {
        json: (json, String::new()),
        plain: (plain, String::new()),
    };
    for (answer, view) in [
        (
            answer(
                format!("[{bad},{clean}]"),
                format!("\n{error_line}\u{2716} 1 problem (1 error, 0 warnings)\n\n"),
            ),
            format!("eslint 1 errors, 0 warnings\n{view}"),
        ),
        (
            answer(
                format!("[{bad},{normal}]"),
                format!(
                    "\n{error_line}/w/other.js\n  4:1  error  Unexpected var, use let or const \
                     instead  no-var\n\n\u{2716} 2 problems (2 errors, 0 warnings)\n\n"
                ),
            ),
            format!(
                "eslint 2 errors, 0 warnings\n{view}/w/other.js\n \
                 4:1 Unexpected var, use let or const instead. [no-var]\n"
            ),
        ),
    ] {
        // The text of ESLint is as short as a view.
        let run = run_answer(&["eslint", "."], &answer, 1);
        assert_eq!(outcome(&run), (answer.plain.0.as_str(), "", 1));

        let run = run_answer(&ESLINT_JSON, &answer, 1);
        assert_eq!(outcome(&run), (view.as_str(), "", 1));
    }

    let answer = Answer {
        json: (read("biome_2_6_parse.json"), String::new()),
        plain: (String::new(), read("biome_2_6_parse.stderr")),
    };
    let run = run_answer(&["biome", "check", "src"], &answer, 1);
    let name = "Expected an identifier, an array pattern, or an object pattern but instead \
                found '= 2'.";
    let view = format!(
        "src/a.ts\n 2:14 error: {name} [parse]\n 2:17 error: expected `,` but instead found `;` \
         [parse]\n 2:14 error: {name} [parse]\n error: Code formatting aborted due to parsing \
         errors. To format code with errors, enable the 'formatter.formatWithErrors' option. \
         [format]\n"
    );
    let hint = format!("[skim] compressed output (exit 1). {HINT}");
    assert_eq!(outcome(&run), (view.as_str(), hint.as_str(), 1));
    assert!(run.bytes() <= answer.plain.1.len());

    // The view for a program has the message too.
    let run = run_answer(&["biome", "check", "src", "--json"], &answer, 1);
    let view: serde_json::Value = serde_json::from_str(&run.stdout).unwrap();
    let groups = view["groups"].as_array().unwrap();
    let parse = groups.iter().find(|g| g["rule"] == "parse").unwrap();
    assert_eq!(parse["locations"][0], "src/a.ts:2");
    assert_eq!(parse["messages"][0], name);
}

/// ESLint gives other findings no rule too, and a finding can have no message. The JSON
/// report that the caller asked for shows then.
#[test]
fn an_eslint_finding_that_no_text_form_tells_gives_the_json_report() {
    let report = |message: &str| {
        format!(
            r#"[{{"filePath":"/w/a.js","messages":[{message}],"errorCount":1,"fatalErrorCount":0,"warningCount":0}}]"#
        )
    };
    for message in [
        r#"{"ruleId":null,"severity":2,"message":"m","line":1,"column":1}"#,
        r#"{"ruleId":null,"fatal":false,"severity":2,"message":"m","line":1,"column":1}"#,
        r#"{"ruleId":null,"fatal":true,"severity":2,"message":" ","line":1,"column":1}"#,
        r#"{"fatal":true,"severity":2,"line":1,"column":1}"#,
    ] {
        let answer = Answer {
            json: (report(message), String::new()),
            plain: (String::new(), String::new()),
        };
        let run = run_answer(&ESLINT_JSON, &answer, 1);
        assert_eq!(run.all().trim_end(), answer.json.0);
    }

    // An error about a rule has the name of that rule. Its message tells what is wrong.
    let message = "Definition for rule 'semi' was not found";
    let about_a_rule =
        format!(r#"{{"ruleId":"semi","severity":2,"message":"{message}.","line":1,"column":1}}"#);
    let answer = Answer {
        json: (report(&about_a_rule), String::new()),
        plain: (
            format!(
                "\n/w/a.js\n  1:1  error  {message}  semi\n\n\
                 \u{2716} 1 problem (1 error, 0 warnings)\n\n"
            ),
            String::new(),
        ),
    };
    let run = run_answer(&ESLINT_JSON, &answer, 1);
    let view = format!("eslint 1 errors, 0 warnings\n/w/a.js\n 1:1 {message}. [semi]\n");
    assert_eq!(outcome(&run), (view.as_str(), "", 1));
    let run = run_answer(&["eslint", "src"], &answer, 1);
    assert_eq!(outcome(&run), (answer.plain.0.as_str(), "", 1));
}

/// With these options the plain text has columns or source lines, and the list has not.
#[test]
fn a_mypy_list_without_a_part_that_the_caller_asked_for_gets_the_hint() {
    let mypy = &LINTERS[1];
    let answer = mypy_answer(&findings(mypy, 3, true, false, LONG_PATH));
    let hint = format!("[skim] compressed output (exit 1). {HINT}");
    for (option, hint) in [
        ("--strict", ""),
        ("--pretty", &hint),
        ("--show-column-numbers", &hint),
        ("--show-error-context", &hint),
    ] {
        let run = run_answer(&["mypy", option, "app"], &answer, 1);
        assert!(
            run.stdout.starts_with(LONG_PATH),
            "{option}: {}",
            run.stdout
        );
        assert_eq!(run.stderr, hint, "{option}");
    }
}

/// A run that mypy stopped did not check the other files. Its report does not say so.
#[test]
fn a_mypy_run_that_stopped_early_says_so_in_each_form() {
    let mypy = &LINTERS[1];
    let stopped = "(errors prevented further checking)";
    for (count, start) in [(1, "src/a0.ts\n 3 error: "), (30, "mypy 30 errors")] {
        let findings = findings(mypy, count, false, true, SHORT_PATH);
        for (code, shown) in [(1, false), (2, true)] {
            let answer = mypy_answer(&findings);
            let run = run_answer(&mypy.argv, &answer, code);
            assert!(run.stdout.starts_with(start), "{count}: {}", run.stdout);
            let last = run.stdout.lines().last().unwrap();
            assert_eq!(last == stopped, shown, "{count}: {last}");

            let json = run_answer(&["mypy", "app", "--json"], &answer, code);
            assert_eq!(json.stdout.contains(stopped), shown, "{count}: {code}");
        }
    }
}
