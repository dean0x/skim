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
/// tool and its exit code must come back as they are.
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
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim_end(),
        format!("no report for: {args}")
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
