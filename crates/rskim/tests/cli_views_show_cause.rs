//! A short view of a run that passed never hides a cause.
//!
//! - A line that the parser does not know stays in the output.
//! - The stderr of the tool shows.
//! - Skim serves a view only if its parser proved each line that it leaves out.
#![cfg(unix)]

use std::process::Output;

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
