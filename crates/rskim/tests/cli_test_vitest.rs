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
    assert_empty_stdin_starts_the_tool("vitest", "run --reporter=default --reporter=json");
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

#[cfg(unix)]
const PASS_SUMMARY: &str = "pass: 1 fail: 0 skip: 1\n";

#[cfg(unix)]
impl FakeVitest {
    /// Print `text` and write `report`, as vitest does, then run `end`. The script
    /// runs in the folder of the test.
    fn new(text: &str, report: &str, end: &str) -> Self {
        Self::with_steps(text, report, |report_steps| format!("{report_steps}{end}"))
    }

    /// `steps` gets the steps that write the report. It gives all steps that follow
    /// the text.
    fn with_steps(text: &str, report: &str, steps: impl FnOnce(&str) -> String) -> Self {
        let home = tempfile::TempDir::new().unwrap();
        std::fs::write(home.path().join("fake.out"), text).unwrap();
        std::fs::write(home.path().join("fake.json"), report).unwrap();
        let script = format!(
            "{}if [ -n \"$text\" ]; then cat fake.out; fi\n\
             if [ -n \"$file\" ]; then ls -ld \"${{file%/*}}\" > folder.txt; fi\n{}",
            common::VITEST_FLAGS,
            steps(&common::vitest_report_steps(home.path())),
        );
        Self::in_folder(home, "vitest", &script)
    }

    fn with_tool(tool: &str, script: &str) -> Self {
        Self::in_folder(tempfile::TempDir::new().unwrap(), tool, script)
    }

    fn in_folder(home: tempfile::TempDir, tool: &str, script: &str) -> Self {
        std::fs::create_dir(home.path().join("tmp")).unwrap();
        common::write_stub_script(home.path(), tool, script);
        Self { home }
    }

    /// The exit code, the stdout and the stderr of `skim <args>`.
    ///
    /// No run leaves a file in the project or in the folder for temporary files.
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
    let (text, _, report) = common::vitest_run("pass");
    let vitest = FakeVitest::new(&text, &report, "");

    let run = vitest.skim(&["vitest", "run"]);

    assert_eq!(run, (Some(0), PASS_SUMMARY.to_string(), String::new()));
    // No other user can read the report or put a link in its place.
    let folder = vitest.file("folder.txt");
    assert!(folder.starts_with("drwx------"), "{folder}");
}

/// The report does not have each cause, so no part of it shows: vitest prints its
/// own counts and errors.
#[cfg(unix)]
#[test]
fn a_failed_run_shows_the_text_of_vitest_and_not_its_report() {
    let (text, _, report) = common::vitest_run("to_equal");
    let vitest = FakeVitest::new(&text, &report, "echo 'a note' >&2\nexit 1\n");

    let run = vitest.skim(&["vitest", "run"]);

    assert_eq!(run, (Some(1), text, "a note\n".to_string()));
}

/// The text can be longer than a failure context, and a step after the report can
/// print a cause.
#[cfg(unix)]
#[test]
fn the_text_of_a_failed_run_shows_as_a_whole() {
    let lines: String = (0..400).map(|i| format!("line {i}\n")).collect();
    let (_, _, report) = common::vitest_run("to_equal");
    let vitest = FakeVitest::new(&lines, &report, "echo 'the teardown broke'\nexit 1\n");

    let (code, stdout, stderr) = vitest.skim(&["vitest", "run"]);

    let expected = format!("{lines}the teardown broke\n");
    assert_eq!((code, stderr.as_str()), (Some(1), ""));
    assert!(stdout == expected, "{} bytes", stdout.len());
}

/// An old vitest does not know `--outputFile`. It prints the report after its text.
#[cfg(unix)]
#[test]
fn a_report_on_stdout_gives_the_summary_of_a_run_that_passes_only() {
    for (case, code) in [("pass", 0), ("to_equal", 1)] {
        let (text, _, report) = common::vitest_run(case);
        let steps = |_: &str| format!("cat fake.json\nexit {code}\n");
        let vitest = FakeVitest::with_steps(&text, &report, steps);

        let run = vitest.skim(&["vitest", "run"]);

        let stdout = match code {
            0 => PASS_SUMMARY.to_string(),
            _ => format!("{text}{report}"),
        };
        assert_eq!(run, (Some(code), stdout, String::new()));
    }
}

/// Without a readable report, the streams of vitest show as they are.
#[cfg(unix)]
#[test]
fn a_failed_run_without_a_readable_report_shows_its_own_text() {
    let (text, _, report) = common::vitest_run("to_equal");
    let names_file = "echo \"JSON report written to $file\"\n";
    for (case, steps) in [
        ("no report", String::new()),
        (
            "not JSON",
            format!("echo '{{\"num' > \"$file\"\n{names_file}"),
        ),
        (
            "other JSON",
            format!("echo '{{}}' > \"$file\"\n{names_file}"),
        ),
        (
            "a link",
            format!("ln -s \"$PWD/fake.json\" \"$file\"\n{names_file}"),
        ),
        ("a folder", format!("mkdir \"$file\"\n{names_file}")),
    ] {
        let steps = |_: &str| format!("{steps}echo 'a broken config' >&2\nexit 3\n");
        let vitest = FakeVitest::with_steps(&text, &report, steps);

        let run = vitest.skim(&["vitest", "run"]);

        let expected = (Some(3), text.clone(), "a broken config\n".to_string());
        assert_eq!(run, expected, "{case}");
    }
}

#[cfg(unix)]
#[test]
fn a_run_that_passes_without_a_readable_report_shows_its_own_text() {
    let (text, _, _) = common::vitest_run("pass");
    let vitest = FakeVitest::new(&text, "", "");

    let run = vitest.skim(&["vitest", "run"]);

    assert_eq!(run, (Some(0), text, String::new()));
}

/// vitest does not put an error outside the tests in the report.
#[cfg(unix)]
#[test]
fn a_failed_run_with_no_failure_in_the_report_is_not_a_pass() {
    let (text, _, report) = common::vitest_run("pass");
    let end = "echo 'the coverage is too low' >&2\nexit 1\n";
    let vitest = FakeVitest::new(&text, &report, end);

    let run = vitest.skim(&["vitest", "run"]);

    let stderr = "the coverage is too low\n".to_string();
    assert_eq!(run, (Some(1), text, stderr));
}

/// The config of a project can send the report to another file (vitest 4 and 5).
#[cfg(unix)]
#[test]
fn the_line_about_another_report_file_stays() {
    let (text, _, _) = common::vitest_run("pass");
    let line = "JSON report written to /w/report.json";
    for code in [0, 1] {
        let steps = |_: &str| format!("echo '{line}'\nexit {code}\n");
        let vitest = FakeVitest::with_steps(&text, "", steps);

        let run = vitest.skim(&["vitest", "run"]);

        let expected = format!("{text}{line}\n");
        assert_eq!(run, (Some(code), expected, String::new()));
    }
}

#[cfg(unix)]
#[test]
fn a_vitest_that_a_signal_stops_leaves_no_folder() {
    let end = |_: &str| ": > \"$file\"\nkill -9 $$\n".to_string();
    let vitest = FakeVitest::with_steps("RUN v5\n", "", end);

    let (code, stdout, stderr) = vitest.skim(&["vitest", "run"]);

    assert_eq!((code, stdout.as_str()), (Some(1), "RUN v5\n"));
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

        let typed = format!("args: run {}\n", flags.join(" "));
        assert_eq!((code, stdout, stderr), (Some(1), typed, String::new()));
    }
}

/// The variables that vitest reads to find an agent. The tests can run in one.
#[cfg(unix)]
const AGENT_VARIABLES: [&str; 17] = [
    "AI_AGENT",
    "CLAUDECODE",
    "CLAUDE_CODE",
    "REPL_ID",
    "GEMINI_CLI",
    "CODEX_SANDBOX",
    "CODEX_THREAD_ID",
    "OPENCODE",
    "AUGMENT_AGENT",
    "GOOSE_PROVIDER",
    "JUNIE_DATA",
    "JUNIE_SHIM_PATH",
    "COPILOT_AGENT",
    "COPILOT_CLI",
    "CURSOR_AGENT",
    "EDITOR",
    "TERM_PROGRAM",
];

/// A folder with a copy of vitest in `node_modules`, and that `package.json`. The copy
/// starts by `node_modules/.bin/vitest`, a link as npm writes it. It fails, and it says
/// which text it gives. A version before 4.1 does not know the reporter `agent`.
#[cfg(unix)]
fn install_vitest(folder: &std::path::Path, package_json: &str, knows_agent: bool) {
    let agent = if knows_agent {
        "echo short"
    } else {
        "echo 'Failed to load custom Reporter from agent'"
    };
    let script = format!(
        "#!/bin/sh\ncase \" $* \" in\n  *' --reporter=agent '*) {agent};;\n  \
         *' --reporter=default '*) echo long;;\nesac\nexit 1\n"
    );
    let package = folder.join("node_modules/vitest");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::create_dir_all(folder.join("node_modules/.bin")).unwrap();
    std::fs::write(package.join("package.json"), package_json).unwrap();
    common::write_stub_script(&package, "vitest.mjs", &script);
    std::os::unix::fs::symlink(
        "../vitest/vitest.mjs",
        folder.join("node_modules/.bin/vitest"),
    )
    .unwrap();
}

/// The text of a failed `skim vitest run <args>` in `folder`, where only `agent` is a sign
/// of an agent. `bin` is a folder at the start of PATH.
#[cfg(unix)]
fn failed_vitest_text(
    folder: &std::path::Path,
    bin: Option<&std::path::Path>,
    agent: Option<(&str, &str)>,
    args: &[&str],
) -> String {
    let mut cmd = common::skim_sandboxed_std(folder, &common::skim_bin());
    for name in AGENT_VARIABLES {
        cmd.env_remove(name);
    }
    let system = [
        std::path::Path::new("/usr/bin"),
        std::path::Path::new("/bin"),
    ];
    cmd.args(["vitest", "run"])
        .args(args)
        .current_dir(folder)
        .env(
            "PATH",
            std::env::join_paths(bin.into_iter().chain(system)).unwrap(),
        )
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .envs(agent);
    let output = common::run_bounded(cmd);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    String::from_utf8(output.stdout).unwrap()
}

/// Plain vitest 4.1 and 5 choose the reporter `agent` in an agent. Another version can
/// stop with an error if it gets that reporter.
#[cfg(unix)]
#[test]
fn a_failed_run_shows_the_text_that_plain_vitest_chooses() {
    let agent = Some(("CLAUDECODE", "1"));
    let version = |v: &str| format!(r#"{{"name":"vitest","version":"{v}"}}"#);
    for (package_json, agent, text) in [
        (version("4.1.0"), agent, "short\n"),
        (version("4.12.3"), agent, "short\n"),
        (version("5.1.2"), Some(("AI_AGENT", "x")), "short\n"),
        (version("5.1.2"), Some(("AI_AGENT", "")), "long\n"),
        (version("5.1.2"), None, "long\n"),
        (version("4.0.18"), agent, "long\n"),
        (version("3.2.4"), agent, "long\n"),
        (version("4.1.0-beta.1"), agent, "long\n"),
        (version("6.0.0"), agent, "long\n"),
        (version("5"), agent, "long\n"),
        (version("x.y.z"), agent, "long\n"),
        ("{}".to_string(), agent, "long\n"),
        ("no JSON".to_string(), agent, "long\n"),
    ] {
        let project = tempfile::TempDir::new().unwrap();
        install_vitest(project.path(), &package_json, text == "short\n");
        let folder = project.path().join("src/a");
        std::fs::create_dir_all(&folder).unwrap();
        let bin = project.path().join("node_modules/.bin");

        let shown = failed_vitest_text(&folder, Some(&bin), agent, &[]);

        assert_eq!(shown, text, "{package_json}, {agent:?}");
    }
}

/// The reporter `agent` hides what a passed test prints. Plain vitest does not use it if
/// the config of the project chooses the reporters.
#[cfg(unix)]
#[test]
fn a_project_that_can_choose_its_reporters_does_not_get_the_short_text() {
    let config = "export default { test: { globals: true } }";
    let chooses = "export default { test: { reporters: ['default'] } }";
    let merges = "export default mergeConfig(base, {})";
    let too_large = config.to_string() + &" ".repeat(1024 * 1024);
    for (file, content, args, text) in [
        ("vitest.config.ts", config, &[][..], "short\n"),
        ("src/vite.config.mjs", config, &[], "short\n"),
        ("vitest.config.ts", chooses, &[], "long\n"),
        ("src/vite.config.mjs", chooses, &[], "long\n"),
        ("vitest.config.js", merges, &[], "long\n"),
        ("other.ts", chooses, &["--config", "../other.ts"], "long\n"),
        ("other.ts", chooses, &["--config=../other.ts"], "long\n"),
        ("b/vitest.config.ts", chooses, &["--root", "../b"], "long\n"),
        ("b/vitest.config.ts", chooses, &["-r", "../b"], "long\n"),
        ("other.ts", chooses, &["-c", "../other.ts"], "long\n"),
        // skim can not know what this config chooses: it is above the limit of 1 MiB, or
        // it is a folder, which no user can read as a file.
        ("vitest.config.ts", &too_large, &[], "long\n"),
        ("vitest.config.ts/", "", &[], "long\n"),
    ] {
        let project = tempfile::TempDir::new().unwrap();
        install_vitest(project.path(), r#"{"version":"4.1.12"}"#, true);
        let folder = project.path().join("src");
        for folder in [&folder, &project.path().join("b")] {
            std::fs::create_dir(folder).unwrap();
        }
        let config = project.path().join(file);
        if file.ends_with('/') {
            std::fs::create_dir(config).unwrap();
        } else {
            std::fs::write(config, content).unwrap();
        }
        let bin = project.path().join("node_modules/.bin");

        let shown = failed_vitest_text(&folder, Some(&bin), Some(("CLAUDECODE", "1")), args);

        assert_eq!(shown, text, "{file}: {content:.60}, {args:?}");
    }
}

/// The version is the version of the copy that starts: first the one on PATH, then the
/// one of the project.
#[cfg(unix)]
#[test]
fn the_reporter_fits_the_copy_of_vitest_that_starts() {
    let agent = Some(("CLAUDECODE", "1"));
    let new = r#"{"version":"5.1.2"}"#;
    let old = r#"{"version":"3.2.4"}"#;
    for (on_path, in_project, text) in [
        (Some(old), new, "long\n"),
        (Some(new), old, "short\n"),
        (None, new, "short\n"),
        (None, old, "long\n"),
    ] {
        let project = tempfile::TempDir::new().unwrap();
        install_vitest(project.path(), in_project, in_project == new);
        let global = tempfile::TempDir::new().unwrap();
        let bin = global.path().join("node_modules/.bin");
        if let Some(package_json) = on_path {
            install_vitest(global.path(), package_json, package_json == new);
        }

        let shown = failed_vitest_text(project.path(), on_path.map(|_| bin.as_path()), agent, &[]);

        assert_eq!(shown, text, "{on_path:?}, {in_project}");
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
