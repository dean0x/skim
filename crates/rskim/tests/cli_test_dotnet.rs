//! `skim dotnet test` from the start of the tool to the answer: the result files
//! (TRX) of a run with more than one project, and a project that runs no test.
//!
//! The fake `dotnet` prints the text of a real run. It writes the result files
//! only when skim asks for them with `--logger trx`.
#![cfg(unix)]

use std::path::Path;
use tempfile::TempDir;
mod common;

/// The folder of the solution in the recorded text.
const ROOT: &str = "/path/to/All";

/// The console text and the result files of two projects that pass.
const TWO_PROJECTS_PASS: &str = "\
Test run for /path/to/All/P1/bin/Debug/net7.0/P1.dll (.NETCoreApp,Version=v7.0)
Test run for /path/to/All/P2/bin/Debug/net7.0/P2.dll (.NETCoreApp,Version=v7.0)
Results File: /path/to/All/P1/TestResults/_host.trx

Passed!  - Failed:     0, Passed:     2, Skipped:     1, Total:     3, Duration: 1 ms - P1.dll (net7.0)
Results File: /path/to/All/P2/TestResults/_host.trx

Passed!  - Failed:     0, Passed:     3, Skipped:     0, Total:     3, Duration: 1 ms - P2.dll (net7.0)
";

fn fixture(name: &str) -> String {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cmd/test");
    std::fs::read_to_string(folder.join(name)).unwrap()
}

/// A result file with the counts, and an entry for each failed test.
fn trx(passed: usize, skipped: usize, failed: &[(&str, &str)]) -> String {
    let entries: String = failed
        .iter()
        .map(|(name, message)| {
            format!(
                "<UnitTestResult testName=\"{name}\" outcome=\"Failed\"><Output><ErrorInfo>\
                 <Message>{message}</Message></ErrorInfo></Output></UnitTestResult>"
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<TestRun><Results>{entries}</Results>\
         <ResultSummary><Counters total=\"{}\" passed=\"{passed}\" failed=\"{}\" />\
         </ResultSummary></TestRun>",
        passed + skipped + failed.len(),
        failed.len(),
    )
}

/// The text without the lines that count the tests of a project. The console
/// logger prints none of them with `verbosity=detailed`.
fn without_counts(text: &str) -> String {
    text.split_inclusive('\n')
        .filter(|line| !line.contains("  - Failed: "))
        .collect()
}

struct Shown {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    /// The text of the fake tool.
    own: String,
}

impl Shown {
    fn is_own_text(&self) -> bool {
        self.stdout.trim_end() == self.own.trim_end()
    }
}

/// One run of skim. `files` holds the path below [`ROOT`] and the text of each
/// result file.
fn run(text: &str, files: &[(&str, String)], code: i32) -> Shown {
    let dir = TempDir::new().unwrap();
    let (ready, solution) = (dir.path().join("ready"), dir.path().join("solution"));
    for folder in [&ready, &solution] {
        std::fs::create_dir(folder).unwrap();
    }
    for (path, xml) in files {
        let path = ready.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, xml).unwrap();
    }
    let own = text.replace(ROOT, solution.to_str().unwrap());
    std::fs::write(dir.path().join("text"), &own).unwrap();
    let script = format!(
        "#!/bin/sh\ncase \"$*\" in *'--logger trx') cp -R '{dir}/ready/.' '{dir}/solution';; esac\n\
         cat '{dir}/text'\nexit {code}\n",
        dir = dir.path().display(),
    );
    common::write_stub_script(dir.path(), "dotnet", &script);

    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    cmd.args(["dotnet", "test"])
        .env("PATH", common::stub_path(dir.path()))
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .current_dir(&solution);
    let output = common::run_bounded(cmd);
    Shown {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
        own,
    }
}

// ============================================================================
// The result files
// ============================================================================

#[test]
fn the_counts_of_two_result_files_are_added() {
    let files = [
        ("P1/TestResults/_host.trx", trx(2, 1, &[])),
        ("P2/TestResults/_host.trx", trx(3, 0, &[])),
    ];
    // Without the lines that count, only the files tell the result.
    for text in [
        TWO_PROJECTS_PASS.to_string(),
        without_counts(TWO_PROJECTS_PASS),
    ] {
        let shown = run(&text, &files, 0);
        assert_eq!(shown.code, Some(0));
        assert_eq!(shown.stdout, "pass: 5 fail: 0 skip: 1\n");
        assert_eq!(shown.stderr, common::PASSED_VIEW_NOTICE);
    }
}

#[test]
fn a_failed_test_in_one_of_two_result_files_shows() {
    // The text of a short run is smaller than the summary.
    let restored = "  Restored /path/to/All/P1/P1.csproj (in 90 ms).\n".repeat(60);
    let text = restored + &fixture("dotnet_two_projects_fail.txt");
    let failed = [
        ("P2.T.Bad", "values differ"),
        ("P2.T.Th(x: 2)", "wrong row"),
    ];
    let files = [
        (
            "P1/TestResults/_host_2026-12-24_03_44_56.trx",
            trx(2, 1, &[]),
        ),
        (
            "P2/TestResults/_host_2026-12-24_03_44_56.trx",
            trx(2, 0, &failed),
        ),
    ];
    let shown = run(&text, &files, 1);
    assert_eq!(shown.code, Some(1));
    let summary = "pass: 4 fail: 2 skip: 1\n FAIL: P2.T.Bad\n  values differ\n \
                   FAIL: P2.T.Th(x: 2)\n  wrong row\n\n--- failure context ---\n";
    assert!(shown.stdout.starts_with(summary), "{}", shown.stdout);
}

#[test]
fn one_missing_result_file_never_gives_the_counts_of_the_other() {
    let one_file = [("P1/TestResults/_host.trx", trx(2, 1, &[]))];

    let shown = run(TWO_PROJECTS_PASS, &one_file, 0);
    assert_eq!(shown.code, Some(0));
    assert!(shown.is_own_text(), "{}", shown.stdout);

    let shown = run(&without_counts(TWO_PROJECTS_PASS), &one_file, 0);
    assert_eq!(shown.code, Some(0));
    assert!(shown.is_own_text(), "{}", shown.stdout);
}

/// The limit is 64 files. The size limit has a unit test in `dotnet.rs`.
#[test]
fn too_many_result_files_give_the_own_text() {
    let run_with = |count: usize| {
        let paths: Vec<String> = (0..count).map(|i| format!("TestResults/{i}.trx")).collect();
        let text: String = paths
            .iter()
            .map(|path| format!("Results File: {ROOT}/{path}\n"))
            .collect();
        let files: Vec<(&str, String)> = paths
            .iter()
            .map(|path| (path.as_str(), trx(1, 0, &[])))
            .collect();
        run(&text, &files, 0)
    };
    let shown = run_with(64);
    assert_eq!(shown.stdout, "pass: 64 fail: 0 skip: 0\n");

    let shown = run_with(65);
    assert_eq!(shown.code, Some(0));
    assert!(shown.is_own_text(), "{}", shown.stdout);
}

// ============================================================================
// A project that runs no test
// ============================================================================

#[test]
fn a_passed_run_with_a_project_without_a_test_shows_its_own_text() {
    // A summary does not say that a project ran no test.
    for name in ["dotnet_filter_no_match.txt", "dotnet_no_tests.txt"] {
        let shown = run(&fixture(name), &[], 0);
        assert_eq!(shown.code, Some(0), "{name}");
        assert!(shown.is_own_text(), "{name}: {}", shown.stdout);
        assert_eq!(shown.stderr, "", "{name}");
    }
}

#[test]
fn another_line_of_a_passed_run_stays_in_the_view() {
    let files = [
        ("P1/TestResults/_host.trx", trx(2, 1, &[])),
        ("P2/TestResults/_host.trx", trx(3, 0, &[])),
    ];
    let line = "cause-of-the-state-4711";

    let few = run(&format!("{TWO_PROJECTS_PASS}{line}\n"), &files, 0);
    let many = run(
        &format!("{TWO_PROJECTS_PASS}{}", format!("{line}\n").repeat(11)),
        &files,
        0,
    );

    assert_eq!(few.stdout, format!("pass: 5 fail: 0 skip: 1\n{line}\n"));
    assert!(many.is_own_text(), "{}", many.stdout);
}

#[test]
fn a_run_without_any_test_never_reads_as_a_pass() {
    let text = "\
Test run for /path/to/All/P1/bin/Debug/net7.0/P1.dll (.NETCoreApp,Version=v7.0)
No test matches the given testcase filter `Name~X` in /path/to/All/P1/bin/Debug/net7.0/P1.dll
Results File: /path/to/All/P1/TestResults/_host.trx
";
    let shown = run(text, &[("P1/TestResults/_host.trx", trx(0, 0, &[]))], 0);
    assert_eq!(shown.code, Some(0));
    assert!(shown.is_own_text(), "{}", shown.stdout);
}

/// `TreatNoTestsAsError=true` gives exit 1, and only this line tells why.
#[test]
fn a_run_that_fails_for_a_project_without_a_test_shows_its_own_text() {
    let shown = run(&fixture("dotnet_filter_no_match.txt"), &[], 1);
    assert_eq!(shown.code, Some(1));
    assert!(shown.is_own_text(), "{}", shown.stdout);
}
