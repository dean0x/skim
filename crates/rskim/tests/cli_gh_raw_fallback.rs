//! `skim gh` starts `gh` one time, with the words that the user typed.
//!
//! `gh` creates and changes things, so a second start can do a change two times.
//! With `--exit-status` the exit code is the answer, and each byte stays.

#![cfg(unix)]

mod common;

use std::os::unix::process::CommandExt as _;

const SCREENS: &str = "Refreshing run status every 3 seconds. Press Ctrl+C to quit.\n\n\
X main CI · 451\nTriggered via push about 1 minute ago\n\nJOBS\nX test in 7s (ID 9)\n\n\
X main CI · 451\nTriggered via push about 1 minute ago\n\nJOBS\nX test in 7s (ID 9)\n\n";
const NOTE: &str = "a note of gh\n";

/// Run skim as `skim gh <args>`, or as the PATH wrapper `gh <args>`, over a `gh` that
/// prints [`SCREENS`] and [`NOTE`] and fails.
///
/// Gives the run of skim, and the arguments of each start of `gh`.
fn run_of_a_failed_workflow(wrapper: bool, args: &[&str]) -> (std::process::Output, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{dir}/calls.log'\n\
         printf '%s' '{SCREENS}'\nprintf '%s' '{NOTE}' >&2\nexit 1\n",
        dir = dir.path().display(),
    );
    common::write_stub_script(dir.path(), "gh", &script);

    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    if wrapper {
        cmd.arg0("gh");
    } else {
        cmd.arg("gh");
    }
    cmd.args(args).env("PATH", common::stub_path(dir.path()));
    let run = common::run_bounded(cmd);
    let calls = std::fs::read_to_string(dir.path().join("calls.log")).unwrap();
    (run, calls)
}

#[test]
fn a_command_that_changes_data_starts_one_time() {
    for args in [
        &["pr", "create", "--fill"][..],
        &["api", "repos/o/r/issues", "-X", "POST"],
        &["issue", "close", "93"],
    ] {
        let (_, calls) = run_of_a_failed_workflow(false, args);
        assert_eq!(calls, format!("{}\n", args.join(" ")));
    }
}

#[test]
fn a_command_with_exit_status_runs_as_typed_and_keeps_its_exit_code() {
    for args in [
        &["run", "view", "451", "--exit-status"][..],
        &["run", "view", "--exit-status", "451"],
        &["run", "view", "451", "--exit-status=true"],
        &["run", "view", "--job", "9", "--exit-status"],
        &["run", "watch", "451", "--exit-status"],
        &["run", "watch", "--exit-status=true", "451"],
    ] {
        for wrapper in [false, true] {
            let (run, calls) = run_of_a_failed_workflow(wrapper, args);
            let name = format!("wrapper: {wrapper}, {args:?}");
            assert_eq!(run.status.code(), Some(1), "{name}");
            assert_eq!(String::from_utf8_lossy(&run.stdout), SCREENS, "{name}");
            assert_eq!(String::from_utf8_lossy(&run.stderr), NOTE, "{name}");
            assert_eq!(calls, format!("{}\n", args.join(" ")), "{name}");
        }
    }
}

/// After `--` it is an argument, so the view of `run watch` shows as without it.
#[test]
fn exit_status_after_the_separator_is_no_flag() {
    for wrapper in [false, true] {
        let args = ["run", "watch", "451", "--", "--exit-status"];
        let (run, _) = run_of_a_failed_workflow(wrapper, &args);
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert_eq!(run.status.code(), Some(1));
        assert!(
            stdout.contains("1 refreshes omitted"),
            "{wrapper}: {stdout}"
        );
    }
}
