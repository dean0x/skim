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

#[test]
fn test_skim_test_vitest_stdin_pnpm_prefix() {
    let fixture = read_fixture("vitest_pnpm_prefix.json");

    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("pass: 2"))
        .stdout(predicate::str::contains("fail: 0"));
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
/// The arguments on stdout prove that skim started the tool. Each stream of the
/// tool and its exit code must come back as they are. The path of the report file
/// is different in each run, so it is not in `args`.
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
    let shown = stdout.split(" --outputFile=").next();
    assert_eq!(
        shown.map(str::trim_end),
        Some(format!("no report for: {args}").as_str())
    );
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "no test files\n");
}

#[cfg(unix)]
#[test]
fn test_vitest_with_args_does_not_read_stdin() {
    assert_empty_stdin_starts_the_tool("vitest", "run --reporter=json");
}

#[cfg(unix)]
#[test]
fn test_jest_with_args_does_not_read_stdin() {
    assert_empty_stdin_starts_the_tool("jest", "run --json");
}

// ============================================================================
// The report file
// ============================================================================

/// A fake `vitest`, the folder where it runs, and the folder for temporary files.
#[cfg(unix)]
struct FakeVitest {
    home: tempfile::TempDir,
}

/// The start of a fake that takes `--outputFile`. Without it, the report goes to
/// the project, as in vitest 5. The script runs in the folder of the test.
#[cfg(unix)]
const TAKES_OUTPUT_FILE: &str = "#!/bin/sh
file=\"$PWD/.vitest/json/output.json\"
for arg in \"$@\"; do
  case \"$arg\" in --outputFile=*) file=\"${arg#--outputFile=}\";; esac
done
mkdir -p \"${file%/*}\"
ls -ld \"${file%/*}\" > folder.txt
";

/// Write the report, and say so.
#[cfg(unix)]
const WRITES_REPORT: &str = "cp report.json \"$file\"\necho \"JSON report written to $file\"\n";

#[cfg(unix)]
const FAIL_SUMMARY: &str =
    "pass: 1 fail: 1 skip: 1\n FAIL: math > divides\n  Expected 0, received Infinity\n";

#[cfg(unix)]
const FAIL_HINT: &str = "[skim] compressed output (exit 1). SKIM_PASSTHROUGH=1 for full output.\n";

#[cfg(unix)]
impl FakeVitest {
    /// `steps` follow [`TAKES_OUTPUT_FILE`], and `report` is in `report.json`.
    fn new(report: &str, steps: &str) -> Self {
        let fake = Self::with_tool("vitest", &format!("{TAKES_OUTPUT_FILE}{steps}"));
        std::fs::write(fake.home.path().join("report.json"), report).unwrap();
        fake
    }

    fn with_tool(tool: &str, script: &str) -> Self {
        let home = tempfile::TempDir::new().unwrap();
        std::fs::create_dir(home.path().join("tmp")).unwrap();
        common::write_stub_script(home.path(), tool, script);
        Self { home }
    }

    /// The exit code, the stdout and the stderr of `skim <args>`.
    ///
    /// No run leaves a file in the project or in the folder for temporary files.
    /// Skim adds a line end to the text of a tool.
    fn skim(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let home = self.home.path();
        let mut cmd = common::skim_sandboxed_std(home, &common::skim_bin());
        cmd.args(args)
            .env("PATH", common::stub_path(home))
            .env("TMPDIR", home.join("tmp"))
            .env("SKIM_DISABLE_ANALYTICS", "1");
        let output = common::run_bounded(cmd);

        assert!(!home.join(".vitest").exists(), "a report in the project");
        let left = std::fs::read_dir(home.join("tmp")).unwrap().count();
        assert_eq!(left, 0, "a folder stays in the temporary folder");
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.home.path().join(name)).unwrap()
    }
}

#[cfg(unix)]
#[test]
fn a_report_file_gives_the_summary_of_a_run_that_passes() {
    let vitest = FakeVitest::new(&read_fixture("vitest_pass.json"), WRITES_REPORT);

    let run = vitest.skim(&["vitest", "run"]);

    let summary = "pass: 3 fail: 0 skip: 0\n".to_string();
    assert_eq!(run, (Some(0), summary, String::new()));
    // No other user can read the report or put a link in its place.
    let folder = vitest.file("folder.txt");
    assert!(folder.starts_with("drwx------"), "{folder}");
}

#[cfg(unix)]
#[test]
fn a_report_file_gives_the_test_and_the_error_of_a_failed_run() {
    let steps = format!("{WRITES_REPORT}echo 'a note' >&2\nexit 1\n");
    let vitest = FakeVitest::new(&read_fixture("vitest_fail.json"), &steps);

    let (code, stdout, stderr) = vitest.skim(&["vitest", "run"]);

    assert_eq!(code, Some(1));
    assert_eq!(stdout, FAIL_SUMMARY);
    assert_eq!(stderr, format!("{FAIL_HINT}a note\n"));
}

/// The report has all failures of the tests, and stdout can have another cause.
#[cfg(unix)]
#[test]
fn the_other_stdout_of_a_failed_run_follows_the_summary_as_a_whole() {
    let steps = format!(
        "i=0\nwhile [ $i -lt 400 ]; do echo \"line $i\"; i=$((i+1)); done\n{WRITES_REPORT}\
         echo 'the teardown broke'\nexit 1\n"
    );
    let vitest = FakeVitest::new(&read_fixture("vitest_fail.json"), &steps);

    let (code, stdout, stderr) = vitest.skim(&["vitest", "run"]);

    let lines: String = (0..400).map(|i| format!("line {i}\n")).collect();
    let expected = format!("{FAIL_SUMMARY}\n--- failure context ---\n{lines}the teardown broke\n");
    assert_eq!((code, stderr.as_str()), (Some(1), FAIL_HINT));
    assert!(stdout == expected, "{} bytes", stdout.len());
}

#[cfg(unix)]
#[test]
fn the_error_of_a_hook_shows_next_to_a_failed_test() {
    let report = r#"{"numPassedTests":0,"numFailedTests":1,"numPendingTests":0,"testResults":[
        {"name":"/w/a.test.js","status":"failed","message":"the afterAll hook broke","assertionResults":[
        {"status":"failed","fullName":"adds","failureMessages":["Expected 3"]}]}]}"#;
    let vitest = FakeVitest::new(report, &format!("{WRITES_REPORT}exit 1\n"));

    let (code, stdout, stderr) = vitest.skim(&["vitest", "run"]);

    assert_eq!((code, stderr.as_str()), (Some(1), FAIL_HINT));
    assert_eq!(
        stdout,
        "pass: 0 fail: 2 skip: 0\n FAIL: adds\n  Expected 3\n \
         FAIL: /w/a.test.js\n  the afterAll hook broke\n"
    );
}

/// An old or a wrapped vitest can print the report and write no file.
#[cfg(unix)]
#[test]
fn a_report_on_stdout_gives_the_same_summary() {
    for (fixture, code, stdout, stderr) in [
        ("vitest_pass.json", 0, "pass: 3 fail: 0 skip: 0\n", ""),
        ("vitest_fail.json", 1, FAIL_SUMMARY, FAIL_HINT),
    ] {
        let steps = format!("cat report.json\nexit {code}\n");
        let vitest = FakeVitest::new(&read_fixture(fixture), &steps);

        let run = vitest.skim(&["vitest", "run"]);

        assert_eq!(run, (Some(code), stdout.to_string(), stderr.to_string()));
    }
}

/// Without a readable report, the streams of vitest show as they are. The hint
/// tells that vitest wrote a report which does not show.
#[cfg(unix)]
#[test]
fn a_failed_run_without_a_readable_report_shows_its_own_text() {
    let names_file = "echo \"JSON report written to $file\"\n";
    for (case, steps, hint) in [
        ("no report", String::new(), ""),
        (
            "not JSON",
            format!("echo '{{\"num' > \"$file\"\n{names_file}"),
            FAIL_HINT,
        ),
        (
            "other JSON",
            format!("echo '{{}}' > \"$file\"\n{names_file}"),
            FAIL_HINT,
        ),
        (
            "a link",
            format!("ln -s \"$PWD/report.json\" \"$file\"\n{names_file}"),
            FAIL_HINT,
        ),
        (
            "a folder",
            format!("mkdir \"$file\"\n{names_file}"),
            FAIL_HINT,
        ),
    ] {
        let steps = format!("echo 'no test files'\n{steps}echo 'a broken config' >&2\nexit 3\n");
        let vitest = FakeVitest::new(&read_fixture("vitest_fail.json"), &steps);

        let (code, stdout, stderr) = vitest.skim(&["vitest", "run"]);

        assert_eq!(code, Some(3), "{case}");
        assert_eq!(stdout, "no test files\n\n", "{case}");
        let hint = hint.replace("exit 1", "exit 3");
        assert_eq!(stderr, format!("{hint}a broken config\n"), "{case}");
    }
}

#[cfg(unix)]
#[test]
fn a_run_that_passes_without_a_readable_report_shows_its_own_text() {
    let steps = "echo 'no result'\n: > \"$file\"\necho \"JSON report written to $file\"\n";
    let vitest = FakeVitest::new("", steps);

    let run = vitest.skim(&["vitest", "run"]);

    let hint = FAIL_HINT.replace("exit 1", "exit 0");
    assert_eq!(run, (Some(0), "no result\n\n".to_string(), hint));
}

/// vitest does not put an error outside the tests in the report.
#[cfg(unix)]
#[test]
fn a_failed_run_with_no_failure_in_the_report_is_not_a_pass() {
    let steps = format!("{WRITES_REPORT}echo 'the coverage is too low' >&2\nexit 1\n");
    let vitest = FakeVitest::new(&read_fixture("vitest_pass.json"), &steps);

    let (code, stdout, stderr) = vitest.skim(&["vitest", "run"]);

    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert_eq!(stderr, format!("{FAIL_HINT}the coverage is too low\n"));
}

/// The config of a project can send the report to another file (vitest 4 and 5).
#[cfg(unix)]
#[test]
fn the_line_about_another_report_file_stays() {
    let line = "JSON report written to /w/report.json";
    let vitest = FakeVitest::new("", &format!("echo '{line}'\nexit 1\n"));

    let (code, stdout, stderr) = vitest.skim(&["vitest", "run"]);

    assert_eq!((code, stdout), (Some(1), format!("{line}\n\n")));
    assert_eq!(stderr, FAIL_HINT);
}

#[cfg(unix)]
#[test]
fn a_vitest_that_a_signal_stops_leaves_no_folder() {
    let vitest = FakeVitest::new("", "echo 'RUN v5'\n: > \"$file\"\nkill -9 $$\n");

    let (code, stdout, stderr) = vitest.skim(&["vitest", "run"]);

    assert_eq!((code, stdout.as_str()), (Some(1), "RUN v5\n\n"));
    let notice = "[skim] vitest killed by signal; output may be partial — \
                  SKIM_PASSTHROUGH=1 for full output\n";
    assert_eq!(stderr, notice);
}

#[cfg(unix)]
#[test]
fn a_reporter_or_an_output_file_of_the_user_runs_as_typed() {
    for flags in [
        &["--reporter=verbose"][..],
        &["--reporter", "json"],
        &["--reporters=dot"],
        &["--outputFile=x.json"],
        &["--outputFile", "x.json"],
        &["--outputFile.json=x.json"],
        &["--output-file=x.json"],
    ] {
        let vitest = FakeVitest::with_tool("vitest", "#!/bin/sh\necho \"args: $*\"\nexit 1\n");

        let (code, stdout, stderr) = vitest.skim(&[&["vitest", "run"], flags].concat());

        let typed = format!("args: run {}\n\n", flags.join(" "));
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
        let npm = FakeVitest::with_tool("npm", "#!/bin/sh\ncat npm.txt\nexit 1\n");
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
