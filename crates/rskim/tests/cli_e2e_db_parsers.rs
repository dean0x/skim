//! E2E tests for the DB tools (#117).
//!
//! Tests psql, mysql, and sqlite3 via stdin piping, verifying:
//! - psql: a view only for one whole aligned table, else raw
//! - mysql and sqlite3: the piped text goes out as it is
//! - `--json` flag: valid JSON
//! - `-h` is the host flag of the tool, not a request for help

use assert_cmd::Command;
use predicates::prelude::*;
mod common;

fn skim_cmd() -> Command {
    let mut cmd = common::skim();
    cmd.env_remove("SKIM_PASSTHROUGH");
    cmd
}

// ============================================================================
// psql: Tier 1 (tabular) — Full
// ============================================================================

#[test]
fn test_psql_stdin_tier1() {
    let fixture = include_str!("fixtures/cmd/db/psql_select.txt");
    skim_cmd()
        .args(["psql"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::starts_with(
            "id\tusername\temail\n1\talice\t",
        ))
        .stdout(predicate::str::ends_with("(20 rows)\n"));
}

// ============================================================================
// psql: empty result
// ============================================================================

#[test]
fn test_psql_stdin_empty_result() {
    let fixture = include_str!("fixtures/cmd/db/psql_empty.txt");
    skim_cmd()
        .args(["psql"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("username"))
        .stdout(predicate::str::contains("(0 rows)"));
}

// ============================================================================
// psql: raw for each text that is not one whole table
// ============================================================================

#[test]
fn test_psql_stdin_passthrough_garbage() {
    skim_cmd()
        .args(["--debug", "psql"])
        .write_stdin("completely unparseable output without structure")
        .assert()
        .success()
        .stdout(predicate::str::contains("completely unparseable"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

#[test]
fn test_psql_stdin_footer_without_table_is_raw() {
    let text = "some output\n(5 rows)\n";
    skim_cmd()
        .args(["psql"])
        .write_stdin(text)
        .assert()
        .success()
        .stdout(text);
}

// ============================================================================
// psql: --json flag produces valid JSON (Full tier → direct struct serialization)
// ============================================================================

#[test]
fn test_psql_stdin_json_flag() {
    let fixture = include_str!("fixtures/cmd/db/psql_select.txt");
    let output = skim_cmd()
        .args(["psql", "--json"])
        .write_stdin(fixture)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8(output).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("--json must produce valid JSON");
    // Full tier → direct struct serialization: {"tool":"psql","row_count":20,...}
    assert_eq!(
        parsed["tool"].as_str(),
        Some("psql"),
        "JSON must have tool=psql"
    );
    assert_eq!(
        parsed["row_count"].as_u64(),
        Some(20),
        "JSON must have row_count=20"
    );
}

// ============================================================================
// mysql and sqlite3: piped text goes out as it is, and no program starts
// ============================================================================

#[test]
fn test_mysql_and_sqlite3_give_piped_text_as_it_is() {
    for (tool, text) in [
        ("mysql", include_str!("fixtures/cmd/db/psql_select.txt")),
        ("sqlite3", "id|name\n1|a | b\n"),
    ] {
        skim_cmd()
            .args([tool])
            .write_stdin(text)
            .assert()
            .success()
            .stdout(text);
    }
}

// ============================================================================
// Fix 1: -h flag conflict — must NOT trigger help in db handlers
// ============================================================================

#[test]
fn test_psql_h_flag_not_intercepted_as_help() {
    // `skim psql -h localhost` — -h means host, not help.
    // The handler must NOT print help; it must attempt to run psql instead.
    // Since psql may not be installed, we allow any exit code.
    // The key assertion is that the help text is NOT printed to stdout.
    let output = skim_cmd()
        .args(["psql", "-h", "localhost"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    // If help were printed we'd see "Available tools:" — must NOT be present.
    assert!(
        !stdout.contains("Available tools:"),
        "-h must not trigger help text; got stdout: {stdout}"
    );
    assert!(
        !stdout.contains("Run database tools"),
        "-h must not trigger help text; got stdout: {stdout}"
    );
}

#[test]
fn test_psql_long_help_still_prints_help() {
    // `skim psql --help` must still show the help text.
    skim_cmd()
        .args(["psql", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Available tools:"));
}

#[test]
fn test_mysql_h_flag_not_intercepted_as_help() {
    // `skim mysql -h localhost` — -h means host, not help.
    // The handler must NOT print help; it must attempt to run mysql instead.
    // Since mysql may not be installed, we allow any exit code.
    let output = skim_cmd()
        .args(["mysql", "-h", "localhost"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("Available tools:"),
        "-h must not trigger help text; got stdout: {stdout}"
    );
    assert!(
        !stdout.contains("Run database tools"),
        "-h must not trigger help text; got stdout: {stdout}"
    );
}

// ============================================================================
// Infra handler: -h/-H flag must NOT be intercepted as help
// ============================================================================

#[test]
fn test_docker_h_flag_not_intercepted_as_help() {
    // `skim docker -H unix:///tmp/docker.sock ps` — -H means --host, not help.
    let output = skim_cmd()
        .args(["docker", "-H", "unix:///tmp/docker.sock", "ps"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("Available tools:"),
        "-H must not trigger help text; got stdout: {stdout}"
    );
}

#[test]
fn test_kubectl_h_flag_not_intercepted_as_help() {
    // `skim kubectl -h` — the infra handler only checks --help, not -h.
    let output = skim_cmd().args(["kubectl", "-h"]).output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("Available tools:"),
        "-h must not trigger skim help text; got stdout: {stdout}"
    );
}
