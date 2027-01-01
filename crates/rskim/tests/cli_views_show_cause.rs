//! A short view of a run that passed never hides a cause.
//!
//! - A line that the parser does not know stays in the output.
//! - The stderr of the tool shows.
//! - Skim serves a view only if its parser proved each line that it leaves out.
#![cfg(unix)]

use std::io::Write;
use std::process::{Output, Stdio};

use tempfile::TempDir;
mod common;

/// The line that names the cause. It has no word such as `error`, so a parser
/// can not find it with a list of words.
const CAUSE: &str = "cause-of-the-state-4711";

/// Run `skim <argv>` with a fake `tool` that prints `stdout` and `stderr` and ends
/// with code 0.
fn skim_with_stub(tool: &str, stdout: &str, stderr: &str, argv: &[&str]) -> Output {
    let dir = TempDir::new().expect("tempdir");
    common::make_stub(dir.path(), tool, stdout, stderr, 0);
    common::skim_sandboxed_std(dir.path(), &common::skim_bin())
        .args(argv)
        .env("PATH", common::stub_path(dir.path()))
        .output()
        .expect("skim must start")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A table of `psql` with a long header rule, so its view is shorter than the table.
fn psql_table() -> String {
    let mut table = String::from(" id | name                                     \n");
    table.push_str("----+------------------------------------------\n");
    for row in 1..=8 {
        table.push_str(&format!(
            "  {row} | invented-{row}                               \n"
        ));
    }
    table.push_str("(8 rows)\n\n");
    table
}

#[test]
fn a_passed_run_with_an_unknown_line_stays_raw() {
    let stdout = format!("{}{CAUSE}\n", psql_table());

    let run = skim_with_stub("psql", &stdout, "", &["psql", "-c", "select 1"]);

    assert_eq!(run.status.code(), Some(0));
    assert_eq!(text(&run.stdout), stdout);
}

#[test]
fn an_unproved_view_is_the_passthrough_envelope_in_json_mode() {
    let stdout = format!("{}{CAUSE}\n", psql_table());

    let run = skim_with_stub("psql", &stdout, "", &["psql", "--json", "-c", "select 1"]);

    let envelope: serde_json::Value =
        serde_json::from_slice(&run.stdout).expect("one JSON document");
    assert_eq!(envelope["tier"], "passthrough");
    assert_eq!(envelope["raw"], stdout.as_str());
}

#[test]
fn the_stderr_of_a_passed_run_shows_byte_for_byte() {
    // `curl -v` writes the answer of the server to stderr and ends with code 0.
    let stderr = format!("> GET /status HTTP/1.1\n< HTTP/1.1 429 {CAUSE}\n");
    let stdout = "{\"state\":\"queued\"}\n";

    let run = skim_with_stub(
        "curl",
        stdout,
        &stderr,
        &["curl", "-sv", "http://127.0.0.1:9/status"],
    );

    assert_eq!(run.status.code(), Some(0));
    assert_eq!(text(&run.stdout), stdout);
    assert_eq!(text(&run.stderr), stderr);
}

#[test]
fn a_text_of_the_parser_keeps_each_stream_on_its_own_side() {
    let stderr = format!("{CAUSE}\n");

    let run = skim_with_stub(
        "kubectl",
        "node/a cordoned\n",
        &stderr,
        &["kubectl", "cordon", "a"],
    );

    assert_eq!(text(&run.stdout), "node/a cordoned\n");
    assert_eq!(text(&run.stderr), stderr);
}

// ============================================================================
// docker and kubectl: the text of the tool
// ============================================================================

/// A fake tool that writes its arguments to `args` and then prints `stdout`.
fn skim_with_recorded_args(tool: &str, stdout: &str, argv: &[&str]) -> (Output, String) {
    let dir = TempDir::new().expect("tempdir");
    let args = dir.path().join("args");
    std::fs::write(dir.path().join("stdout"), stdout).expect("fixture");
    common::write_stub_script(
        dir.path(),
        tool,
        &format!(
            "#!/bin/sh\necho \"$@\" >> '{}'\n/bin/cat '{}'\n",
            args.display(),
            dir.path().join("stdout").display()
        ),
    );
    let out = common::skim_sandboxed_std(dir.path(), &common::skim_bin())
        .args(argv)
        .env("PATH", common::stub_path(dir.path()))
        .output()
        .expect("skim must start");
    let args = std::fs::read_to_string(args).unwrap_or_default();
    (out, args)
}

/// Each of these commands had a short view that left out a cause. Now the tool gets
/// the typed arguments, and the reader gets its text.
#[test]
fn docker_and_kubectl_give_the_text_of_the_typed_command() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "kubectl",
            "get pods",
            "NAME    READY   STATUS             RESTARTS      AGE\n\
             api-0   0/1     CrashLoopBackOff   7 (2m ago)    11m\n",
        ),
        ("kubectl", "get --raw /healthz", "ok\n"),
        (
            "kubectl",
            "get cm app -oyaml",
            "apiVersion: v1\ndata:\n  mode: cause-of-the-state-4711\nkind: ConfigMap\n",
        ),
        (
            "kubectl",
            "get events -o wide",
            "LAST SEEN   TYPE      REASON    OBJECT      MESSAGE\n\
             3m          Warning   BackOff   pod/api-0   cause-of-the-state-4711\n",
        ),
        (
            "kubectl",
            "describe pod api-0",
            "Name:             api-0\nNamespace:        shop\nStatus:           Running\n\
             Containers:\n  api:\n    Last State:     Terminated\n      Reason:       OOMKilled\n      \
             Exit Code:    137\n    Limits:\n      memory:  64Mi\nEvents:\n  Warning  BackOff  \
             cause-of-the-state-4711\n",
        ),
        (
            "docker",
            "ps",
            "CONTAINER ID   IMAGE       COMMAND   CREATED   STATUS                    PORTS     NAMES\n\
             0a1b2c3d4e5f   shop/api    \"run\"     2h ago    Up 2 hours (unhealthy)    80/tcp    api-1\n",
        ),
        (
            "docker",
            "images",
            "REPOSITORY   TAG       IMAGE ID       CREATED        SIZE\n\
             shop/api     latest    0a1b2c3d4e5f   5 months ago   91MB\n",
        ),
        (
            "docker",
            "inspect api-1",
            "[\n  {\n    \"Name\": \"/api-1\",\n    \"State\": {\n      \"Status\": \"exited\",\n      \
             \"OOMKilled\": true,\n      \"ExitCode\": 137\n    }\n  }\n]\n",
        ),
        (
            "docker",
            "compose ps",
            "NAME    IMAGE      COMMAND   SERVICE   CREATED   STATUS                    PORTS\n\
             api-1   shop/api   \"run\"     api       2h ago    Up 2 hours (unhealthy)    8080->80/tcp\n",
        ),
        (
            "docker",
            "build .",
            "Step 1/1 : FROM scratch\n ---> 0a1b2c3d4e5f\nSuccessfully built 0a1b2c3d4e5f\n\
             Successfully tagged shop/api:latest\n",
        ),
    ];

    for (tool, typed, stdout) in cases {
        let argv: Vec<&str> = [*tool].into_iter().chain(typed.split(' ')).collect();

        let (run, args) = skim_with_recorded_args(tool, stdout, &argv);

        assert_eq!(args, format!("{typed}\n"), "{tool} {typed}: the arguments");
        assert_eq!(text(&run.stdout), *stdout, "{tool} {typed}");
    }
}

/// The view of these commands was never shorter and proven, so the hook leaves them.
#[test]
fn rewrite_leaves_docker_and_kubectl_commands_with_no_view() {
    for command in [
        "docker ps",
        "docker images",
        "docker inspect api-1",
        "docker compose ps",
        "docker build .",
        "kubectl get pods",
        "kubectl describe pod api-0",
    ] {
        let dir = TempDir::new().expect("tempdir");
        let run = common::skim_sandboxed_std(dir.path(), &common::skim_bin())
            .args(["rewrite", "--suggest", command])
            .output()
            .expect("skim must start");

        let answer: serde_json::Value = serde_json::from_slice(&run.stdout).expect("JSON");
        assert_eq!(answer["match"], false, "{command}: {answer}");
    }
}

// ============================================================================
// Logs
// ============================================================================

/// Lines that repeat, so a view of the log is shorter than the log.
fn repeated(line: &str, times: usize) -> String {
    format!("{line}\n").repeat(times)
}

#[test]
fn the_log_of_an_app_that_writes_to_stderr_shows() {
    let stderr = format!("{}panic: {CAUSE}\n", repeated("INFO: tick", 30));

    for argv in [
        &["docker", "logs", "api-1"][..],
        &["kubectl", "logs", "api-0"][..],
    ] {
        let run = skim_with_stub(argv[0], "ready\n", &stderr, argv);

        let shown = format!("{}{}", text(&run.stdout), text(&run.stderr));
        assert!(shown.contains(CAUSE), "{argv:?}: {shown}");
        assert_eq!(shown.matches(CAUSE).count(), 1, "{argv:?}: {shown}");
        assert!(shown.contains("(\u{d7}30)"), "{argv:?}: {shown}");
        assert!(shown.contains("SKIM_PASSTHROUGH=1"), "{argv:?}: {shown}");
    }
}

/// A short log: the view is not smaller, so the reader gets both streams.
#[test]
fn a_short_log_keeps_the_stderr_of_the_app() {
    let stderr = format!("panic: {CAUSE}\ngoroutine 1 [running]:\nmain.total(...)\n");

    for argv in [
        &["docker", "logs", "api-1"][..],
        &["kubectl", "logs", "api-0"][..],
    ] {
        let run = skim_with_stub(argv[0], "INFO boot\n", &stderr, argv);

        let shown = format!("{}{}", text(&run.stdout), text(&run.stderr));
        assert!(shown.contains(CAUSE), "{argv:?}: {shown}");
        assert!(shown.contains("INFO boot"), "{argv:?}: {shown}");
    }
}

#[test]
fn a_log_view_keeps_each_field_of_a_json_line() {
    let tick = r#"{"time":"2024-01-15T10:00:00Z","level":"info","msg":"tick"}"#;
    let stdout = format!(
        "{}\
         {{\"time\":\"2024-01-15T10:00:01Z\",\"level\":\"error\",\"msg\":\"failed\",\"err\":\"{CAUSE}\"}}\n\
         {{\"time\":\"2024-01-15T10:00:02Z\",\"level\":\"error\",\"msg\":\"failed\",\"err\":\"second\"}}\n\
         {{\"time\":\"2024-01-15T10:00:03Z\",\"level\":50,\"msg\":\"numbered\"}}\n",
        repeated(tick, 20)
    );

    let run = skim_with_stub("kubectl", &stdout, "", &["kubectl", "logs", "api-0"]);

    let shown = text(&run.stdout);
    for part in [CAUSE, "second", "50", "numbered"] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
}

/// The indent of a dump (YAML, a tree) is a part of its text.
#[test]
fn a_log_view_keeps_the_indent_of_a_dump() {
    let dump = "config:\n  server:\n    port: 8080\n";
    let log = format!("{}{dump}", repeated("INFO ready", 40));

    let run = skim_with_stub("docker", &log, "", &["docker", "logs", "web"]);

    let view = text(&run.stdout);
    assert!(view.len() < log.len(), "{view}");
    assert!(
        view.contains("\n config:\n   server:\n     port: 8080"),
        "{view}"
    );
}

/// One space parts the time from the text. More spaces are the indent of the text.
#[test]
fn a_log_view_keeps_the_indent_behind_a_time() {
    let time = "2026-12-01T10:00:09Z";
    let dump = format!("{time} config:\n{time}   server:\n{time}     port: 8080\n");
    // A level can have more than one space before it.
    let log = format!("{}{dump}", repeated(&format!("{time}  INFO ready"), 40));

    let run = skim_with_stub("docker", &log, "", &["docker", "logs", "web"]);

    let view = text(&run.stdout);
    assert!(view.contains("\n INFO: ready (×40)\n"), "{view}");
    assert!(
        view.ends_with("\n config:\n   server:\n     port: 8080\n"),
        "{view}"
    );
}

#[test]
fn a_log_view_keeps_debug_lines() {
    let stdout = format!("{}DEBUG: {CAUSE}\n", repeated("INFO: tick", 30));

    let run = skim_with_stub("docker", &stdout, "", &["docker", "logs", "api-1"]);

    assert!(text(&run.stdout).contains(CAUSE), "{run:?}");
}

#[test]
fn a_log_view_keeps_the_first_frames_of_a_trace() {
    let frames: String = (1..=12)
        .map(|n| format!("    at com.example.Api.step{n}(Api.java:{n})\n"))
        .collect();
    let stdout = format!("{}ERROR: failed\n{frames}", repeated("INFO: tick", 30));

    let run = skim_with_stub("docker", &stdout, "", &["docker", "logs", "api-1"]);

    let shown = text(&run.stdout);
    for part in ["step1(", "step12(", "+6 frames", "SKIM_PASSTHROUGH=1"] {
        assert!(shown.contains(part), "{part}: {shown}");
    }
}

#[test]
fn a_typed_timestamps_flag_keeps_the_times() {
    let stdout: String = (10..40)
        .map(|second| format!("2024-01-15T10:00:{second}.000000000Z INFO: tick\n"))
        .collect();

    for argv in [
        &["docker", "logs", "--timestamps", "api-1"][..],
        &["docker", "logs", "-t", "api-1"][..],
        &["docker", "compose", "logs", "-t"][..],
        &["kubectl", "logs", "--timestamps=true", "api-0"][..],
    ] {
        let run = skim_with_stub(argv[0], &stdout, "", argv);

        assert_eq!(text(&run.stdout), stdout, "{argv:?}");
    }
}

#[test]
fn the_newest_line_of_a_long_log_shows() {
    let stdout = format!("{}ERROR: {CAUSE}\n", repeated("INFO: tick", 100_001));

    let run = skim_with_stub("docker", &stdout, "", &["docker", "logs", "api-1"]);

    assert!(text(&run.stdout).ends_with(&format!("ERROR: {CAUSE}\n")));
}

/// One line many times, each time with its own time.
fn timed_log(line: impl Fn(usize) -> String) -> String {
    (0..30).map(|n| line(n) + "\n").collect()
}

fn timed_text_log() -> String {
    timed_log(|n| format!("2024-01-15T10:00:{n:02}Z INFO: tick"))
}

/// Run `skim log <flags>` with `input` on stdin.
fn skim_log(input: &str, flags: &[&str]) -> String {
    let dir = TempDir::new().expect("tempdir");
    let mut child = common::skim_sandboxed_std(dir.path(), &common::skim_bin())
        .arg("log")
        .args(flags)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("skim must start");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write the log");
    text(&child.wait_with_output().expect("skim must end").stdout)
}

#[test]
fn a_log_view_says_that_it_left_times_out() {
    let json = timed_log(|n| {
        format!(r#"{{"time":"2024-01-15T10:00:{n:02}Z","level":"info","msg":"tick"}}"#)
    });

    for stdout in [timed_text_log(), json] {
        for argv in [
            &["docker", "logs", "api-1"][..],
            &["kubectl", "logs", "api-0"][..],
        ] {
            let run = skim_with_stub(argv[0], &stdout, "", argv);

            let shown = text(&run.stdout);
            let summary = shown.lines().next().unwrap_or_default();
            assert!(summary.contains("times left out"), "{argv:?}: {shown}");
            assert!(summary.contains("SKIM_PASSTHROUGH=1"), "{argv:?}: {shown}");
            assert_eq!(shown.matches("SKIM_PASSTHROUGH=1").count(), 1, "{shown}");
        }
    }
}

#[test]
fn a_log_view_with_no_time_to_leave_out_says_nothing_about_times() {
    let stdout = repeated("INFO: tick", 30);

    let run = skim_with_stub("docker", &stdout, "", &["docker", "logs", "api-1"]);

    let shown = text(&run.stdout);
    assert!(shown.contains("(\u{d7}30)"), "{shown}");
    assert!(!shown.contains("times left out"), "{shown}");
}

/// The words about the times count for the size of the view.
#[test]
fn a_short_log_with_times_goes_out_raw() {
    let stdout = "2024-01-15T10:00:01Z INFO: a\n2024-01-15T10:00:02Z INFO: b\n";

    let run = skim_with_stub("docker", stdout, "", &["docker", "logs", "api-1"]);

    assert_eq!(text(&run.stdout), stdout);
    assert_eq!(skim_log(stdout, &[]), stdout);
}

#[test]
fn skim_log_names_the_flag_that_keeps_the_times() {
    let shown = skim_log(&timed_text_log(), &[]);

    let summary = shown.lines().next().unwrap_or_default();
    assert!(summary.contains("times left out"), "{shown}");
    assert!(summary.contains("--keep-timestamps"), "{shown}");
    assert!(
        summary.ends_with("; SKIM_PASSTHROUGH=1 for full output"),
        "{shown}"
    );
    for (input, flags) in [
        (repeated("INFO: tick", 30), &[][..]),
        (timed_text_log(), &["--keep-timestamps"][..]),
    ] {
        let shown = skim_log(&input, flags);
        assert!(!shown.contains("times left out"), "{flags:?}: {shown}");
    }
}

/// A debug record of more than one line stays, so the count of hidden lines is exact.
#[test]
fn skim_log_counts_each_debug_line_that_it_hides() {
    let input = format!(
        "DEBUG: one\nDEBUG: two\nDEBUG: request failed\n    at {CAUSE} (/srv/app/m.js:1:1)\n{}",
        repeated("INFO: tick", 30)
    );

    let shown = skim_log(&input, &[]);

    assert!(shown.contains(CAUSE), "{shown}");
    assert!(
        shown.contains("2 debug lines hidden (skim log --debug-only)"),
        "{shown}"
    );
}
