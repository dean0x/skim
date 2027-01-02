//! Integration tests for `skim go test` subcommand (#49).
//!
//! v2.8.0: Flat dispatch — `skim go test` replaces `skim test go`.

use predicates::prelude::*;
use std::process::Command as StdCommand;
mod common;

// ============================================================================
// Help and basic routing
// ============================================================================

#[test]
fn test_skim_go_help() {
    // v2.8.0: `skim go --help` — "test" is no longer a subcommand.
    common::skim()
        .arg("go")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim go"));
}

// v2.8.0: "test" is no longer a subcommand. Unknown runner tests via
// `skim test nonexistent` are removed — unknown names are handled at the
// dispatch level as unknown subcommands.

// ============================================================================
// Real `go test` integration (gated on Go being installed)
// ============================================================================

#[test]
fn test_skim_test_go_real_execution() {
    // Gate: skip if Go is not installed
    if StdCommand::new("go").arg("version").output().is_err() {
        eprintln!("Skipping: Go not installed");
        return;
    }

    // Create a minimal Go project in a temp dir
    let dir = tempfile::TempDir::new().unwrap();
    let go_mod = dir.path().join("go.mod");
    let go_test_file = dir.path().join("add_test.go");

    std::fs::write(&go_mod, "module example.com/test\n\ngo 1.21\n").unwrap();

    std::fs::write(
        &go_test_file,
        r#"package test

import "testing"

func TestAdd(t *testing.T) {
    if 1+1 != 2 {
        t.Fatal("math is broken")
    }
}
"#,
    )
    .unwrap();

    common::skim()
        .current_dir(dir.path())
        .arg("go")
        .arg("test")
        .arg("./...")
        .assert()
        .success()
        // One package: the text of go itself is shorter than a summary.
        .stdout(predicate::str::starts_with("ok  \texample.com/test\t"));

    // Test code that does not compile is a failure with its compiler error.
    std::fs::write(
        &go_test_file,
        "package test\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) { undefined_x() }\n",
    )
    .unwrap();
    for args in [&["go", "test", "./..."][..], &["go", "test", "-v", "./..."]] {
        let run = common::skim()
            .current_dir(dir.path())
            .args(args)
            .assert()
            .code(1)
            .stdout(
                predicate::str::contains("[build failed]")
                    .and(predicate::str::contains("pass:").not())
                    .and(predicate::str::contains("\"Action\"").not()),
            );
        // go writes the compiler error to stdout as an event, or to stderr as text.
        let output = run.get_output();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let count = format!("{stdout}{stderr}")
            .matches("undefined: undefined_x")
            .count();
        assert_eq!(count, 1, "stdout: {stdout}\nstderr: {stderr}");
    }
}

/// Piped output has no exit code, so a failed package decides.
#[test]
fn piped_go_output_with_a_failed_package_is_a_failure() {
    let json = include_str!("fixtures/plain_parity/go_build_failure.json");
    let text = "=== RUN   TestOk\n--- PASS: TestOk (0.00s)\nPASS\nok  \texample.com/a\t0.1s\n\
                FAIL\texample.com/bad [build failed]\nFAIL\n";
    for input in [json, text] {
        common::skim()
            .args(["go", "test"])
            .write_stdin(input)
            .assert()
            .code(1)
            .stdout(
                predicate::str::contains("FAIL\texample.com/bad [build failed]")
                    .and(predicate::str::contains("fail: 0").not()),
            );
    }
}

/// go gives all arguments after `-args`, `--args` or `--` to the test binary, so
/// skim puts its `-json` flag before them.
#[test]
fn arguments_of_the_test_binary_get_no_flag_of_skim() {
    if StdCommand::new("go").arg("version").output().is_err() {
        eprintln!("Skipping: Go not installed");
        return;
    }
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("go.mod"), "module ex.com/a\n\ngo 1.21\n").unwrap();
    std::fs::write(
        dir.path().join("a_test.go"),
        "package a\n\nimport (\n\t\"flag\"\n\t\"testing\"\n)\n\nvar n = flag.Int(\"n\", 0, \"\")\n\n\
         func TestN(t *testing.T) {\n\tif *n != 1 {\n\t\tt.Fatal(*n)\n\t}\n}\n",
    )
    .unwrap();
    for args in [&["-args", "-n=1"][..], &["--args", "-n=1"]] {
        common::skim()
            .current_dir(dir.path())
            .args(["go", "test"])
            .args(args)
            .timeout(std::time::Duration::from_secs(120))
            .assert()
            .code(0)
            .stdout(predicate::str::starts_with("PASS\nok  \tex.com/a\t"));
    }
}

// ============================================================================
// Runs with a fake `go`
// ============================================================================

/// What one run of skim over a fake `go` gives.
#[cfg(unix)]
struct FakeRun {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    /// The arguments that the fake `go` got, one on each line.
    arguments: String,
}

/// Run `skim go test <args>` over a `go` that prints `events` if it gets `-json`
/// and `text` if not, then `stderr`, and exits with `code`.
#[cfg(unix)]
fn run_fake_go(args: &[&str], events: &str, text: &str, stderr: &str, code: i32) -> FakeRun {
    run_fake_go_with("", args, events, text, stderr, code)
}

/// [`run_fake_go`] with a value for `GOFLAGS`.
#[cfg(unix)]
fn run_fake_go_with(
    go_flags: &str,
    args: &[&str],
    events: &str,
    text: &str,
    stderr: &str,
    code: i32,
) -> FakeRun {
    let dir = tempfile::TempDir::new().unwrap();
    let path = |name: &str| dir.path().join(name);
    for (name, content) in [("events", events), ("text", text), ("stderr", stderr)] {
        std::fs::write(path(name), content).unwrap();
    }
    let script = format!(
        "#!/bin/sh\ncd '{}'\nprintf '%s\\n' \"$@\" > arguments\nout=text\n\
         for a in \"$@\"; do case \"$a\" in -json) out=events;; esac; done\n\
         cat $out\ncat stderr >&2\nexit {code}\n",
        dir.path().display(),
    );
    common::write_stub_script(dir.path(), "go", &script);
    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    cmd.args(["go", "test"])
        .args(args)
        .env("PATH", common::stub_path(dir.path()))
        .env("GOFLAGS", go_flags);
    let output = common::run_bounded(cmd);
    FakeRun {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
        arguments: std::fs::read_to_string(path("arguments")).unwrap(),
    }
}

/// The events of a passed package: its tests as (name, last action), then the lines
/// that belong to no test.
#[cfg(unix)]
fn passed_package(package: &str, tests: &[(&str, &str)], lines: &[&str]) -> String {
    let mut events = String::new();
    for (test, action) in tests {
        events.push_str(&format!(
            "{{\"Action\":\"{action}\",\"Package\":\"{package}\",\"Test\":\"{test}\",\"Elapsed\":0}}\n"
        ));
    }
    for line in lines {
        let output = serde_json::to_string(&format!("{line}\n")).unwrap();
        events.push_str(&format!(
            "{{\"Action\":\"output\",\"Package\":\"{package}\",\"Output\":{output}}}\n"
        ));
    }
    events.push_str(&format!(
        "{{\"Action\":\"pass\",\"Package\":\"{package}\",\"Elapsed\":0.15}}\n"
    ));
    events
}

#[cfg(unix)]
const LONG_PACKAGE: &str = "example.com/company/services/billing/internal/ledger";

/// The reader asked for the benchmark lines or for the list, so go prints its own
/// text and skim changes no byte of it.
#[cfg(unix)]
#[test]
fn a_benchmark_run_and_a_list_show_the_text_of_go() {
    let bench = format!(
        "goos: darwin\npkg: {LONG_PACKAGE}\n\
         BenchmarkAdd-10    \t      10\t        20.80 ns/op\nPASS\nok  \t{LONG_PACKAGE}\t0.150s"
    );
    let list = format!("TestAdd\nBenchmarkAdd\nok  \t{LONG_PACKAGE}\t0.150s\n");
    let cases: &[(&[&str], &str)] = &[
        (&["-bench", ".", "./..."], &bench),
        (&["-bench=."], &bench),
        (&["--bench", "."], &bench),
        (&["-test.bench=."], &bench),
        (&["-v", "-bench", "."], &bench),
        (&["-list", "."], &list),
        (&["--list=.", "./..."], &list),
        (&["-test.list", "."], &list),
    ];
    for (args, text) in cases {
        let lines: Vec<&str> = text.lines().collect();
        let events = passed_package(LONG_PACKAGE, &[("TestAdd", "pass")], &lines);
        let run = run_fake_go(args, &events, text, "go: a note\n", 0);
        assert_eq!(run.stdout, *text, "{args:?}");
        assert_eq!(run.stderr, "go: a note\n", "{args:?}");
        assert_eq!(run.code, Some(0), "{args:?}");
        assert_eq!(run.arguments, format!("test\n{}\n", args.join("\n")));
    }
}

/// The JSON of a benchmark run or a list stays when the user asked for it.
#[cfg(unix)]
#[test]
fn a_benchmark_run_and_a_list_keep_the_json_of_the_user() {
    let events = passed_package(LONG_PACKAGE, &[], &["TestAdd"]);
    for flag in ["-list=.", "-bench=."] {
        let run = run_fake_go(&["-json", flag], &events, "", "", 0);
        assert_eq!(run.stdout, events, "{flag}");
        assert_eq!(run.stderr, "", "{flag}");
        assert_eq!(run.code, Some(0), "{flag}");
    }
}

#[cfg(unix)]
#[test]
fn a_failed_benchmark_run_shows_the_text_of_go() {
    let text = "BenchmarkAdd-10    \t      10\t        20.80 ns/op\n--- FAIL: BenchmarkBad\n\
                \x20   a_test.go:9: no\nFAIL\nexit status 1\nFAIL\tex.com/a\t0.2s\nFAIL\n";
    let events = passed_package("ex.com/a", &[], &[]);
    let run = run_fake_go(&["-bench", "."], &events, text, "go: a cause\n", 2);
    assert_eq!(run.stdout, text);
    assert_eq!(run.stderr, "go: a cause\n");
    assert_eq!(run.code, Some(2));
}

/// The test binary owns the arguments after `-args`, so they ask for no benchmark.
#[cfg(unix)]
#[test]
fn a_benchmark_flag_of_the_test_binary_changes_nothing() {
    let run = run_fake_go(&["-args", "-bench=."], "", "", "", 0);
    assert_eq!(run.arguments, "test\n-json\n-args\n-bench=.\n");
}

/// Plain `go test` does not name the skipped tests of a run that passed, so skim
/// shows their count, also when the text of go is shorter.
#[cfg(unix)]
#[test]
fn a_run_that_passes_shows_the_count_of_its_skipped_tests() {
    let ok = "ok  \tex.com/a\t0.150s";
    let skipped = [("TestAdd", "pass"), ("TestServer", "skip")];
    let run = run_fake_go(
        &["./..."],
        &passed_package("ex.com/a", &skipped, &[ok]),
        &format!("{ok}\n"),
        "",
        0,
    );
    assert_eq!(run.stdout, "pass: 1 fail: 0 skip: 1 150ms\n");
    assert_eq!(run.stderr, common::PASSED_VIEW_NOTICE);
    assert_eq!(run.code, Some(0));
}

/// A single package can be shorter than the summary and its notice.
#[cfg(unix)]
#[test]
fn a_short_go_report_stays_raw_without_a_notice() {
    let passed = [("TestAdd", "pass"), ("TestSub", "pass")];
    for package in ["ex.com/a", LONG_PACKAGE] {
        let ok = format!("ok  \t{package}\t0.150s");
        let text = format!("{ok}\n");
        let events = passed_package(package, &passed, &[&ok]);
        let run = run_fake_go(&["./..."], &events, &text, "", 0);
        assert_eq!(run.stdout, text, "{package}");
        assert_eq!(run.stderr, "", "{package}");
        assert_eq!(run.code, Some(0), "{package}");
    }
}

/// A warning of go on stderr is in the text of go. A summary does not have it, so it
/// shows next to the summary, on stderr.
#[cfg(unix)]
#[test]
fn a_run_that_passes_shows_or_names_the_warnings_of_go() {
    let warning = "go: warning: \"./x/...\" matched no packages\n";
    let ok = |package: &str| format!("ok  \t{package}\t0.150s");
    let long = [ok(LONG_PACKAGE), ok(LONG_PACKAGE), ok(LONG_PACKAGE)];
    let long: Vec<&str> = long.iter().map(String::as_str).collect();
    let (short, passed) = (ok("ex.com/a"), [("TestAdd", "pass")]);
    let skipped = [("TestAdd", "pass"), ("TestServer", "skip")];
    let with_notice = format!("{}{warning}", common::PASSED_VIEW_NOTICE);
    for (events, stdout, stderr) in [
        (
            passed_package(LONG_PACKAGE, &passed, &long),
            "pass: 1 fail: 0 skip: 0 150ms\n".to_string(),
            with_notice.as_str(),
        ),
        (
            passed_package("ex.com/a", &skipped, &[&short]),
            "pass: 1 fail: 0 skip: 1 150ms\n".to_string(),
            with_notice.as_str(),
        ),
        (
            passed_package("ex.com/a", &passed, &[&short]),
            format!("{short}\n"),
            warning,
        ),
    ] {
        let run = run_fake_go(&["./..."], &events, "", warning, 0);
        assert_eq!((run.stdout, run.stderr.as_str()), (stdout, stderr));
        assert_eq!(run.code, Some(0));
    }
}

// ============================================================================
// Coverage
// ============================================================================

/// The events and the text of passed packages with one test each. Each package is
/// `ex.com/<name>` with the text after its time.
#[cfg(unix)]
fn covered(packages: &[(&str, &str)]) -> (String, String) {
    let (mut events, mut text) = (String::new(), String::new());
    for (name, coverage) in packages {
        let package = format!("ex.com/{name}");
        let ok = format!("ok  \t{package}\t0.150s\t{coverage}");
        let own = coverage.trim_end_matches(" [no tests to run]");
        events += &passed_package(&package, &[("TestAdd", "pass")], &["PASS", own, &ok]);
        text += &format!("{ok}\n");
    }
    (events, text)
}

/// The caller asked for the coverage, so it shows with the name of its package: in the
/// line of go, or below the counts if that is shorter.
#[cfg(unix)]
#[test]
fn a_run_that_passes_shows_the_coverage_of_each_package() {
    let packages = [
        ("api", "coverage: 25.0% of statements"),
        ("db", "coverage: 7.5% of statements in ./..."),
        ("mail", "coverage: [no statements]"),
        ("web", "coverage: 0.0% of statements [no tests to run]"),
        ("component-1", "coverage: 15.0% of statements"),
        ("component-2", "coverage: 15.0% of statements"),
        ("component-3", "coverage: 15.0% of statements"),
        ("component-4", "coverage: 15.0% of statements"),
        ("component-5", "coverage: 15.0% of statements"),
    ];
    for count in [1, 2, 3, 4, packages.len()] {
        let short = count < packages.len();
        let packages = &packages[..count];
        let (events, text) = covered(packages);
        let run = run_fake_go(&["-cover", "./..."], &events, &text, "", 0);
        let notice = if short {
            assert_eq!(run.stdout, text);
            ""
        } else {
            let lines: String = packages
                .iter()
                .map(|(name, coverage)| format!("ex.com/{name}\t{coverage}\n"))
                .collect();
            let (counts, below) = run.stdout.split_once('\n').unwrap();
            let expected = format!("pass: {count} fail: 0 skip: 0 ");
            assert!(counts.starts_with(&expected), "{counts}");
            assert_eq!(below, lines);
            common::PASSED_VIEW_NOTICE
        };
        assert_eq!((run.stderr.as_str(), run.code), (notice, Some(0)));
    }
}

/// With coverage lines, the shorter text wins, also if a test was skipped: the text of go,
/// or the counts with the coverage below them.
#[cfg(unix)]
#[test]
fn a_run_with_a_skipped_test_and_coverage_shows_the_shorter_text() {
    let coverage = "coverage: 25.0% of statements";
    let tests = [("TestAdd", "pass"), ("TestServer", "skip")];
    for (count, is_text_of_go) in [(1, true), (2, true), (3, true), (9, false)] {
        let (mut events, mut text, mut lines) = (String::new(), String::new(), String::new());
        for package in (0..count).map(|i| format!("ex.com/a{i}")) {
            let ok = format!("ok  \t{package}\t0.150s\t{coverage}");
            events += &passed_package(&package, &tests, &["PASS", coverage, &ok]);
            text += &format!("{ok}\n");
            lines += &format!("{package}\t{coverage}\n");
        }
        let run = run_fake_go(&["-cover", "./..."], &events, &text, "", 0);
        let notice = if is_text_of_go {
            assert_eq!(run.stdout, text);
            ""
        } else {
            let (counts, below) = run.stdout.split_once('\n').unwrap();
            let expected = format!("pass: {count} fail: 0 skip: {count} ");
            assert!(counts.starts_with(&expected), "{counts}");
            assert_eq!(below, lines);
            common::PASSED_VIEW_NOTICE
        };
        assert_eq!((run.stderr.as_str(), run.code), (notice, Some(0)));
    }
}

/// With `-v` go prints text. Without a package argument, the coverage is only on the line
/// before the `ok` line.
#[cfg(unix)]
#[test]
fn a_verbose_run_that_passes_shows_the_coverage_of_each_package() {
    let cases: String = (1..=6)
        .map(|i| format!("=== RUN   TestCase{i}\n--- PASS: TestCase{i} (0.00s)\n"))
        .collect();
    let test = format!("{cases}PASS\ncoverage: 25.0% of statements\n");
    let packages = format!(
        "{test}ok  \tex.com/a\t0.150s\tcoverage: 25.0% of statements\n\
         \tex.com/b\t\tcoverage: 0.0% of statements\n"
    );
    let folder = format!("{test}ok  \tex.com/a\t0.150s\n");
    let covered = "pass: 6 fail: 0 skip: 0 150ms\nex.com/a\tcoverage: 25.0% of statements\n";
    for (text, expected) in [
        (
            packages,
            format!("{covered}ex.com/b\tcoverage: 0.0% of statements\n"),
        ),
        (folder, covered.to_string()),
    ] {
        let run = run_fake_go(&["-v", "-cover"], "", &text, "", 0);
        assert_eq!(run.stdout, expected);
        assert_eq!(run.code, Some(0));
        assert_eq!(run.stderr, common::PASSED_VIEW_NOTICE);
    }
}

/// A `TestMain` can print a line like the one of go. Without a flag for the coverage, go
/// prints none, and with a package argument its coverage is in the `ok` line.
#[cfg(unix)]
#[test]
fn a_coverage_line_that_a_test_prints_is_not_the_coverage_of_go() {
    let (mut events, mut text, mut verbose) = (String::new(), String::new(), String::new());
    let printed = "coverage: 1.0% of statements";
    let hidden = format!("{printed} in \u{1b}]0;title\u{7}");
    for package in (0..6).map(|i| format!("ex.com/a{i}")) {
        let ok = format!("ok  \t{package}\t0.150s");
        let lines = [printed, "PASS", printed, &hidden, &ok];
        events += &passed_package(&package, &[("TestAdd", "pass")], &lines);
        text += &format!("{ok}\n");
        verbose += &format!("--- PASS: TestAdd (0.00s)\n{}\n", lines.join("\n"));
    }
    // Plain `go test -v` shows the printed lines.
    let run = run_fake_go(&["-v", "./..."], &events, &verbose, "", 0);
    assert_eq!(run.stdout, verbose.replace("\u{1b}]0;title\u{7}", ""));

    for args in [
        &["./..."][..],
        &["."],
        &["-cover=false", "./a"],
        &["-run", "TestAdd", "./a"],
        &["./a", "-run=TestAdd", "-count", "1"],
        &["-race", "./a", "-args", "x"],
    ] {
        let run = run_fake_go(args, &events, &text, "", 0);
        let counts = "pass: 6 fail: 0 skip: 0 ";
        assert!(run.stdout.starts_with(counts), "{args:?}: {}", run.stdout);
        assert_eq!(run.stdout.lines().count(), 1, "{args:?}: {}", run.stdout);
        assert_eq!(
            (run.stderr.as_str(), run.code),
            (common::PASSED_VIEW_NOTICE, Some(0))
        );
    }

    // One package: the text of go is as short as the counts.
    let one = passed_package(
        "ex.com/a",
        &[],
        &["PASS", printed, "ok  \tex.com/a\t0.150s"],
    );
    let ok = "ok  \tex.com/a\t0.150s\n";
    let run = run_fake_go(&["."], &one, "", "", 0);
    assert_eq!(run.stdout, ok);
    // Without a package argument, plain go shows what the test prints.
    for args in [&[][..], &["-cover=false"], &["-args", "-cover"]] {
        let run = run_fake_go(args, &one, "", "", 0);
        assert_eq!(run.stdout, format!("PASS\n{printed}\n{ok}"), "{args:?}");
    }
}

/// Without a package argument, go prints the coverage after `PASS`, also if a flag has a
/// value or the test binary has its own arguments.
#[cfg(unix)]
#[test]
fn a_run_of_the_folder_shows_the_coverage_that_go_prints() {
    let ok = "ok  \tex.com/a\t0.150s";
    let (coverage, other) = (
        "coverage: 25.0% of statements",
        "coverage: 1.0% of statements",
    );
    let lines = [other, "PASS", coverage, other, "teardown", ok];
    let events = passed_package("ex.com/a", &[("TestAdd", "pass")], &lines);
    let cases: String = (1..=6)
        .map(|i| format!("=== RUN   TestCase{i}\n--- PASS: TestCase{i} (0.00s)\n"))
        .collect();
    let verbose = format!("{cases}{}\n", lines.join("\n"));
    for args in [
        &["-cover"][..],
        &["-cover", "-run", "TestAdd"],
        &["-coverprofile", "c.out", "-count", "1"],
        &["--coverprofile", "c.out", "-test.run", "TestAdd"],
        &["-cover", "-args", "./x"],
        &["-v", "-cover", "-timeout", "30s"],
        // Go reads no package after a flag that it does not know.
        &["-cover", "-golden", "x"],
        &["-update", "-test.covermode=atomic", "../b"],
        &["-v", "-cover", "-golden", "x"],
    ] {
        let run = run_fake_go(args, &events, &verbose, "", 0);
        // Each line that the test prints stays. A view of verbose text is shorter
        // than the text.
        let expected = if args[0] == "-v" {
            format!(
                "pass: 6 fail: 0 skip: 0 150ms\n{other}\n{other}\nteardown\n\
                 ex.com/a\t{coverage}\n"
            )
        } else {
            format!("{other}\nPASS\n{coverage}\n{other}\nteardown\n{ok}\n")
        };
        assert_eq!(run.stdout, expected, "{args:?}");
        assert_eq!(
            (run.stderr.as_str(), run.code),
            (
                if args[0] == "-v" {
                    common::PASSED_VIEW_NOTICE
                } else {
                    ""
                },
                Some(0)
            )
        );
    }
}

/// `GOFLAGS` can ask for the coverage. Piped text does not say how go started, so its line
/// after `PASS` counts.
#[cfg(unix)]
#[test]
fn the_coverage_of_a_folder_shows_for_goflags_and_for_piped_text() {
    let coverage = "coverage: 25.0% of statements";
    let ok = "ok  \tex.com/a\t0.150s";
    let events = passed_package("ex.com/a", &[("TestAdd", "pass")], &["PASS", coverage, ok]);
    let run = |go_flags| run_fake_go_with(go_flags, &[], &events, "", "", 0).stdout;
    assert_eq!(run("-count=1 -cover"), format!("PASS\n{coverage}\n{ok}\n"));
    // Without coverage, a test printed the line, and plain go shows it.
    assert_eq!(run("-count=1"), format!("PASS\n{coverage}\n{ok}\n"));

    let home = tempfile::TempDir::new().unwrap();
    let passed: String = (0..9)
        .map(|i| format!("=== RUN   Test{i}\n--- PASS: Test{i} (0.00s)\n"))
        .collect();
    let piped = common::skim_sandboxed(home.path())
        .args(["go", "test"])
        .write_stdin(format!("{passed}PASS\n{coverage}\n{ok}\n"))
        .output()
        .unwrap();
    let shown = String::from_utf8(piped.stdout).unwrap();
    assert!(
        shown.ends_with(&format!("\nex.com/a\t{coverage}\n")),
        "{shown}"
    );
}

/// The text of a failed run has the coverage lines of go. The view of a longer run does
/// not have them, also not without the name of the package, and its hint says so.
#[cfg(unix)]
#[test]
fn a_failed_run_shows_the_coverage_as_go_does_or_the_hint() {
    let coverage = "coverage: 25.0% of statements";
    let failed = "=== RUN   TestBad\n    a_test.go:7: no\n--- FAIL: TestBad (0.00s)\nFAIL\n";
    let last = format!("{coverage}\nFAIL\tex.com/bad\t0.2s\n");
    let mut bad: String = failed
        .lines()
        .take(3)
        .map(|line| {
            let output = serde_json::to_string(&format!("{line}\n")).unwrap();
            format!("{{\"Action\":\"output\",\"Package\":\"ex.com/bad\",\"Test\":\"TestBad\",\"Output\":{output}}}\n")
        })
        .collect();
    bad += "{\"Action\":\"fail\",\"Package\":\"ex.com/bad\",\"Test\":\"TestBad\"}\n";
    for line in ["FAIL", coverage, "FAIL\\tex.com/bad\\t0.2s"] {
        bad += &format!(
            "{{\"Action\":\"output\",\"Package\":\"ex.com/bad\",\"Output\":\"{line}\\n\"}}\n"
        );
    }
    bad += "{\"Action\":\"fail\",\"Package\":\"ex.com/bad\"}\n";
    let untested = format!("\tex.com/untested\t\t{coverage}");
    let untested_events = passed_package("ex.com/untested", &[], &[&untested]);

    let short = run_fake_go(
        &["-cover", "./..."],
        &format!("{untested_events}{bad}"),
        "",
        "",
        1,
    );
    let own = failed.strip_prefix("=== RUN   TestBad\n").unwrap();
    assert_eq!(short.stdout, format!("{untested}\n{own}{last}"));

    let names: Vec<String> = (0..20).map(|i| format!("a{i}")).collect();
    let packages: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), coverage)).collect();
    let (passed, _) = covered(&packages);
    let verbose = format!(
        "=== RUN   TestAdd\n--- PASS: TestAdd (0.00s)\nPASS\n{coverage}\nok  \tex.com/a\t0.1s\t{coverage}\n"
    );
    for (args, text) in [
        (["-cover", "./..."], ""),
        (
            ["-v", "-cover"],
            &format!("{}{untested}\n{failed}{last}FAIL\n", verbose.repeat(9)),
        ),
    ] {
        let events = format!("{passed}{untested_events}{bad}");
        let run = run_fake_go(&args, &events, text, "", 1);
        assert!(run.stdout.starts_with("pass: "), "{args:?}: {}", run.stdout);
        assert!(run.stdout.contains("a_test.go:7: no"), "{}", run.stdout);
        assert!(!run.stdout.contains("coverage: "), "{}", run.stdout);
        assert!(run.stderr.contains("SKIM_PASSTHROUGH=1"), "{}", run.stderr);
        assert_eq!(run.code, Some(1));
    }
}
