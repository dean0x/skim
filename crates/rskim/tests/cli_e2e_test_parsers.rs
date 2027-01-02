//! E2E tests for test parser degradation tiers (#54).
//!
//! Tests each parser at different degradation tiers via stdin piping,
//! verifying structured output markers and stderr diagnostics.
//!
//! v2.8.0: Flat dispatch — tool names are top-level subcommands.
//! e.g. `skim cargo test` instead of `skim test cargo`,
//!      `skim vitest` instead of `skim test vitest`,
//!      `skim pytest` instead of `skim test pytest`.
//!
//! Debug markers are separate from the notice before a short view.
//! - Full: no debug marker
//! - Degraded: "[skim:warning] ..." on stderr (only with --debug)
//! - Passthrough: "[skim:notice] output passed through without parsing" on stderr (only with --debug)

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
// Cargo: Tier 1 (JSON) — Full
// ============================================================================

#[test]
fn test_cargo_tier1_json_pass_structured_output() {
    let fixture = include_str!("fixtures/cmd/test/cargo_pass.json");
    skim_cmd()
        .args(["cargo", "test"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("pass:"))
        .stdout(predicate::str::contains("fail: 0"));
}

#[test]
fn test_cargo_tier1_json_fail_structured_output() {
    // #317: a piped failing run derives exit 1 from the parsed fail count,
    // overriding the fabricated stdin exit 0.
    let fixture = include_str!("fixtures/cmd/test/cargo_fail.json");
    skim_cmd()
        .args(["cargo", "test"])
        .write_stdin(fixture)
        .assert()
        .code(1)
        .stdout(predicate::str::contains("fail: 1"))
        .stdout(predicate::str::contains("pass: 1"));
}

// ============================================================================
// Cargo: Tier 1 (nextest) via stdin
// ============================================================================
// NOTE: When piping nextest output via stdin (no args), `is_nextest` is false
// because the dispatch checks whether the first runner arg is "nextest" (A2).
// Without the nextest flag, the nextest text format falls through to passthrough
// (no JSON suite events, no `test result:` regex match). This is a known
// limitation of stdin-piped nextest output.

#[test]
fn test_cargo_nextest_pass_passthrough_via_stdin() {
    // Without "nextest" in args, nextest output hits passthrough tier
    let fixture = include_str!("fixtures/cmd/test/cargo_nextest_pass.txt");
    skim_cmd()
        .args(["--debug", "cargo", "test"])
        .write_stdin(fixture)
        .assert()
        .success()
        // Content is passed through as-is
        .stdout(predicate::str::contains("PASS"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

#[test]
fn test_cargo_nextest_fail_passthrough_via_stdin() {
    // Without "nextest" in args, nextest output hits passthrough tier
    let fixture = include_str!("fixtures/cmd/test/cargo_nextest_fail.txt");
    skim_cmd()
        .args(["--debug", "cargo", "test"])
        .write_stdin(fixture)
        .assert()
        // Piped text has no exit code, so its `FAIL` line decides.
        .code(1)
        .stdout(predicate::str::contains("FAIL"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

// ============================================================================
// Cargo: Tier 2 (regex) — Degraded
// ============================================================================

#[test]
fn test_cargo_tier2_regex_degraded() {
    // Plain text cargo test output triggers tier 2 regex parsing.
    // The run_parsed_command_with_mode sets exit_code to Some(0) for stdin,
    // so the process exits 0 when tests pass.
    let text_input = "running 5 tests\ntest add ... ok\ntest sub ... ok\ntest mul ... ok\ntest div ... ok\ntest total ... ok\n\ntest result: ok. 5 passed; 0 failed; 0 ignored; 0 measured\n";
    skim_cmd()
        .args(["--debug", "cargo", "test"])
        .write_stdin(text_input)
        .assert()
        .success()
        .stdout(predicate::str::contains("pass: 5"))
        .stderr(
            predicate::str::contains("[skim:warning]")
                .and(predicate::str::contains(common::PASSED_VIEW_NOTICE)),
        );
}

// ============================================================================
// Cargo: Tier 3 (passthrough) — Passthrough
// ============================================================================

#[test]
fn test_cargo_tier3_passthrough_garbage_input() {
    let fixture = include_str!("fixtures/cmd/test/cargo_passthrough.txt");
    skim_cmd()
        .args(["--debug", "cargo", "test"])
        .write_stdin(fixture)
        .assert()
        // Passthrough preserves raw content on stdout
        .stdout(predicate::str::contains("This is not cargo test output"))
        // Passthrough emits [skim:notice] on stderr when --debug is set
        .stderr(predicate::str::contains("[skim:notice]"));
}

#[test]
fn test_cargo_passthrough_preserves_raw_content() {
    let garbage = "completely unparseable output\nno json, no regex match\n";
    skim_cmd()
        .args(["--debug", "cargo", "test"])
        .write_stdin(garbage)
        .assert()
        .stdout(predicate::str::contains("completely unparseable output"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

// ============================================================================
// Vitest: Tier 1 (JSON) — Full
// ============================================================================

#[test]
fn test_vitest_tier1_json_pass() {
    let fixture = include_str!("fixtures/cmd/test/vitest_pass.json");
    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("pass: 3"))
        .stdout(predicate::str::contains("fail: 0"));
}

#[test]
fn test_vitest_tier1_json_fail_with_detail() {
    let fixture = include_str!("fixtures/cmd/test/vitest_fail.json");
    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin(fixture)
        .assert()
        .code(predicate::ne(0))
        .stdout(predicate::str::contains("fail: 1"))
        .stdout(predicate::str::contains("pass: 1"));
}

/// pnpm prints a warning before the report, so the text stays as it is.
#[test]
fn test_vitest_tier1_pnpm_prefix() {
    let fixture = include_str!("fixtures/cmd/test/vitest_pnpm_prefix.json");
    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(fixture);
}

// ============================================================================
// Vitest: Tier 2 (regex) — Degraded
// ============================================================================

#[test]
fn test_vitest_tier2_regex_pipe_format() {
    // Pipe-format summary triggers tier 2 regex
    let input = " RUN  v4.1.0 /project\n\n ✓ tests/add.test.js (1 test) 2ms\n ✓ tests/parse.test.js (2 tests) 3ms\n\n Test Files  2 passed (2)\n      Tests  3 passed | 0 failed | 3 total\n    Duration  203ms\n";
    skim_cmd()
        .args(["--debug", "vitest", "run"])
        .write_stdin(input)
        .assert()
        .success()
        .stdout(predicate::str::contains("pass: 3"))
        .stderr(predicate::str::contains("[skim:warning]"));
}

#[test]
fn test_vitest_tier2_regex_fail_fixture() {
    let fixture = include_str!("fixtures/cmd/test/vitest_regex_fail.txt");
    skim_cmd()
        .args(["--debug", "vitest", "run"])
        .write_stdin(fixture)
        .assert()
        .code(predicate::ne(0))
        .stdout(predicate::str::contains("fail: 1"))
        .stderr(predicate::str::contains("[skim:warning]"));
}

// ============================================================================
// Vitest: Tier 3 (passthrough) — Passthrough
// ============================================================================

#[test]
fn test_vitest_tier3_passthrough_garbage() {
    skim_cmd()
        .args(["--debug", "vitest", "run"])
        .write_stdin("random garbage not vitest output\n")
        .assert()
        .stderr(predicate::str::contains("[skim:notice]"));
}

// ============================================================================
// Pytest: Tier 1 (text state machine) — Full
// ============================================================================

#[test]
fn test_pytest_tier1_pass() {
    let fixture = include_str!("fixtures/cmd/test/pytest_pass.txt");
    skim_cmd()
        .args(["pytest"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("pass: 5"))
        .stdout(predicate::str::contains("fail: 0"))
        .stderr(common::PASSED_VIEW_NOTICE);
}

#[test]
fn test_pytest_tier1_fail_with_detail() {
    let fixture = include_str!("fixtures/cmd/test/pytest_fail.txt");
    skim_cmd()
        .args(["pytest"])
        .write_stdin(fixture)
        .assert()
        .code(predicate::ne(0))
        .stdout(predicate::str::contains("fail: 1"))
        .stdout(predicate::str::contains("pass: 2"));
}

#[test]
fn test_pytest_tier1_mixed() {
    let fixture = include_str!("fixtures/cmd/test/pytest_mixed.txt");
    skim_cmd()
        .args(["pytest"])
        .write_stdin(fixture)
        .assert()
        .code(predicate::ne(0))
        .stdout(predicate::str::contains("pass: 4"))
        .stdout(predicate::str::contains("fail: 1"))
        .stdout(predicate::str::contains("skip: 1"));
}

// ============================================================================
// Pytest: Tier 2 (passthrough) — Passthrough
// ============================================================================
// NOTE: Pytest has only 2 tiers: tier 1 (text state machine) and tier 2
// (passthrough). There is no regex degradation tier for pytest.

#[test]
fn test_pytest_passthrough_garbage() {
    skim_cmd()
        .args(["--debug", "pytest"])
        .write_stdin("random garbage not pytest output\n")
        .assert()
        .stderr(predicate::str::contains("[skim:notice]"));
}

#[test]
fn test_pytest_passthrough_preserves_raw() {
    let garbage = "some unrecognized tool output\nline 2\nline 3\n";
    skim_cmd()
        .args(["pytest"])
        .write_stdin(garbage)
        .assert()
        .stdout(predicate::str::contains("some unrecognized tool output"));
}

// ============================================================================
// Silent stderr without --debug
// ============================================================================

/// The view has a notice, but no debug marker.
#[test]
fn test_vitest_degraded_shows_only_the_notice_without_debug() {
    let input = " RUN  v4.1.0 /project\n\n ✓ tests/add.test.js (1 test) 2ms\n ✓ tests/parse.test.js (2 tests) 3ms\n\n Test Files  2 passed (2)\n      Tests  3 passed | 0 failed | 3 total\n    Duration  203ms\n";
    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin(input)
        .assert()
        .success()
        .stdout(predicate::str::contains("pass: 3"))
        .stderr(common::PASSED_VIEW_NOTICE);
}

#[test]
fn test_vitest_passthrough_silent_without_debug() {
    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin("random garbage not vitest output\n")
        .assert()
        // No --debug flag: no markers on stderr
        .stderr(predicate::str::contains("[skim:notice]").not())
        .stderr(predicate::str::contains("[skim:warning]").not());
}

// ============================================================================
// stderr hint on compressed failure (Fix E)
// ============================================================================

/// Pipe a failing vitest JSON fixture through stdin to `skim vitest`,
/// capture stderr, verify it contains `[skim] compressed output` (the hint
/// that tells the user how to see full raw output).
#[test]
fn test_stderr_hint_on_compressed_failure() {
    let fixture = include_str!("fixtures/cmd/test/vitest_fail.json");
    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin(fixture)
        .assert()
        .code(predicate::ne(0))
        .stderr(predicate::str::contains("[skim] compressed output"));
}

/// A passed run with a view has one notice.
#[test]
fn a_passed_vitest_view_has_one_notice() {
    let fixture = include_str!("fixtures/cmd/test/vitest_pass.json");
    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stderr(common::PASSED_VIEW_NOTICE);
}

/// Pipe unparseable output through stdin (triggers Passthrough tier), capture
/// stderr, verify the hint is NOT emitted.
///
/// NOTE: After the hint guard removal (DD-4), the hint fires on ALL non-zero
/// exits regardless of tier through the `run_parsed_command_with_mode` path.
/// Vitest's `run()` has its own passthrough branch and does NOT go through
/// that path, so the hint is never emitted for vitest passthrough regardless
/// of exit code. This test verifies that invariant is preserved.
#[test]
fn test_no_stderr_hint_on_passthrough() {
    // Unparseable input triggers tier 3 passthrough in vitest's own run().
    //
    // Piped text without a line for a failure gives exit 0.
    //
    // Vitest passthrough bypasses run_parsed_command_with_mode entirely, so the
    // hint is never emitted here.
    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin("completely unparseable garbage output that matches nothing\n")
        .assert()
        .code(0)
        .stderr(predicate::str::contains("[skim] compressed output").not());
}

/// Pipe a failing vitest JSON fixture through stdin to `skim vitest`,
/// capture stderr, and assert it contains BOTH `[skim] compressed output`
/// AND `SKIM_PASSTHROUGH=1`. This validates the full hint message format,
/// not just the prefix.
#[test]
fn test_stderr_hint_contains_passthrough_instruction() {
    let fixture = include_str!("fixtures/cmd/test/vitest_fail.json");
    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin(fixture)
        .assert()
        .code(predicate::ne(0))
        .stderr(predicate::str::contains("[skim] compressed output"))
        .stderr(predicate::str::contains("SKIM_PASSTHROUGH=1"));
}

// ============================================================================
// go and pytest: SKIM_PASSTHROUGH=1 without the tool (#49)
// ============================================================================

/// With `SKIM_PASSTHROUGH=1` and an empty stdin, skim starts the typed command. If the tool
/// is missing, the error says how to install it. The only folder on PATH is empty, so the
/// test does not depend on the tools of the host.
#[test]
fn test_passthrough_exec_path_surfaces_install_hint() {
    let empty = tempfile::TempDir::new().unwrap();
    for (argv, hint) in [
        (&["go", "test"][..], "https://go.dev/dl/"),
        (&["pytest"], "pip install pytest"),
    ] {
        skim_cmd()
            .args(argv)
            .env("PATH", empty.path())
            .env("SKIM_PASSTHROUGH", "1")
            .assert()
            .code(1)
            .stdout("")
            .stderr(predicate::str::contains(hint));
    }
}

// ============================================================================
// Vitest: failure context banner (#49)
// ============================================================================

/// Pipe a failing vitest JSON fixture through stdin to `skim vitest`
/// and assert that stdout contains the `--- failure context` banner.
///
/// When skim compresses a failing test run, it appends raw tail lines
/// under a banner so the agent can see the actual failure details without
/// needing to re-run with SKIM_PASSTHROUGH=1.
#[test]
fn test_vitest_failure_context_banner_present() {
    let fixture = include_str!("fixtures/cmd/test/vitest_fail.json");
    skim_cmd()
        .args(["vitest", "run"])
        .write_stdin(fixture)
        .assert()
        .code(predicate::ne(0))
        .stdout(predicate::str::contains("--- failure context"));
}
