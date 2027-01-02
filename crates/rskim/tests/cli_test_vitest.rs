//! Integration tests for `skim vitest` subcommand (#48).
//!
//! v2.8.0: Flat dispatch — `skim vitest` replaces `skim test vitest`.

use assert_cmd::Command;
use predicates::prelude::*;
use std::path::PathBuf;
mod common;

fn fixture_path(name: &str) -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests");
    path.push("fixtures");
    path.push("cmd");
    path.push("test");
    path.push(name);
    path
}

fn read_fixture(name: &str) -> String {
    std::fs::read_to_string(fixture_path(name))
        .unwrap_or_else(|e| panic!("Failed to read fixture {name}: {e}"))
}

fn skim_cmd() -> Command {
    let mut cmd = common::skim();
    cmd.env_remove("SKIM_PASSTHROUGH");
    cmd
}

// ============================================================================
// Help output
// ============================================================================

#[test]
fn test_skim_vitest_help() {
    // v2.8.0: `skim vitest --help` — "test" is no longer a subcommand.
    //
    // Regression: use `skim_cmd()` so SKIM_PASSTHROUGH is removed and
    // the daemon guard is ACTIVE. `--help` must be treated as finite (print and
    // exit) — otherwise the guard would route `vitest --help` through
    // `run_inherited_passthrough` and exit 127 instead of printing skim's help.
    skim_cmd()
        .arg("vitest")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim vitest"));
}

// ============================================================================
// Stdin piping (Tier 1 JSON parse)
// ============================================================================

#[test]
fn test_skim_test_vitest_stdin_pass() {
    let fixture = read_fixture("vitest_pass.json");

    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("pass: 3"))
        .stdout(predicate::str::contains("fail: 0"));
}

#[test]
fn test_skim_test_vitest_stdin_fail() {
    let fixture = read_fixture("vitest_fail.json");

    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin(fixture)
        .assert()
        .failure()
        .stdout(predicate::str::contains("pass: 1"))
        .stdout(predicate::str::contains("fail: 1"))
        .stdout(predicate::str::contains("skip: 1"))
        .stdout(predicate::str::contains("math > divides"));
}

/// pnpm prints a warning before the report, so the text stays as it is.
#[test]
fn test_skim_test_vitest_stdin_pnpm_prefix() {
    let fixture = read_fixture("vitest_pnpm_prefix.json");

    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin(fixture.clone())
        .assert()
        .success()
        .stdout(fixture);
}

// ============================================================================
// Stdin piping (Tier 2 regex fallback)
// ============================================================================

#[test]
fn test_skim_test_vitest_stdin_regex_fallback() {
    let input = "Tests  5 passed | 1 failed | 6 total";

    skim_cmd()
        .args(["--debug", "vitest", "run"])
        .write_stdin(input)
        .assert()
        .failure() // fail > 0
        .stdout(predicate::str::contains("pass: 5"))
        .stdout(predicate::str::contains("fail: 1"))
        .stderr(predicate::str::contains("[skim:warning]"));
}

// ============================================================================
// Stdin piping (Tier 3 passthrough)
// ============================================================================

#[test]
fn test_skim_test_vitest_stdin_passthrough() {
    // Piped text without a line for a failure gives exit 0. The text goes to
    // stdout unchanged, and the [skim:notice] marker goes to stderr.
    let input = "completely unparseable output";

    skim_cmd()
        .args(["--debug", "vitest", "run"])
        .write_stdin(input)
        .assert()
        .success()
        .stdout(predicate::str::contains("completely unparseable output"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

// ============================================================================
// Unknown runner
// ============================================================================

// v2.8.0: "test" is no longer a subcommand — unknown tool names are now
// Unknown subcommands handled at the dispatch level. This test is removed
// because there is no "test <runner>" dispatch path anymore.

// ============================================================================
// Jest alias
// ============================================================================

#[test]
fn test_skim_test_jest_alias_works() {
    let fixture = read_fixture("vitest_pass.json");

    // `skim jest` should route to the vitest parser (compatible format)
    skim_cmd()
        .arg("jest")
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("pass: 3"));
}

// ============================================================================
// Args prevent stdin mode (regression: subprocess stdin detection bug)
// ============================================================================

/// Run `skim <tool> run` over a fake tool, with an empty stdin that is not a
/// terminal. `run` is no real argument, so skim looks at stdin first.
///
/// The arguments on stdout prove that skim started the tool with the typed command.
#[cfg(unix)]
fn assert_empty_stdin_starts_the_tool(tool: &str, args: &str) {
    let dir = tempfile::TempDir::new().unwrap();
    let script = "#!/bin/sh\necho \"no report for: $*\"\necho 'no test files' >&2\nexit 3\n";
    common::write_stub_script(dir.path(), tool, script);
    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    cmd.args([tool, "run"])
        .env("PATH", common::stub_path(dir.path()))
        .env("SKIM_DISABLE_ANALYTICS", "1");
    let output = common::run_bounded(cmd);

    assert_eq!(output.status.code(), Some(3));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout, format!("no report for: {args}\n"));
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "no test files\n");
}

#[cfg(unix)]
#[test]
fn test_vitest_with_args_does_not_read_stdin() {
    assert_empty_stdin_starts_the_tool("vitest", "run");
}

#[cfg(unix)]
#[test]
fn test_jest_with_args_does_not_read_stdin() {
    assert_empty_stdin_starts_the_tool("jest", "run");
}

// ============================================================================
// The text of the run
// ============================================================================

/// A fake tool and the folder where it runs.
#[cfg(unix)]
struct FakeTool {
    home: tempfile::TempDir,
}

#[cfg(unix)]
impl FakeTool {
    fn new(tool: &str, script: &str) -> Self {
        let home = tempfile::TempDir::new().unwrap();
        common::write_stub_script(home.path(), tool, script);
        Self { home }
    }

    /// A fake `vitest` that prints `text` and then runs `end`.
    fn vitest(text: &str, end: &str) -> Self {
        let fake = Self::new("vitest", &format!("#!/bin/sh\ncat fake.out\n{end}\n"));
        std::fs::write(fake.home.path().join("fake.out"), text).unwrap();
        fake
    }

    /// The exit code, the stdout and the stderr of `skim <args>`.
    fn skim(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let home = self.home.path();
        let mut cmd = common::skim_sandboxed_std(home, &common::skim_bin());
        cmd.args(args)
            .env("PATH", common::stub_path(home))
            .env("SKIM_DISABLE_ANALYTICS", "1");
        let output = common::run_bounded(cmd);
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }
}

#[cfg(unix)]
#[test]
fn the_text_of_a_run_that_passes_gives_the_summary() {
    let (text, _, _) = common::vitest_run("pass");
    let vitest = FakeTool::vitest(&text, "");

    let run = vitest.skim(&["vitest", "run"]);

    let summary = "pass: 1 fail: 0 skip: 1\n".to_string();
    assert_eq!(
        run,
        (Some(0), summary, common::PASSED_VIEW_NOTICE.to_string())
    );
}

#[cfg(unix)]
#[test]
fn a_failed_run_shows_the_text_of_vitest() {
    let (text, _, _) = common::vitest_run("to_equal");
    let vitest = FakeTool::vitest(&text, "echo 'a note' >&2\nexit 1");

    let run = vitest.skim(&["vitest", "run"]);

    assert_eq!(run, (Some(1), text, "a note\n".to_string()));
}

/// The text can be longer than a failure context.
#[cfg(unix)]
#[test]
fn the_text_of_a_failed_run_shows_as_a_whole() {
    let lines: String = (0..400).map(|i| format!("line {i}\n")).collect();
    let vitest = FakeTool::vitest(&lines, "echo 'the teardown broke'\nexit 1");

    let (code, stdout, stderr) = vitest.skim(&["vitest", "run"]);

    let expected = format!("{lines}the teardown broke\n");
    assert_eq!((code, stderr.as_str()), (Some(1), ""));
    assert!(stdout == expected, "{} bytes", stdout.len());
}

/// The config of a project can send a report to a file, and vitest names it.
#[cfg(unix)]
#[test]
fn the_line_about_a_report_file_stays() {
    let (text, _, _) = common::vitest_run("pass");
    let line = "JSON report written to /w/report.json";
    for (code, expected) in [
        // A passed run keeps the line below its summary.
        (0, format!("pass: 1 fail: 0 skip: 1\n{line}\n")),
        (1, format!("{text}{line}\n")),
    ] {
        let vitest = FakeTool::vitest(&text, &format!("echo '{line}'\nexit {code}"));

        let run = vitest.skim(&["vitest", "run"]);

        let notice = if code == 0 {
            common::PASSED_VIEW_NOTICE
        } else {
            ""
        };
        assert_eq!(run, (Some(code), expected, notice.to_string()));
    }
}

/// skim adds no reporter and no flag, so vitest makes its own choices.
#[cfg(unix)]
#[test]
fn the_tool_gets_the_typed_arguments() {
    for flags in [
        &[][..],
        &["--reporter=verbose"],
        &["--reporter", "json"],
        &["--outputFile=x.json"],
    ] {
        let vitest = FakeTool::new("vitest", "#!/bin/sh\necho \"args: $*\"\nexit 1\n");

        let (code, stdout, stderr) = vitest.skim(&[&["vitest", "run"], flags].concat());

        let typed = [&["args: run"], flags].concat().join(" ") + "\n";
        assert_eq!((code, stdout, stderr), (Some(1), typed, String::new()));
    }
}

/// Skim cannot add a flag to the script, so vitest prints its text. If the script
/// asks for JSON, vitest 5 prints only the path of the report.
#[cfg(unix)]
#[test]
fn a_failed_npm_script_shows_the_stdout_of_vitest() {
    let text = "
 RUN  v5.1.2 /w

 ❯ a.test.js (2 tests | 1 failed) 5ms
   × divides 3ms

 Test Files  1 failed (1)
      Tests  1 failed | 1 passed (2)

⎯⎯⎯⎯⎯⎯⎯ Failed Tests 1 ⎯⎯⎯⎯⎯⎯⎯

 FAIL  a.test.js > divides
AssertionError: expected 2 to be 3 // Object.is equality
";
    let path = "JSON report written to /w/.vitest/json/output.json\n";
    for (script, vitest_prints) in [("vitest run", text), ("vitest run --reporter=json", path)] {
        let npm_prints = format!("\n> app@1.0.0 test\n> {script}\n\n{vitest_prints}");
        let npm = FakeTool::new("npm", "#!/bin/sh\ncat npm.txt\nexit 1\n");
        let home = npm.home.path();
        std::fs::write(home.join("npm.txt"), &npm_prints).unwrap();
        let package = format!(r#"{{"scripts":{{"test":"{script}"}}}}"#);
        std::fs::write(home.join("package.json"), package).unwrap();

        for args in [&["npm", "test"][..], &["npm", "run", "test"]] {
            let (code, stdout, _) = npm.skim(args);

            assert_eq!(code, Some(1), "{args:?} {script}");
            assert_eq!(stdout.trim_end(), npm_prints.trim_end(), "{args:?}");
        }
    }
}
