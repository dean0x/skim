//! Integration tests for `skim go test` subcommand (#49).
//!
//! v2.8.0: Flat dispatch — `skim go test` replaces `skim test go`.

use predicates::prelude::*;
use std::process::Command as StdCommand;
mod common;

// ============================================================================
// Help and basic routing
// ============================================================================

#[test]
fn test_skim_go_help() {
    // v2.8.0: `skim go --help` — "test" is no longer a subcommand.
    common::skim()
        .arg("go")
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim go"));
}

// v2.8.0: "test" is no longer a subcommand. Unknown runner tests via
// `skim test nonexistent` are removed — unknown names are handled at the
// dispatch level as unknown subcommands.

// ============================================================================
// Real `go test` integration (gated on Go being installed)
// ============================================================================

#[test]
fn test_skim_test_go_real_execution() {
    // Gate: skip if Go is not installed
    if StdCommand::new("go").arg("version").output().is_err() {
        eprintln!("Skipping: Go not installed");
        return;
    }

    // Create a minimal Go project in a temp dir
    let dir = tempfile::TempDir::new().unwrap();
    let go_mod = dir.path().join("go.mod");
    let go_test_file = dir.path().join("add_test.go");

    std::fs::write(&go_mod, "module example.com/test\n\ngo 1.21\n").unwrap();

    std::fs::write(
        &go_test_file,
        r#"package test

import "testing"

func TestAdd(t *testing.T) {
    if 1+1 != 2 {
        t.Fatal("math is broken")
    }
}
"#,
    )
    .unwrap();

    common::skim()
        .current_dir(dir.path())
        .arg("go")
        .arg("test")
        .arg("./...")
        .assert()
        .success()
        // One package: the text of go itself is shorter than a summary.
        .stdout(predicate::str::starts_with("ok  \texample.com/test\t"));

    // Test code that does not compile is a failure with its compiler error.
    std::fs::write(
        &go_test_file,
        "package test\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) { undefined_x() }\n",
    )
    .unwrap();
    for args in [&["go", "test", "./..."][..], &["go", "test", "-v", "./..."]] {
        let run = common::skim()
            .current_dir(dir.path())
            .args(args)
            .assert()
            .code(1)
            .stdout(
                predicate::str::contains("[build failed]")
                    .and(predicate::str::contains("pass:").not())
                    .and(predicate::str::contains("\"Action\"").not()),
            );
        // go writes the compiler error to stdout as an event, or to stderr as text.
        let output = run.get_output();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let count = format!("{stdout}{stderr}")
            .matches("undefined: undefined_x")
            .count();
        assert_eq!(count, 1, "stdout: {stdout}\nstderr: {stderr}");
    }
}

/// Piped output has no exit code, so a failed package decides.
#[test]
fn piped_go_output_with_a_failed_package_is_a_failure() {
    let json = include_str!("fixtures/plain_parity/go_build_failure.json");
    let text = "=== RUN   TestOk\n--- PASS: TestOk (0.00s)\nPASS\nok  \texample.com/a\t0.1s\n\
                FAIL\texample.com/bad [build failed]\nFAIL\n";
    for input in [json, text] {
        common::skim()
            .args(["go", "test"])
            .write_stdin(input)
            .assert()
            .code(1)
            .stdout(
                predicate::str::contains("FAIL\texample.com/bad [build failed]")
                    .and(predicate::str::contains("fail: 0").not()),
            );
    }
}

/// go gives all arguments after `-args`, `--args` or `--` to the test binary, so
/// skim puts its `-json` flag before them.
#[test]
fn arguments_of_the_test_binary_get_no_flag_of_skim() {
    if StdCommand::new("go").arg("version").output().is_err() {
        eprintln!("Skipping: Go not installed");
        return;
    }
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("go.mod"), "module ex.com/a\n\ngo 1.21\n").unwrap();
    std::fs::write(
        dir.path().join("a_test.go"),
        "package a\n\nimport (\n\t\"flag\"\n\t\"testing\"\n)\n\nvar n = flag.Int(\"n\", 0, \"\")\n\n\
         func TestN(t *testing.T) {\n\tif *n != 1 {\n\t\tt.Fatal(*n)\n\t}\n}\n",
    )
    .unwrap();
    for args in [&["-args", "-n=1"][..], &["--args", "-n=1"]] {
        common::skim()
            .current_dir(dir.path())
            .args(["go", "test"])
            .args(args)
            .timeout(std::time::Duration::from_secs(120))
            .assert()
            .code(0)
            .stdout(predicate::str::starts_with("ok  \tex.com/a\t"));
    }
}
