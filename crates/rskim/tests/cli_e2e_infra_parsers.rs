//! E2E tests for the DNS tools: dig and nslookup (#168).
//!
//! Tests pipe fixture output through the full binary (stdin → stdout).
//!
//! # Stdin mode
//!
//! When no args are provided AND stdin is not a terminal (piped mode), infra
//! tools read from stdin instead of executing the real binary. This is the
//! same mechanism used by all other infra parser E2E tests.
//!
//! - A dig view keeps each record and is shorter than the answer.
//! - Each other dig output, and each nslookup output, is raw.

use assert_cmd::Command;
use predicates::prelude::*;
mod common;

fn skim_cmd() -> Command {
    let mut cmd = common::skim();
    cmd.env_remove("SKIM_PASSTHROUGH");
    cmd.env_remove("SKIM_DEBUG");
    cmd
}

// ============================================================================
// dig: a view
// ============================================================================

#[test]
fn test_dig_a_record_view_keeps_each_address() {
    let fixture = include_str!("fixtures/cmd/infra/dig_a_record.txt");
    let out = skim_cmd()
        .args(["dig"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("status: NOERROR"))
        .stdout(predicate::str::contains("104.20.23.154"))
        .stdout(predicate::str::contains("172.66.147.243"))
        .get_output()
        .stdout
        .clone();
    // AC-DIG-14: compressed output must be strictly smaller than raw input
    assert!(
        out.len() < fixture.len(),
        "Compressed output ({} bytes) must be smaller than raw fixture ({} bytes)",
        out.len(),
        fixture.len()
    );
}

#[test]
fn test_dig_mx_record_view_keeps_the_record() {
    let fixture = include_str!("fixtures/cmd/infra/dig_mx_record.txt");
    skim_cmd()
        .args(["dig"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("\tIN\tMX\t0 ."));
}

#[test]
fn test_dig_json_output_is_the_view_as_a_json_text() {
    let fixture = include_str!("fixtures/cmd/infra/dig_a_record.txt");
    let out = skim_cmd()
        .args(["dig", "--json"])
        .write_stdin(fixture)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let view: String = serde_json::from_slice(&out).expect("one JSON text");
    assert!(view.contains("104.20.23.154"), "{view}");
}

// ============================================================================
// dig: raw
// ============================================================================

#[test]
fn test_dig_nxdomain_is_raw() {
    let fixture = include_str!("fixtures/cmd/infra/dig_nxdomain.txt");
    skim_cmd()
        .args(["dig"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(fixture);
}

#[test]
fn test_dig_short_output_passthrough() {
    // dig +short produces bare IPs with no headers: no line can go.
    let fixture = include_str!("fixtures/cmd/infra/dig_short.txt");
    skim_cmd()
        .args(["--debug", "dig"])
        .write_stdin(fixture)
        .assert()
        .stdout(fixture)
        .stderr(predicate::str::contains("[skim:notice]"));
}

// ============================================================================
// nslookup: no view
// ============================================================================

#[test]
fn test_nslookup_gives_piped_text_as_it_is() {
    for fixture in [
        include_str!("fixtures/cmd/infra/nslookup_a_record.txt"),
        include_str!("fixtures/cmd/infra/nslookup_nxdomain.txt"),
        include_str!("fixtures/cmd/infra/nslookup_mx_record.txt"),
    ] {
        skim_cmd()
            .args(["nslookup"])
            .write_stdin(fixture)
            .assert()
            .success()
            .stdout(fixture);
    }
}
