//! `skim gh` never hides what `gh` prints.
//!
//! Only `gh run watch` has a view: it leaves out the screens that a later screen
//! replaces. Each other command gives the output of the typed command. All data here
//! is invented; `gh` is a stand-in program.

#![cfg(unix)]

mod common;

use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::Output;

/// Start `skim gh <args>`, or the PATH wrapper `gh <args>`, over a stand-in `gh`.
fn run_gh(dir: &Path, wrapper: bool, args: &[&str]) -> Output {
    let mut cmd = common::skim_sandboxed_std(dir, &common::skim_bin());
    if wrapper {
        cmd.arg0("gh");
    } else {
        cmd.arg("gh");
    }
    cmd.args(args)
        .env("PATH", common::stub_path(dir))
        .env("GH_CALL_LOG", dir.join("calls.log"));
    common::run_bounded(cmd)
}

/// The argument list of each start of `gh`, one for each line.
fn calls(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("calls.log")).unwrap_or_default()
}

/// A `gh` that prints `typed` for the typed command and other data for `--json`.
fn install_gh(dir: &Path, typed: &str, stderr: &str, code: i32) {
    std::fs::write(dir.join("typed"), typed).unwrap();
    std::fs::write(dir.join("stderr"), stderr).unwrap();
    let dir_text = dir.display();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$GH_CALL_LOG\"\n\
         for a in \"$@\"; do if [ \"$a\" = --json ]; then\n\
         printf '%s' '{{\"databaseId\":451,\"number\":7,\"state\":\"OPEN\",\"title\":\"t\",\"jobs\":[]}}'\n\
         exit 0; fi; done\n\
         cat '{dir_text}/typed'\ncat '{dir_text}/stderr' >&2\nexit {code}\n"
    );
    common::write_stub_script(dir, "gh", &script);
}

/// Each command gives the bytes of the typed command, its stderr and its exit code, from
/// one start of `gh`.
fn assert_as_typed(args: &[&str], typed: &str, stderr: &str, code: i32) {
    for wrapper in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        install_gh(dir.path(), typed, stderr, code);
        let run = run_gh(dir.path(), wrapper, args);
        let name = format!("wrapper: {wrapper}, {args:?}");
        assert_eq!(String::from_utf8_lossy(&run.stdout), typed, "{name}");
        assert_eq!(String::from_utf8_lossy(&run.stderr), stderr, "{name}");
        assert_eq!(run.status.code(), Some(code), "{name}");
        assert_eq!(calls(dir.path()), format!("{}\n", args.join(" ")), "{name}");
    }
}

const FAILED_RUN: &str = "X main CI #7 · 451\nTriggered via push about 2 hours ago\n\n\
JOBS\nX build in 8s (ID 9)\n  ✓ Set up job\n  X Run make\n  - Post job\n\n\
ANNOTATIONS\nX Process completed with exit code 2.\nbuild: .github#14\n\n\
X Option 'target' is no longer valid.\nbuild: config.json#6\n\n\n\
To see what failed, try: gh run view 451 --log-failed\n";

/// The file and line of an annotation are only in the typed output.
#[test]
fn run_view_keeps_the_annotations() {
    assert_as_typed(&["run", "view", "451"], FAILED_RUN, "", 0);
}

#[test]
fn run_view_log_failed_gives_the_whole_log() {
    let log = "build\tRun make\t2026-01-02T03:04:05.000Z cc -o app app.c\n\
               build\tRun make\t2026-01-02T03:04:06.000Z app.c:3: unknown type name 'u42'\n\
               build\tRun make\t2026-01-02T03:04:07.000Z ##[error]Process completed with exit code 2.\n";
    assert_as_typed(&["run", "view", "451", "--log-failed"], log, "", 0);
    assert_as_typed(&["run", "view", "--job", "9", "--log"], log, "", 0);
}

#[test]
fn pr_checks_keeps_cancelled_and_skipped_rows() {
    let rows = "unit\tfail\t1m2s\thttps://ci.example.test/1\t\n\
                deploy\tskipping\t0\thttps://ci.example.test/2\t\n\
                e2e\tcancel\t3s\thttps://ci.example.test/3\trunner lost\n\
                lint\tpass\t9s\thttps://ci.example.test/4\t\n";
    for code in [1, 8] {
        assert_as_typed(&["pr", "checks", "7"], rows, "", code);
    }
}

#[test]
fn view_commands_give_the_typed_text() {
    let comments = "author:\tana\nassociation:\tmember\nedited:\tfalse\nstatus:\tnone\n--\n\
                    > the old text\nNo, the cause is the lock order.\n--\n";
    assert_as_typed(&["pr", "view", "7", "--comments"], comments, "", 0);
    assert_as_typed(&["issue", "view", "7", "--comments"], comments, "", 0);
    let release = "title:\tv1.2.0\ntag:\tv1.2.0\ndraft:\ttrue\nprerelease:\ttrue\n--\nNotes.\n";
    assert_as_typed(&["release", "view", "v1.2.0"], release, "a note of gh\n", 0);
}

#[test]
fn list_commands_keep_each_column() {
    let row = "7\tFix the lock order\tfix/locks\tOPEN\t2026-01-02T03:04:05Z\n";
    let table = row.repeat(40);
    assert_as_typed(&["pr", "list"], &table, "", 0);
    assert_as_typed(&["issue", "list", "--limit", "40"], &table, "", 0);
    assert_as_typed(&["run", "list"], &table, "", 0);
    assert_as_typed(&["release", "list"], &table, "", 0);
}

#[test]
fn api_gives_each_field_of_each_item() {
    let items = r#"[{"sha":"a1","commit":{"message":"one"}},{"sha":"b2","commit":{"message":"two"}},{"sha":"c3","commit":{"message":"three"}}]"#;
    assert_as_typed(&["api", "repos/o/r/commits"], items, "", 0);
    assert_as_typed(&["api", "repos/o/r/issues", "-X", "POST"], items, "", 0);
}

/// Piped text with no words to run has nothing to start: it comes back as it is.
#[test]
fn piped_text_comes_back_as_it_is() {
    let text = r#"[{"number":7,"title":"t","state":"OPEN"}]"#;
    for args in [&["gh"][..], &["gh", "api"]] {
        common::skim()
            .args(args)
            .write_stdin(text)
            .assert()
            .success()
            .stdout(text);
    }
}

#[test]
fn only_run_watch_is_rewritten() {
    for command in [
        "gh run view 451",
        "gh run list",
        "gh pr checks 7",
        "gh pr view 7",
        "gh pr list",
        "gh issue view 7",
        "gh issue list",
        "gh release view v1",
        "gh release list",
        "gh api repos/o/r",
    ] {
        common::skim()
            .args(["rewrite", command])
            .assert()
            .code(1)
            .stdout("");
    }
    common::skim()
        .args(["rewrite", "gh run watch 451"])
        .assert()
        .success()
        .stdout("skim gh run watch 451\n");
}

// ============================================================================
// gh run watch
// ============================================================================

const BANNER: &str = "Refreshing run status every 3 seconds. Press Ctrl+C to quit.\n\n";

/// One screen of `gh run watch`, as `gh` prints it into a pipe.
fn screen(symbol: &str, jobs: &str, annotations: &str) -> String {
    let mut text = format!(
        "{symbol} main CI o/r#5 · 451\nTriggered via push about 2 minutes ago\n\nJOBS\n{jobs}\n"
    );
    if !annotations.is_empty() {
        text.push_str(&format!("\nANNOTATIONS\n{annotations}\n"));
    }
    text
}

const RUNNING: &str = "* build (ID 9)\n  ✓ Set up job\n  * Run make";
const DONE: &str = "X build in 1m4s (ID 9)\n  ✓ Set up job\n  X Run make";
const ANNOTATION: &str = "X Process completed with exit code 2.\nbuild: .github#14\n";
const WARNING: &str = "! The cache key is not set.\nbuild: ci.yml#3\n";

/// The last screen is the answer. It comes out byte for byte, after one line for each
/// change of a job and after the count of the screens that are left out.
#[test]
fn run_watch_gives_the_last_screen_and_each_job_change() {
    let last = screen("X", DONE, ANNOTATION);
    let running = format!("{BANNER}{}", screen("*", RUNNING, ""));
    let stream = format!("{}{last}", running.repeat(30));
    for wrapper in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        install_gh(dir.path(), &stream, "", 0);
        let run = run_gh(dir.path(), wrapper, &["run", "watch", "451"]);
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert_eq!(run.status.code(), Some(0), "{stdout}");
        assert_eq!(
            stdout,
            format!(
                "* build (ID 9)\n[skim] 30 refreshes omitted (1 of 31 shown) — \
                 SKIM_PASSTHROUGH=1 for full output\n{last}"
            )
        );
    }
}

/// `gh` can leave an annotation out of a later screen. It stays in the view, with its
/// file and line, and it is not a job.
#[test]
fn run_watch_keeps_an_annotation_that_a_later_screen_drops() {
    let first = format!("{BANNER}{}", screen("*", RUNNING, WARNING));
    let last = screen("X", DONE, ANNOTATION);
    let dir = tempfile::tempdir().unwrap();
    install_gh(dir.path(), &format!("{first}{first}{last}"), "", 0);
    let run = run_gh(dir.path(), false, &["run", "watch", "451"]);
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(
        stdout
            .matches("! The cache key is not set.\nbuild: ci.yml#3\n")
            .count(),
        1
    );
    assert_eq!(stdout.matches("build: .github#14").count(), 1, "{stdout}");
    assert!(!stdout.contains("FAILED"), "{stdout}");
}

/// A line that skim does not know stays. A note with no line end comes before the next
/// screen on the same line, as `gh` writes it.
#[test]
fn run_watch_keeps_a_line_that_it_does_not_know() {
    let note = "requesting annotations returned 403 Forbidden";
    let first = format!("{BANNER}{}\nANNOTATIONS\n{note}", screen("*", RUNNING, ""));
    let second = format!(
        "{BANNER}{}new words of a later gh\n",
        screen("*", RUNNING, "")
    );
    let last = screen("X", DONE, "");
    let dir = tempfile::tempdir().unwrap();
    install_gh(dir.path(), &format!("{first}{second}{last}"), "", 0);
    let run = run_gh(dir.path(), false, &["run", "watch", "451"]);
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains(&format!("{note}\n")), "{stdout}");
    assert!(stdout.contains("new words of a later gh\n"), "{stdout}");
    assert!(stdout.ends_with(&last), "{stdout}");
    assert!(!stdout.contains("Refreshing run status"), "{stdout}");
}

/// A run that ended before the watch gives one line, and the line stays.
#[test]
fn run_watch_of_a_completed_run_gives_the_line_of_gh() {
    let line = "Run CI (451) has already completed with 'failure'\n";
    assert_as_typed(&["run", "watch", "451"], line, "", 0);
}

/// The stderr of `gh` shows byte for byte, next to the last screen that arrived.
#[test]
fn run_watch_keeps_stderr_and_the_exit_code() {
    let stream = format!("{BANNER}{}", screen("*", RUNNING, ""));
    let error = "failed to get run: HTTP 502: Bad Gateway\n";
    let dir = tempfile::tempdir().unwrap();
    install_gh(dir.path(), &stream, error, 1);
    let run = run_gh(dir.path(), false, &["run", "watch", "451"]);
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(run.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&run.stderr), error);
    assert!(stdout.contains("  * Run make\n"), "{stdout}");
}
