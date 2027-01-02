//! Check the filter-to-wrapper transition on the explicit CLI surface.
#![cfg(unix)]

mod common;

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Output, Stdio};
use std::thread;
use std::time::Duration;

// The writer stays open for the whole run, so a skim that waits for EOF still
// fails this bound. The exact notice proves the 300 ms path. The bound has
// room for a slow start under suite load.
const QUERY_BOUND: Duration = Duration::from_secs(5);
const LATE: Duration = Duration::from_millis(650);
const NOTICE: &str = "[skim] no stdin data within 300 ms; ran the tool with stdin set to null.\n";
const TOOL_OUTPUT: &[u8] = b"child output\n";

fn run(home: &Path, args: &[&str], stdin: impl Into<Stdio>, bound: Duration) -> Output {
    let mut cmd = common::skim_sandboxed_std(home, &common::skim_bin());
    let passthrough = args.last() == Some(&"--passthrough");
    let args = if passthrough {
        &args[..args.len() - 1]
    } else {
        args
    };
    cmd.args(args)
        .env(
            "PATH",
            format!("{}:{}", home.display(), common::hermetic_path()),
        )
        .stdin(stdin.into());
    if passthrough {
        cmd.env("SKIM_PASSTHROUGH", "1");
    }
    common::run_bounded_with_stdin(cmd, bound)
}

fn stub(home: &Path, tool: &str) {
    common::write_stub_script(
        home,
        tool,
        "#!/bin/sh\nprintf 'run\\n' >> calls\nprintf 'child output\\n'\n",
    );
}

fn assert_one_run(home: &Path, output: &Output) {
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(home.join("calls")).unwrap(), b"run\n");
    assert_eq!(output.stdout, TOOL_OUTPUT);
}

#[test]
fn silent_npm_ls_runs_once_with_one_notice() {
    let home = tempfile::tempdir().unwrap();
    stub(home.path(), "npm");
    let (reader, _writer) = io::pipe().unwrap();
    let out = run(home.path(), &["npm", "ls"], reader, QUERY_BOUND);
    assert_one_run(home.path(), &out);
    assert_eq!(out.stderr, NOTICE.as_bytes());
}

#[test]
fn silent_file_and_package_queries_run_once() {
    for args in [
        &["ls"][..],
        &["tree"],
        &["pip", "list"],
        &["npm", "list"],
        &["npm", "outdated"],
        &["pnpm", "outdated"],
        &["yarn", "outdated"],
    ] {
        let home = tempfile::tempdir().unwrap();
        stub(home.path(), args[0]);
        let (reader, _writer) = io::pipe().unwrap();
        let out = run(home.path(), args, reader, QUERY_BOUND);
        assert_one_run(home.path(), &out);
        assert_eq!(out.stderr, NOTICE.as_bytes(), "{args:?}");
    }
}

#[test]
fn silent_socket_preserves_ls_stream_bytes() {
    for args in [&["ls"][..], &["ls", "--passthrough"]] {
        let home = tempfile::tempdir().unwrap();
        common::write_stub_script(
            home.path(),
            "ls",
            "#!/bin/sh\ntest /dev/null -ef /dev/fd/0 || exit 8\nprintf 'child\\377\\n'\n",
        );
        let (reader, _writer) = UnixStream::pair().unwrap();
        let out = run(home.path(), args, OwnedFd::from(reader), QUERY_BOUND);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"child\xff\n", "{args:?}");
        assert_eq!(out.stderr, NOTICE.as_bytes());
    }
}

#[test]
fn late_socket_data_does_not_reach_the_child() {
    let home = tempfile::tempdir().unwrap();
    common::write_stub_script(
        home.path(),
        "npm",
        "#!/bin/sh\n: > started\nif IFS= read -r line; then exit 9; fi\ntest /dev/null -ef /dev/fd/0 || exit 8\nprintf 'null stdin\\n'\n",
    );
    let (reader, mut writer) = UnixStream::pair().unwrap();
    let started = home.path().join("started");
    let sender = thread::spawn(move || {
        // Send data only after the tool starts, and exit if it never starts.
        for _ in 0..200 {
            if started.exists() {
                let _ = writer.write_all(b"late data\n");
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
    });
    let out = run(
        home.path(),
        &["npm", "ls"],
        OwnedFd::from(reader),
        common::RUN_TIMEOUT,
    );
    sender.join().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"null stdin\n");
    assert_eq!(out.stderr, NOTICE.as_bytes());
}

#[test]
fn ready_pipe_data_keeps_the_filter_role() {
    let home = tempfile::tempdir().unwrap();
    stub(home.path(), "npm");
    stub(home.path(), "ls");
    let fixture = include_bytes!("fixtures/cmd/pkg/npm_ls.json");
    let (reader, mut writer) = io::pipe().unwrap();
    writer.write_all(fixture).unwrap();
    drop(writer);
    let out = run(home.path(), &["npm", "ls"], reader, QUERY_BOUND);
    assert!(out.status.success(), "{out:?}");
    assert!(
        std::str::from_utf8(&out.stdout)
            .unwrap()
            .contains("4 total")
    );
    assert_eq!(out.stderr, common::PASSED_VIEW_NOTICE.as_bytes());
    let (reader, mut writer) = io::pipe().unwrap();
    writer.write_all(fixture).unwrap();
    drop(writer);
    let out = run(home.path(), &["ls", "--passthrough"], reader, QUERY_BOUND);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, fixture);
    assert!(out.stderr.is_empty(), "{out:?}");
    assert!(!home.path().join("calls").exists());
}

#[test]
fn dev_null_regular_file_and_closed_pipe_keep_their_roles() {
    let home = tempfile::tempdir().unwrap();
    stub(home.path(), "ls");
    let file = home.path().join("listing");
    fs::write(&file, b"file contents\n").unwrap();
    let (reader, writer) = io::pipe().unwrap();
    drop(writer);
    for (input, expected) in [
        (Stdio::null(), TOOL_OUTPUT),
        (
            Stdio::from(File::open(file).unwrap()),
            &b"file contents\n"[..],
        ),
        (Stdio::from(reader), TOOL_OUTPUT),
    ] {
        let out = run(home.path(), &["ls"], input, QUERY_BOUND);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, expected);
        assert!(out.stderr.is_empty(), "{out:?}");
    }
    assert_eq!(fs::read(home.path().join("calls")).unwrap(), b"run\nrun\n");
}

#[test]
fn formatter_waits_for_eof_before_it_runs() {
    let home = tempfile::tempdir().unwrap();
    stub(home.path(), "ruff");
    // Start skim once before the pipe test so a cold start does not hide an early run.
    let version = run(
        home.path(),
        &["--version"],
        Stdio::null(),
        common::RUN_TIMEOUT,
    );
    assert!(version.status.success(), "{version:?}");
    let (reader, writer) = io::pipe().unwrap();
    let out = thread::scope(|scope| {
        let command = scope.spawn(|| {
            run(
                home.path(),
                &["ruff", "format"],
                reader,
                common::RUN_TIMEOUT,
            )
        });
        thread::sleep(LATE);
        let started_early = home.path().join("calls").exists();
        drop(writer);
        let out = command.join().unwrap();
        assert!(!started_early, "formatter ran before stdin closed");
        out
    });
    assert_one_run(home.path(), &out);
    assert!(out.stderr.is_empty(), "{out:?}");
}

#[test]
fn env_and_printenv_wait_for_late_data_and_mask_it() {
    for tool in ["env", "printenv"] {
        let home = tempfile::tempdir().unwrap();
        stub(home.path(), "env");
        stub(home.path(), "printenv");
        let (reader, mut writer) = io::pipe().unwrap();
        let out = thread::scope(|scope| {
            let command = scope.spawn(|| {
                run(
                    home.path(),
                    &[tool, "--passthrough"],
                    reader,
                    common::RUN_TIMEOUT,
                )
            });
            thread::sleep(LATE);
            writer.write_all(b"SAMPLE_TOKEN=fixture-value\n").unwrap();
            drop(writer);
            command.join().unwrap()
        });
        assert!(out.status.success(), "{out:?}");
        let stdout = std::str::from_utf8(&out.stdout).unwrap();
        assert!(stdout.contains("SAMPLE_TOKEN=***"), "{out:?}");
        assert!(!stdout.contains("fixture-value"));
        assert!(out.stderr.is_empty(), "{out:?}");
        assert!(!home.path().join("calls").exists());
    }
}

/// Commands that read piped text to its end, with the name of the tool.
const FILTER_ROUTES: &[(&[&str], &str)] = &[
    (&["pytest"], "pytest"),
    (&["cargo", "test"], "cargo"),
    (&["go", "test"], "go"),
    (&["swift", "test"], "swift"),
    (&["vitest", "run"], "vitest"),
    (&["npm", "test"], "npm"),
    (&["npm", "install"], "npm"),
    (&["gh", "run", "watch"], "gh"),
    (&["ruff", "format"], "ruff"),
    (&["printenv"], "printenv"),
    // Under the escape hatch only these read piped text. The other tools start
    // at once with the stdin of the caller.
    (&["pytest", "--passthrough"], "pytest"),
    (&["cargo", "test", "--passthrough"], "cargo"),
    (&["go", "test", "--passthrough"], "go"),
    (&["swift", "test", "--passthrough"], "swift"),
    (&["vitest", "run", "--passthrough"], "vitest"),
    (&["printenv", "--passthrough"], "printenv"),
];

/// The tool ends with 7 if its stdin is not `/dev/null`, else with 3.
const NULL_STDIN_STUB: &str = "#!/bin/sh\nprintf 'run\\n' >> calls\ntest /dev/null -ef /dev/fd/0 || exit 7\nprintf 'cause of the stop\\n' >&2\nexit 3\n";

#[test]
fn silent_socket_starts_the_tool_of_each_filter_route() {
    // Each run waits for the window, so the routes run side by side.
    thread::scope(|scope| {
        for (args, tool) in FILTER_ROUTES {
            scope.spawn(move || {
                let home = tempfile::tempdir().unwrap();
                common::write_stub_script(home.path(), tool, NULL_STDIN_STUB);
                let (reader, _writer) = UnixStream::pair().unwrap();
                let stdin = OwnedFd::from(reader);
                let out = run(home.path(), args, stdin, common::RUN_TIMEOUT);
                assert_eq!(out.status.code(), Some(3), "{args:?}: {out:?}");
                let calls = fs::read(home.path().join("calls")).unwrap();
                assert_eq!(calls, b"run\n", "{args:?}: {out:?}");
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert_eq!(stderr.matches(NOTICE).count(), 1, "{args:?}: {out:?}");
            });
        }
    });
}

#[test]
fn socket_with_a_report_keeps_the_filter_role() {
    let report = b"============ 2 passed in 0.01s ============\n";
    let home = tempfile::tempdir().unwrap();
    stub(home.path(), "pytest");
    let (reader, mut writer) = UnixStream::pair().unwrap();
    // The first part is there at the start. The end comes after the window.
    let (first, rest) = report.split_at(20);
    writer.write_all(first).unwrap();
    let out = thread::scope(|scope| {
        let command = scope.spawn(|| {
            run(
                home.path(),
                &["pytest"],
                OwnedFd::from(reader),
                common::RUN_TIMEOUT,
            )
        });
        thread::sleep(LATE);
        writer.write_all(rest).unwrap();
        drop(writer);
        command.join().unwrap()
    });
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("2 passed")
            || String::from_utf8_lossy(&out.stdout).contains("pass: 2"),
        "{out:?}"
    );
    assert!(
        !String::from_utf8_lossy(&out.stderr).contains(NOTICE),
        "{out:?}"
    );
    assert!(!home.path().join("calls").exists());
}

#[test]
fn slow_pipe_keeps_the_filter_role() {
    for args in [&["pytest"][..], &["pytest", "--passthrough"]] {
        let home = tempfile::tempdir().unwrap();
        stub(home.path(), "pytest");
        let (reader, mut writer) = io::pipe().unwrap();
        let out = thread::scope(|scope| {
            let command = scope.spawn(|| run(home.path(), args, reader, common::RUN_TIMEOUT));
            thread::sleep(LATE);
            writer
                .write_all(b"============ 2 passed in 0.01s ============\n")
                .unwrap();
            drop(writer);
            command.join().unwrap()
        });
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("2 passed") || stdout.contains("pass: 2"),
            "{args:?}: {out:?}"
        );
        assert!(
            !String::from_utf8_lossy(&out.stderr).contains(NOTICE),
            "{out:?}"
        );
        assert!(!home.path().join("calls").exists(), "{args:?}: {out:?}");
    }
}
