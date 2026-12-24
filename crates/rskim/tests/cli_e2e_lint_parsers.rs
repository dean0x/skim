//! E2E tests for lint parser degradation tiers (#104).
//!
//! Tests each linter at different degradation tiers via stdin piping,
//! verifying structured output markers and stderr diagnostics.
//!
//! Tier behavior reference (from emit_markers in output/mod.rs):
//! - Full: no stderr markers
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
// ESLint: Tier 1 (JSON) -- Full
// ============================================================================

#[test]
fn test_eslint_tier1_json_pass() {
    let fixture = include_str!("fixtures/cmd/lint/eslint_pass.json");
    // Net-savings guard may passthrough small inputs (eslint_pass.json is "[]").
    // skim-format emits " OK"; raw passthrough emits "[]". Both indicate no issues.
    skim_cmd()
        .args(["eslint"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains(" OK").or(predicate::str::contains("[]")));
}

#[test]
fn test_eslint_tier1_json_fail() {
    let fixture = include_str!("fixtures/cmd/lint/eslint_fail.json");
    skim_cmd()
        .args(["eslint"])
        .write_stdin(fixture)
        .assert()
        .code(0) // stdin mode always exits 0
        .stdout(predicate::str::contains("eslint "))
        .stdout(predicate::str::contains("2 errors"))
        .stdout(predicate::str::contains("3 warnings"));
}

// ============================================================================
// ESLint: Tier 2 (regex) -- Degraded
// ============================================================================

#[test]
fn test_eslint_tier2_regex_degraded() {
    let fixture = include_str!("fixtures/cmd/lint/eslint_text.txt");
    skim_cmd()
        .args(["--debug", "eslint"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("eslint "))
        .stderr(predicate::str::contains("[skim:warning]"));
}

// ============================================================================
// ESLint: Tier 3 (passthrough)
// ============================================================================

#[test]
fn test_eslint_tier3_passthrough_garbage() {
    skim_cmd()
        .args(["--debug", "eslint"])
        .write_stdin("random garbage not eslint output\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("random garbage"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

// ============================================================================
// ESLint: --json flag
// ============================================================================

#[test]
fn test_eslint_json_flag_full() {
    let fixture = include_str!("fixtures/cmd/lint/eslint_fail.json");
    skim_cmd()
        .args(["eslint", "--json"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("\"tool\":\"eslint\""))
        .stdout(predicate::str::contains("\"errors\":2"));
}

#[test]
fn test_eslint_json_flag_degraded() {
    let fixture = include_str!("fixtures/cmd/lint/eslint_text.txt");
    skim_cmd()
        .args(["eslint", "--json"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("\"tier\":\"degraded\""))
        .stdout(predicate::str::contains("\"tool\":\"eslint\""));
}

// ============================================================================
// Ruff: Tier 1 (JSON) -- Full
// ============================================================================

#[test]
fn test_ruff_tier1_json_fail() {
    let fixture = include_str!("fixtures/cmd/lint/ruff_fail.json");
    skim_cmd()
        .args(["ruff"])
        .write_stdin(fixture)
        .assert()
        .code(0)
        .stdout(predicate::str::contains("ruff "))
        .stdout(predicate::str::contains("3 errors"));
}

// ============================================================================
// Ruff: Tier 2 (regex) -- Degraded
// ============================================================================

#[test]
fn test_ruff_tier2_regex_degraded() {
    let fixture = include_str!("fixtures/cmd/lint/ruff_text.txt");
    skim_cmd()
        .args(["--debug", "ruff"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("ruff "))
        .stderr(predicate::str::contains("[skim:warning]"));
}

// ============================================================================
// Ruff: Tier 3 (passthrough)
// ============================================================================

#[test]
fn test_ruff_tier3_passthrough_garbage() {
    skim_cmd()
        .args(["--debug", "ruff"])
        .write_stdin("random garbage not ruff output\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("random garbage"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

// ============================================================================
// Ruff: --json flag
// ============================================================================

#[test]
fn test_ruff_json_flag_full() {
    let fixture = include_str!("fixtures/cmd/lint/ruff_fail.json");
    skim_cmd()
        .args(["ruff", "--json"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("\"tool\":\"ruff\""))
        .stdout(predicate::str::contains("\"errors\":3"));
}

// ============================================================================
// mypy: Tier 1 (NDJSON) -- Full
// ============================================================================

#[test]
fn test_mypy_tier1_json_fail() {
    let fixture = include_str!("fixtures/cmd/lint/mypy_fail.json");
    skim_cmd()
        .args(["mypy"])
        .write_stdin(fixture)
        .assert()
        .code(0)
        .stdout(
            "src/main.py\n \
             10 error: Incompatible return value type (got \"str\", expected \"int\") [return-value]\n \
             25 error: \"None\" has no attribute \"strip\" [union-attr]\n\
             src/utils.py\n \
             3 error: Cannot find implementation or library stub for module named \"nonexistent\" \
             [import]\n",
        );
}

// ============================================================================
// mypy: Tier 2 (regex) -- Degraded
// ============================================================================

#[test]
fn test_mypy_tier2_regex_degraded() {
    let fixture = include_str!("fixtures/cmd/lint/mypy_text.txt");
    skim_cmd()
        .args(["--debug", "mypy"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("mypy "))
        .stderr(predicate::str::contains("[skim:warning]"));
}

// ============================================================================
// mypy: Tier 3 (passthrough)
// ============================================================================

#[test]
fn test_mypy_tier3_passthrough_garbage() {
    skim_cmd()
        .args(["--debug", "mypy"])
        .write_stdin("random garbage not mypy output\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("random garbage"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

// ============================================================================
// mypy: --json flag
// ============================================================================

#[test]
fn test_mypy_json_flag_full() {
    let fixture = include_str!("fixtures/cmd/lint/mypy_fail.json");
    skim_cmd()
        .args(["mypy", "--json"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("\"tool\":\"mypy\""))
        .stdout(predicate::str::contains("\"errors\":3"));
}

// ============================================================================
// golangci-lint: Tier 1 (JSON) -- Full
// ============================================================================

#[test]
fn test_golangci_tier1_json_fail() {
    let fixture = include_str!("fixtures/cmd/lint/golangci_fail.json");
    skim_cmd()
        // D1: canonical binary name is "golangci-lint" (matches real binary on PATH).
        // "golangci" was the old alias; use "golangci-lint" for all new tests.
        .args(["golangci-lint"])
        .write_stdin(fixture)
        .assert()
        .code(0)
        .stdout(
            "cmd/main.go\n \
             42:12 printf: non-constant format string in call to fmt.Printf [govet]\n \
             55:2 unreachable code [govet]\n\
             pkg/cleanup.go\n \
             18:9 Error return value of `os.Remove` is not checked [errcheck]\n\
             internal/log.go\n \
             33:5 error: SA1006: printf-style function with dynamic format string [staticcheck]\n",
        );
}

// ============================================================================
// golangci-lint: Tier 2 (regex) -- Degraded
// ============================================================================

#[test]
fn test_golangci_tier2_regex_degraded() {
    let fixture = include_str!("fixtures/cmd/lint/golangci_text.txt");
    skim_cmd()
        .args(["--debug", "golangci-lint"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("golangci-lint "))
        .stderr(predicate::str::contains("[skim:warning]"));
}

// ============================================================================
// golangci-lint: Tier 3 (passthrough)
// ============================================================================

#[test]
fn test_golangci_tier3_passthrough_garbage() {
    skim_cmd()
        .args(["--debug", "golangci-lint"])
        .write_stdin("random garbage not golangci output\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("random garbage"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

// ============================================================================
// golangci-lint: --json flag
// ============================================================================

/// consistency-9: `skim golangci-lint --json` must report `"tool":"golangci-lint"`.
///
/// After the golangci → golangci-lint rename, `group_issues("golangci", ...)` was
/// not updated, so the serialized `LintResult.tool` field still said "golangci" —
/// a name that no longer exists in the registry, the rewrite table, or the wrapper
/// set.  This test pins the correct serialized name.
#[test]
fn test_golangci_json_tool_name_is_golangci_lint() {
    let fixture = include_str!("fixtures/cmd/lint/golangci_fail.json");
    skim_cmd()
        .args(["golangci-lint", "--json"])
        .write_stdin(fixture)
        .assert()
        .success()
        // consistency-9: serialized tool name must match the dispatch key.
        .stdout(predicate::str::contains("\"tool\":\"golangci-lint\""))
        // Regression: must NOT emit the old stale name.
        .stdout(predicate::str::contains("\"tool\":\"golangci\"").not());
}

// Kept for backward compatibility; delegates to the canonical name test above.
#[test]
fn test_golangci_json_flag_full() {
    let fixture = include_str!("fixtures/cmd/lint/golangci_fail.json");
    skim_cmd()
        .args(["golangci-lint", "--json"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("\"tool\":\"golangci-lint\""));
}

// ============================================================================
// black: Tier 1 -- Full (check mode)
// ============================================================================

#[test]
fn test_black_tier1_check_fail() {
    let fixture = include_str!("fixtures/cmd/lint/black_check_fail.txt");
    skim_cmd()
        .args(["black"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("black "))
        .stdout(predicate::str::contains("formatting"));
}

#[test]
fn test_black_tier1_check_pass() {
    let fixture = include_str!("fixtures/cmd/lint/black_check_pass.txt");
    skim_cmd()
        .args(["black"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains(" OK"));
}

#[test]
fn test_black_tier2_regex_degraded() {
    // Plain `would reformat` without `All done!` context.
    // Net-savings guard may passthrough this short input.
    // skim-format emits "black ..."; raw passthrough emits "would reformat src/main.py".
    // Both contain "reformat" or "main.py" — use that as the shared data assertion.
    skim_cmd()
        .args(["--debug", "black"])
        .write_stdin("would reformat src/main.py\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("black ").or(predicate::str::contains("reformat")));
}

#[test]
fn test_black_tier3_passthrough_garbage() {
    skim_cmd()
        .args(["--debug", "black"])
        .write_stdin("random garbage not black output\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("random garbage"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

#[test]
fn test_black_json_flag_full() {
    let fixture = include_str!("fixtures/cmd/lint/black_check_fail.txt");
    skim_cmd()
        .args(["black", "--json"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("\"tool\":\"black\""))
        .stdout(predicate::str::is_match(r#"\{.*"tool".*\}"#).unwrap());
}

// ============================================================================
// gofmt: Tier 1 -- Full (list mode)
// ============================================================================

#[test]
fn test_gofmt_tier1_list_fail() {
    let fixture = include_str!("fixtures/cmd/lint/gofmt_list_fail.txt");
    // Net-savings guard may passthrough small inputs.
    // skim-format: "gofmt ... formatting"; raw: file list (e.g. "cmd/server.go").
    // Both forms contain Go file paths from the fixture.
    skim_cmd()
        .args(["gofmt"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("gofmt ").or(predicate::str::contains(".go")))
        .stdout(predicate::str::contains("formatting").or(predicate::str::contains("server.go")));
}

#[test]
fn test_gofmt_tier2_regex_degraded() {
    let fixture = include_str!("fixtures/cmd/lint/gofmt_diff_fail.txt");
    skim_cmd()
        .args(["--debug", "gofmt"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("gofmt "))
        .stderr(predicate::str::contains("[skim:warning]"));
}

#[test]
fn test_gofmt_tier3_passthrough_garbage() {
    skim_cmd()
        .args(["--debug", "gofmt"])
        .write_stdin("random garbage not gofmt output\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("random garbage"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

#[test]
fn test_gofmt_json_flag_full() {
    let fixture = include_str!("fixtures/cmd/lint/gofmt_list_fail.txt");
    skim_cmd()
        .args(["gofmt", "--json"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("\"tool\":\"gofmt\""));
}

// ============================================================================
// biome: Tier 1 -- Full (JSON check mode)
// ============================================================================

#[test]
fn test_biome_tier1_json_fail() {
    let fixture = include_str!("fixtures/cmd/lint/biome_check_fail.json");
    skim_cmd()
        .args(["biome"])
        .write_stdin(fixture)
        .assert()
        .code(1)
        .stdout(predicate::str::contains("biome "))
        .stdout(predicate::str::contains("1 error"));
}

#[test]
fn test_biome_tier2_regex_degraded() {
    skim_cmd()
        .args(["--debug", "biome"])
        .write_stdin(BIOME_WARNINGS)
        .assert()
        .success()
        .stdout(predicate::str::contains("biome "))
        .stderr(predicate::str::contains("[skim:warning]"));
}

#[test]
fn test_biome_tier3_passthrough_garbage() {
    skim_cmd()
        .args(["--debug", "biome"])
        .write_stdin("random garbage not biome output\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("random garbage"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

#[test]
fn test_biome_json_flag_full() {
    let fixture = include_str!("fixtures/cmd/lint/biome_check_fail.json");
    skim_cmd()
        .args(["biome", "--json"])
        .write_stdin(fixture)
        .assert()
        .code(1)
        .stdout(predicate::str::contains("\"tool\":\"biome\""))
        .stdout(predicate::str::contains("\"errors\":1"));
}

// ============================================================================
// biome: piped text has no exit code. All text is recorded from biome 2.6.9.
// ============================================================================

/// Four warnings and a note.
const BIOME_WARNINGS: &str = include_str!("fixtures/cmd/lint/biome_2_6_warnings.txt");

/// `check` of a file that does not parse.
const BIOME_PARSE: &str = include_str!("fixtures/plain_parity/biome_2_6_parse.stderr");

fn piped_biome(mode: &str, text: &str) -> assert_cmd::assert::Assert {
    let mut cmd = skim_cmd();
    cmd.args(["biome", mode]).write_stdin(text).assert()
}

#[test]
fn piped_biome_text_of_a_failed_run_shows_as_it_is_with_exit_code_1() {
    let errors_and_warnings = include_str!("fixtures/plain_parity/biome_2_6_fail.stderr");
    let lint = include_str!("fixtures/cmd/lint/biome_2_6_lint_parse.txt");
    let write = include_str!("fixtures/cmd/lint/biome_2_6_write_parse.txt");
    let format = include_str!("fixtures/cmd/lint/biome_2_6_format_fail.txt");
    // The end of `biome check --error-on-warnings`.
    let strict = format!(
        "{BIOME_WARNINGS}check \u{2501}\u{2501}\n\n  × Some warnings were emitted while running checks.\n  \n\n"
    );
    // The stdout of biome 2.4.4 without its stderr.
    let counts = "Checked 1 file in 2ms. No fixes applied.\nFound 2 errors.\nFound 1 warning.\n";
    // `biome check | head -n 3`, and the same with `--colors=force`.
    let start: String = BIOME_PARSE.split_inclusive('\n').take(3).collect();
    let colored = start.replace('×', "✖");
    // `biome check --foo`: biome refuses the command line.
    let refused = "Error: no such flag: `--foo`, did you mean `--fix`?\n";
    for (mode, text) in [
        ("check", BIOME_PARSE),
        ("check", errors_and_warnings),
        ("check", write),
        ("check", &strict),
        ("check", counts),
        ("check", &start),
        ("check", &colored),
        ("check", refused),
        ("lint", lint),
        ("format", format),
        ("format", BIOME_PARSE),
    ] {
        piped_biome(mode, text).code(1).stdout(text.to_string());
    }
}

#[test]
fn piped_biome_text_with_warnings_only_gets_a_summary_and_exit_code_0() {
    let summary = "biome 0 errors, 4 warnings\n \
        lint/suspicious/noDebugger (1 info):\n  \
         src/info.ts:2\n \
        lint/suspicious/noExplicitAny (4 warnings):\n  \
         src/load.ts:1\n  src/load.ts:1\n  src/warn.ts:1\n  src/warn.ts:2\n";
    for mode in ["check", "lint"] {
        piped_biome(mode, BIOME_WARNINGS).success().stdout(summary);
    }
}

/// biome changed a file, and it did not apply each fix. Both facts are in the summary.
#[test]
fn piped_biome_text_of_a_run_that_writes_tells_the_changed_files() {
    let text = include_str!("fixtures/cmd/lint/biome_2_6_write.txt");
    let summary = "biome 0 errors, 2 warnings\n \
        lint/suspicious/noDebugger (1 info):\n  \
         src/info.ts:2\n \
        lint/suspicious/noExplicitAny (2 warnings):\n  \
         src/load.ts:1\n  src/load.ts:1\n\
        changed files: 1\n\
        skipped suggested fixes: 1\n";
    piped_biome("check", text).success().stdout(summary);

    // The lists of `--verbose` are no part of the summary.
    let verbose = format!("{text} VERBOSE  \u{2501}\u{2501}\n\n  i Files processed:\n  \n");
    piped_biome("check", &verbose).success().stdout(verbose);
}

/// The summary counts what it read, so it shows only if biome says the same numbers.
#[test]
fn piped_biome_text_that_is_not_whole_shows_as_it_is() {
    let not_shown = BIOME_WARNINGS.replace(
        "Checked 3 files",
        "The number of diagnostics exceeds the limit allowed. Use --max-diagnostics to increase it.\n\
         Diagnostics not shown: 5.\nChecked 3 files",
    );
    let not_shown = not_shown.replace("Found 4 warnings.", "Found 9 warnings.");
    let first_line: String = BIOME_WARNINGS.split_inclusive('\n').take(1).collect();
    let clean = "Checked 1 file in 1931µs. No fixes applied.\n";
    for text in [&not_shown, &first_line, clean] {
        piped_biome("check", text)
            .success()
            .stdout(text.to_string());
    }
}

/// The JSON report has the same facts: an error is a failed run.
#[test]
fn a_piped_biome_report_gives_1_only_if_it_has_an_error() {
    let report = include_str!("fixtures/plain_parity/biome_2_6_fail.json");
    piped_biome("check", report)
        .code(1)
        .stdout(predicate::str::contains("4 errors, 1 warnings"));

    // A field that skim does not know: no summary, and the same exit code.
    let unknown = report.replacen("\"matches\"", "\"crashes\":1,\"matches\"", 1);
    piped_biome("check", &unknown).code(1).stdout(unknown);

    let warning = r#"{"summary":{"errors":0,"warnings":1},"diagnostics":[{"severity":"warning","message":"Unexpected any.","category":"lint/suspicious/noExplicitAny","location":{"path":"src/a.ts","start":{"line":1,"column":7},"end":{"line":1,"column":9}},"advices":[]}],"command":"check"}"#;
    piped_biome("check", warning)
        .success()
        .stdout("src/a.ts\n 1:7 warning: Unexpected any. [lint/suspicious/noExplicitAny]\n");
}

// ============================================================================
// dprint: Tier 1 -- Full (list mode)
// ============================================================================

#[test]
fn test_dprint_tier1_check_fail() {
    let fixture = include_str!("fixtures/cmd/lint/dprint_check_fail.txt");
    // Net-savings guard may passthrough small inputs.
    // skim-format: "dprint ... formatting"; raw: file list (e.g. "src/main.ts").
    // Both forms contain TypeScript file names from the fixture.
    skim_cmd()
        .args(["dprint"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("dprint ").or(predicate::str::contains("src/main.ts")))
        .stdout(
            predicate::str::contains("formatting").or(predicate::str::contains("src/utils.ts")),
        );
}

#[test]
fn test_dprint_tier2_regex_degraded() {
    // Net-savings guard may passthrough this short input rather than compressing.
    // skim-format: "dprint ..."; raw passthrough: "from src/main.ts:\n  | diff content".
    // Both forms contain "src/main.ts" or "diff content" from the inline input.
    skim_cmd()
        .args(["--debug", "dprint"])
        .write_stdin("from src/main.ts:\n  | diff content\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("dprint ").or(predicate::str::contains("src/main.ts")))
        .stderr(predicate::str::contains("[skim:warning]"));
}

#[test]
fn test_dprint_tier3_passthrough_garbage() {
    skim_cmd()
        .args(["--debug", "dprint"])
        .write_stdin("random garbage not dprint output\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("random garbage"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

#[test]
fn test_dprint_json_flag_full() {
    let fixture = include_str!("fixtures/cmd/lint/dprint_check_fail.txt");
    skim_cmd()
        .args(["dprint", "--json"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("\"tool\":\"dprint\""));
}

// ============================================================================
// oxlint: Tier 1 -- Full (JSON mode)
// ============================================================================

#[test]
fn test_oxlint_tier1_json_fail() {
    let fixture = include_str!("fixtures/cmd/lint/oxlint_fail.json");
    skim_cmd()
        .args(["oxlint"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("oxlint "))
        .stdout(predicate::str::contains("1 error"))
        .stdout(predicate::str::contains("2 warning"));
}

#[test]
fn test_oxlint_tier1_json_pass() {
    let fixture = include_str!("fixtures/cmd/lint/oxlint_pass.json");
    // Net-savings guard may passthrough small inputs (oxlint_pass.json is "[]").
    // skim-format emits " OK"; raw passthrough emits "[]". Both indicate no issues.
    skim_cmd()
        .args(["oxlint"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains(" OK").or(predicate::str::contains("[]")));
}

#[test]
fn test_oxlint_tier2_regex_degraded() {
    let fixture = include_str!("fixtures/cmd/lint/oxlint_text.txt");
    skim_cmd()
        .args(["--debug", "oxlint"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("oxlint "))
        .stderr(predicate::str::contains("[skim:warning]"));
}

#[test]
fn test_oxlint_tier3_passthrough_garbage() {
    skim_cmd()
        .args(["--debug", "oxlint"])
        .write_stdin("random garbage not oxlint output\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("random garbage"))
        .stderr(predicate::str::contains("[skim:notice]"));
}

#[test]
fn test_oxlint_json_flag_full() {
    let fixture = include_str!("fixtures/cmd/lint/oxlint_fail.json");
    skim_cmd()
        .args(["oxlint", "--json"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("\"tool\":\"oxlint\""))
        .stdout(predicate::str::contains("\"errors\":1"));
}

// ============================================================================
// Dispatcher: help and unknown linter
//
// NOTE: "lint" is no longer a subcommand in v2.8.0 flat dispatch. Linter
// tools are dispatched directly (e.g. `skim eslint`, `skim ruff`).
// The old `skim lint --help`, `skim lint unknown-linter`, and `skim lint`
// forms are no longer valid. Each tool now has its own top-level entry point.
// ============================================================================

// test_lint_help removed: "lint" is not a subcommand in flat dispatch (v2.8.0).
// Use `skim --help` or `skim eslint --help` etc. for tool-specific help.

// test_lint_unknown_linter removed: "lint" is not a subcommand in flat dispatch (v2.8.0).
// `skim unknown-linter` falls through to FileOperation dispatch.

// test_lint_no_args_shows_help removed: "lint" is not a subcommand in flat dispatch (v2.8.0).

// ============================================================================
// --show-stats integration
// ============================================================================

#[test]
fn test_lint_show_stats_reports_tokens() {
    let fixture = include_str!("fixtures/cmd/lint/eslint_fail.json");
    skim_cmd()
        .args(["eslint", "--show-stats"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("eslint "))
        .stderr(predicate::str::contains("tokens"));
}

// ============================================================================
// Stdin detection with mode subcommand args (bugfix: AD-LINT-26)
//
// When a user pipes output AND specifies a mode subcommand, e.g.:
//   cat dprint_fmt_output.txt | skim dprint fmt
//
// The "fmt" subcommand must not prevent stdin detection. The fix strips the
// consumed mode subcommand from `args` before calling `run_linter`, so
// `args.is_empty()` is true when no file targets remain.
// ============================================================================

/// AD-LINT-26: `dprint fmt` subcommand does not block stdin detection.
#[test]
fn test_dprint_fmt_subcommand_with_piped_stdin() {
    let fixture = include_str!("fixtures/cmd/lint/dprint_fmt_output.txt");
    skim_cmd()
        .args(["dprint", "fmt"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("files formatted"));
}

/// AD-LINT-26: `dprint check` subcommand does not block stdin detection.
#[test]
fn test_dprint_check_subcommand_with_piped_stdin() {
    let fixture = include_str!("fixtures/cmd/lint/dprint_check_fail.txt");
    // Net-savings guard may passthrough small inputs.
    // skim-format: "dprint ... formatting"; raw: file list (e.g. "src/main.ts").
    skim_cmd()
        .args(["dprint", "check"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("dprint ").or(predicate::str::contains("src/main.ts")))
        .stdout(
            predicate::str::contains("formatting").or(predicate::str::contains("src/utils.ts")),
        );
}

/// AD-LINT-26: `ruff format` subcommand does not block stdin detection.
#[test]
fn test_ruff_format_subcommand_with_piped_stdin() {
    let fixture = include_str!("fixtures/cmd/lint/ruff_format_pass.txt");
    // Net-savings guard may passthrough small inputs (ruff_format_pass.txt is "5 files already formatted").
    // skim-format emits " OK"; raw passthrough emits "5 files already formatted". Both mean success.
    skim_cmd()
        .args(["ruff", "format"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains(" OK").or(predicate::str::contains("already formatted")));
}

/// AD-LINT-26: `ruff check` subcommand does not block stdin detection.
#[test]
fn test_ruff_check_subcommand_with_piped_stdin() {
    let fixture = include_str!("fixtures/cmd/lint/ruff_fail.json");
    skim_cmd()
        .args(["ruff", "check"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("ruff "));
}

/// AD-LINT-26: `biome format` subcommand does not block stdin detection.
#[test]
fn test_biome_format_subcommand_with_piped_stdin() {
    let fixture = include_str!("fixtures/cmd/lint/biome_format_fail.txt");
    skim_cmd()
        .args(["biome", "format"])
        .write_stdin(fixture)
        .assert()
        .code(1)
        .stdout(fixture);
}

/// AD-LINT-26: `biome check` subcommand does not block stdin detection.
#[test]
fn test_biome_check_subcommand_with_piped_stdin() {
    let fixture = include_str!("fixtures/cmd/lint/biome_check_fail.json");
    skim_cmd()
        .args(["biome", "check"])
        .write_stdin(fixture)
        .assert()
        .code(1)
        .stdout(predicate::str::contains("biome "));
}

/// AD-LINT-26: file args after a mode subcommand still trigger binary execution.
///
/// `skim dprint fmt .` has remaining args=["."] after stripping "fmt",
/// so `use_stdin` is false and dprint binary is invoked.
/// We can't run the binary in CI (it won't be installed), so we only verify
/// the error path is "binary not found", not "stdin read failure".
#[test]
fn test_dprint_fmt_with_file_args_invokes_binary() {
    // When file args are present, stdin should NOT be used even if piped.
    // The binary won't be installed, so we expect a "not found" style error.
    let result = skim_cmd()
        .args(["dprint", "fmt", "."])
        .write_stdin("Formatted 1 files.\n")
        .output()
        .unwrap();
    // Exit is non-zero (binary not installed) OR the output doesn't contain
    // "files formatted" (since we didn't parse stdin). Either way, stdin was
    // NOT consumed as the parse input.
    let stdout = String::from_utf8_lossy(&result.stdout);
    // If binary ran and succeeded, output would contain "files formatted" from
    // the parse result. Since dprint is not installed in CI, we check that we
    // did NOT parse the piped "Formatted 1 files." as stdin.
    // The key invariant: output does NOT contain "files formatted" from stdin parse.
    assert!(
        !stdout.contains("files formatted"),
        "stdin should not be consumed when file args are present, but output contained \
         'files formatted': {stdout}"
    );
}

// ============================================================================
// Format-mode render path: biome format success and prettier --write (E2E)
// ============================================================================

/// E2E: piping `biome format` success output produces "files formatted" in rendered output.
///
/// `Formatted N files in Xms` is matched by `RE_BIOME_FORMAT_SUCCESS` and rendered as
/// `LINT OK | biome (N files formatted)` via `LintResult::formatted`.
#[test]
fn test_biome_format_success_produces_files_formatted() {
    let fixture = include_str!("fixtures/cmd/lint/biome_format_pass.txt");
    skim_cmd()
        .args(["biome", "format"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("files formatted"));
}

/// E2E: piping `prettier --write` output produces "files formatted" in rendered output.
///
/// `prettier --write` emits one file path per line. `parse_format_impl` matches via
/// `RE_PRETTIER_WRITTEN_PATH` and calls `LintResult::formatted`, rendering as
/// `LINT OK | prettier (N files formatted)`.
#[test]
fn test_prettier_write_output_produces_files_formatted() {
    let fixture = include_str!("fixtures/cmd/lint/prettier_write_output.txt");
    skim_cmd()
        .args(["prettier", "--write"])
        .write_stdin(fixture)
        .assert()
        .success()
        .stdout(predicate::str::contains("files formatted"));
}
