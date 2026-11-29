//! CLI integration tests for glob pattern processing
//!
//! Tests multi-file processing with glob patterns

use predicates::prelude::*;
use std::fs;
use tempfile::TempDir;
mod common;

const BRACKET_FILE: &str = "[ab].ts";
const BRACKET_SOURCE: &str = "function literal() { return 1; }\n";
const EXTRA_SOURCE: &str = "function extra() { return 2; }\n";

fn bracket_file_fixture() -> TempDir {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join(BRACKET_FILE), BRACKET_SOURCE).unwrap();
    fs::write(dir.path().join("a.ts"), "function expanded() {}\n").unwrap();
    dir
}

#[test]
fn literal_bracket_file_wins_over_glob() {
    let dir = bracket_file_fixture();
    common::skim_sandboxed(dir.path())
        .env("PATH", common::hermetic_path())
        .arg(BRACKET_FILE)
        .assert()
        .stdout(predicate::str::contains("function literal"))
        .stdout(predicate::str::contains("function expanded").not())
        .success();
}

#[test]
fn literal_bracket_file_works_in_explicit_list() {
    let dir = bracket_file_fixture();
    fs::write(dir.path().join("extra.ts"), EXTRA_SOURCE).unwrap();
    common::skim_sandboxed(dir.path())
        .env("PATH", common::hermetic_path())
        .args([BRACKET_FILE, "extra.ts"])
        .assert()
        .stdout(predicate::str::contains("function literal"))
        .stdout(predicate::str::contains("function extra"))
        .stdout(predicate::str::contains("function expanded").not())
        .success();
}

#[test]
fn literal_bracket_file_works_in_passthrough() {
    let dir = bracket_file_fixture();
    common::skim_sandboxed(dir.path())
        .env("PATH", common::hermetic_path())
        .env("SKIM_PASSTHROUGH", "1")
        .arg(BRACKET_FILE)
        .assert()
        .stdout(BRACKET_SOURCE)
        .success();
}

#[test]
fn literal_bracket_file_works_in_passthrough_list() {
    let dir = bracket_file_fixture();
    fs::write(dir.path().join("extra.ts"), EXTRA_SOURCE).unwrap();
    common::skim_sandboxed(dir.path())
        .env("PATH", common::hermetic_path())
        .env("SKIM_PASSTHROUGH", "1")
        .args([BRACKET_FILE, "extra.ts"])
        .assert()
        .stdout(format!("{BRACKET_SOURCE}{EXTRA_SOURCE}"))
        .success();
}

#[test]
fn literal_bracket_file_works_with_symbol() {
    let dir = bracket_file_fixture();
    common::skim_sandboxed(dir.path())
        .env("PATH", common::hermetic_path())
        .args([BRACKET_FILE, "--symbol", "literal"])
        .assert()
        .stdout(BRACKET_SOURCE)
        .success();
}

#[test]
fn bracket_glob_expands_without_a_literal_file() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.ts"), "function first() {}\n").unwrap();
    fs::write(dir.path().join("b.ts"), "function second() {}\n").unwrap();
    fs::write(dir.path().join("c.ts"), "function unmatched() {}\n").unwrap();
    common::skim_sandboxed(dir.path())
        .env("PATH", common::hermetic_path())
        .arg(BRACKET_FILE)
        .assert()
        .stdout(predicate::str::contains("function first"))
        .stdout(predicate::str::contains("function second"))
        .stdout(predicate::str::contains("function unmatched").not())
        .success();
}

#[cfg(unix)]
#[test]
fn broken_bracket_symlink_takes_glob_branch() {
    let dir = TempDir::new().unwrap();
    std::os::unix::fs::symlink("missing.ts", dir.path().join(BRACKET_FILE)).unwrap();
    fs::write(dir.path().join("a.ts"), "function expanded() {}\n").unwrap();
    common::skim_sandboxed(dir.path())
        .env("PATH", common::hermetic_path())
        .arg(BRACKET_FILE)
        .assert()
        .stdout(predicate::str::contains("function expanded"))
        .success();
}

#[test]
fn test_glob_single_pattern() {
    let temp_dir = TempDir::new().unwrap();

    // Create multiple TypeScript files
    fs::write(
        temp_dir.path().join("file1.ts"),
        "function test1() { return 1; }",
    )
    .unwrap();
    fs::write(
        temp_dir.path().join("file2.ts"),
        "function test2() { return 2; }",
    )
    .unwrap();
    fs::write(
        temp_dir.path().join("file3.ts"),
        "function test3() { return 3; }",
    )
    .unwrap();

    common::skim()
        .arg("*.ts")
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("function test1"))
        .stdout(predicate::str::contains("function test2"))
        .stdout(predicate::str::contains("function test3"));
}

#[test]
fn test_glob_with_headers() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("a.ts"), "function a() {}").unwrap();
    fs::write(temp_dir.path().join("b.ts"), "function b() {}").unwrap();

    common::skim()
        .arg("*.ts")
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("/a.ts"))
        .stdout(predicate::str::contains("/b.ts"));
}

#[test]
fn test_glob_no_header_flag() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("a.ts"), "function a() {}").unwrap();
    fs::write(temp_dir.path().join("b.ts"), "function b() {}").unwrap();

    common::skim()
        .arg("*.ts")
        .arg("--no-header")
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("// === ").not());
}

#[test]
fn test_glob_recursive_pattern() {
    let temp_dir = TempDir::new().unwrap();

    // Create nested directory structure
    fs::create_dir_all(temp_dir.path().join("src/utils")).unwrap();
    fs::write(temp_dir.path().join("src/main.ts"), "function main() {}").unwrap();
    fs::write(
        temp_dir.path().join("src/utils/helper.ts"),
        "function helper() {}",
    )
    .unwrap();

    // Note: On some systems, glob patterns might not work recursively without proper shell expansion
    // This test validates the basic glob functionality
    common::skim()
        .arg("src/*.ts")
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("function main"));
}

#[test]
fn test_glob_no_matches() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join(".gitignore"), "file.js\n").unwrap();
    fs::write(temp_dir.path().join("file.js"), "function test() {}").unwrap();

    common::skim_sandboxed(temp_dir.path())
        .env("PATH", common::hermetic_path())
        .arg("*.ts")
        .assert()
        .failure()
        .stderr(predicate::str::contains("No files found"))
        .stderr(predicate::str::contains("--no-ignore").not());
}

#[test]
fn test_glob_absolute_path_accepted() {
    // Absolute paths are legitimate and must NOT be rejected — AI agents and
    // shell users commonly pass fully-qualified paths.  /etc/*.conf is unlikely
    // to return results in a test environment, so we just verify the error is
    // "No files found" (pattern evaluated, no match) rather than a validation
    // rejection.
    common::skim()
        .arg("/nonexistent_skim_test_dir/*.conf")
        .assert()
        .failure()
        .stderr(predicate::str::contains("No files found"));
}

#[test]
fn test_glob_parent_traversal_rejected() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    common::skim_sandboxed(dir.path())
        .env("PATH", common::hermetic_path())
        .current_dir(dir.path().join("src"))
        .arg("../[ab].ts")
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot contain '..'"))
        .stderr(predicate::str::contains("parent directory traversal"));
}

#[test]
fn test_glob_with_jobs_flag() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("a.ts"), "function a() {}").unwrap();
    fs::write(temp_dir.path().join("b.ts"), "function b() {}").unwrap();
    fs::write(temp_dir.path().join("c.ts"), "function c() {}").unwrap();

    common::skim()
        .arg("*.ts")
        .arg("--jobs")
        .arg("2")
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("function a"))
        .stdout(predicate::str::contains("function b"))
        .stdout(predicate::str::contains("function c"));
}

#[test]
fn test_glob_jobs_too_high() {
    let temp_dir = TempDir::new().unwrap();
    fs::write(temp_dir.path().join("a.ts"), "function a() {}").unwrap();

    common::skim()
        .arg("*.ts")
        .arg("--jobs")
        .arg("200")
        .current_dir(temp_dir.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("--jobs value too high"))
        .stderr(predicate::str::contains("maximum: 128"));
}

#[test]
fn test_glob_brace_expansion() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("file.js"), "function js() {}").unwrap();
    fs::write(temp_dir.path().join("file.ts"), "function ts() {}").unwrap();
    fs::write(temp_dir.path().join("file.py"), "def py(): pass").unwrap();

    // Brace expansion is handled by skim's glob engine (not the shell),
    // so we test that *.{js,ts} matches both .js and .ts but not .py.
    let output = common::skim()
        .arg("*.{js,ts}")
        .arg("--no-header")
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8(output).unwrap();
    assert!(
        stdout.contains("function js"),
        "brace expansion should match .js files"
    );
    assert!(
        stdout.contains("function ts"),
        "brace expansion should match .ts files"
    );
    assert!(
        !stdout.contains("def py"),
        "brace expansion should NOT match .py files"
    );
}

// ========================================================================
// Gitignore support tests for glob patterns
// ========================================================================

/// Helper: create a minimal .git directory so the ignore crate recognises
/// the directory as a git repository and applies .gitignore rules.
///
/// NOTE: Duplicated in `cli_directory.rs`. Keep both in sync.
fn init_fake_git_repo(dir: &std::path::Path) {
    fs::create_dir_all(dir.join(".git")).unwrap();
}

#[test]
fn test_glob_respects_gitignore() {
    let temp_dir = TempDir::new().unwrap();
    init_fake_git_repo(temp_dir.path());

    // .gitignore ignores the "build/" directory
    fs::write(temp_dir.path().join(".gitignore"), "build/\n").unwrap();

    // Create visible and ignored files
    fs::write(temp_dir.path().join("visible.ts"), "function visible() {}").unwrap();
    fs::create_dir_all(temp_dir.path().join("build")).unwrap();
    fs::write(
        temp_dir.path().join("build/output.ts"),
        "function output() {}",
    )
    .unwrap();

    let output = common::skim()
        .arg("**/*.ts")
        .current_dir(temp_dir.path())
        .arg("--no-header")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8(output).unwrap();
    assert!(
        stdout.contains("function visible"),
        "visible file should be in output"
    );
    assert!(
        !stdout.contains("function output"),
        "gitignored file should NOT be in output"
    );
}

#[test]
fn test_glob_no_ignore_includes_gitignored() {
    let temp_dir = TempDir::new().unwrap();
    init_fake_git_repo(temp_dir.path());

    fs::write(temp_dir.path().join(".gitignore"), "build/\n").unwrap();

    fs::write(temp_dir.path().join("visible.ts"), "function visible() {}").unwrap();
    fs::create_dir_all(temp_dir.path().join("build")).unwrap();
    fs::write(
        temp_dir.path().join("build/output.ts"),
        "function output() {}",
    )
    .unwrap();

    let output = common::skim()
        .arg("**/*.ts")
        .arg("--no-ignore")
        .arg("--no-header")
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8(output).unwrap();
    assert!(
        stdout.contains("function visible"),
        "visible file should be in output"
    );
    assert!(
        stdout.contains("function output"),
        "with --no-ignore, gitignored file SHOULD be in output"
    );
}

#[test]
fn test_glob_skips_hidden_files() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("visible.ts"), "function visible() {}").unwrap();
    fs::write(temp_dir.path().join(".hidden.ts"), "function hidden() {}").unwrap();

    let output = common::skim()
        .arg("*.ts")
        .arg("--no-header")
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8(output).unwrap();
    assert!(
        stdout.contains("function visible"),
        "visible file should be in output"
    );
    assert!(
        !stdout.contains("function hidden"),
        "hidden file should NOT be matched by glob"
    );
}

#[test]
fn test_glob_respects_file_pattern_gitignore() {
    let temp_dir = TempDir::new().unwrap();
    init_fake_git_repo(temp_dir.path());

    // .gitignore ignores *.log files (file pattern, not directory pattern)
    fs::write(temp_dir.path().join(".gitignore"), "*.log\n").unwrap();

    fs::write(temp_dir.path().join("app.ts"), "function app() {}").unwrap();
    // Create a .log file that also happens to be matched by **/*
    fs::write(temp_dir.path().join("debug.log"), "some log content").unwrap();
    // Create a .ts file whose name contains "log" to ensure the pattern
    // only matches the extension, not substrings
    fs::write(temp_dir.path().join("logger.ts"), "function logger() {}").unwrap();

    let output = common::skim()
        .arg("*.*")
        .arg("--no-header")
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8(output).unwrap();
    assert!(
        stdout.contains("function app"),
        "app.ts should be in output"
    );
    assert!(
        stdout.contains("function logger"),
        "logger.ts should be in output (pattern is *.log, not *log*)"
    );
    assert!(
        !stdout.contains("some log content"),
        "debug.log should be excluded by .gitignore"
    );
}

#[test]
fn test_glob_no_ignore_hint_in_error() {
    let temp_dir = TempDir::new().unwrap();
    init_fake_git_repo(temp_dir.path());

    // Gitignore ignores all .ts files
    fs::write(temp_dir.path().join(".gitignore"), "*.ts\n").unwrap();
    fs::write(temp_dir.path().join("only.ts"), "function only() {}").unwrap();

    common::skim_sandboxed(temp_dir.path())
        .env("PATH", common::hermetic_path())
        .arg("*.ts")
        .assert()
        .failure()
        .stderr(predicate::str::contains("No files found"))
        .stderr(predicate::str::contains(
            "Hint: Files may be excluded by .gitignore",
        ))
        .stderr(predicate::str::contains("--no-ignore"))
        .stderr(predicate::str::contains("check stopped").not());
}

#[test]
fn test_glob_reports_incomplete_check_before_late_ignored_match() {
    let temp_dir = TempDir::new().unwrap();
    let root = temp_dir.path();
    init_fake_git_repo(root);
    fs::write(root.join(".gitignore"), "zz/\n").unwrap();
    fs::create_dir(root.join("zz")).unwrap();
    fs::write(root.join("zz/x.rs"), "fn late() {}\n").unwrap();
    fs::create_dir(root.join("aa")).unwrap();
    for index in 0..10_001 {
        fs::write(root.join(format!("aa/{index}.txt")), "").unwrap();
    }

    common::skim_sandboxed(root)
        .env("PATH", common::hermetic_path())
        .arg("**/*.rs")
        .assert()
        .failure()
        .stderr(predicate::str::contains("No files found"))
        .stderr(predicate::str::contains(
            "Ignore check stopped after 10000 entries. Use --no-ignore to include all files.",
        ))
        .stderr(predicate::str::contains("Files may be excluded by .gitignore").not());
}

#[test]
fn test_glob_omits_hint_when_complete_check_finds_no_match() {
    let temp_dir = TempDir::new().unwrap();
    let root = temp_dir.path();
    init_fake_git_repo(root);
    fs::write(root.join(".gitignore"), "*.txt\n").unwrap();
    fs::write(root.join("notes.txt"), "Some notes.\n").unwrap();

    common::skim_sandboxed(root)
        .env("PATH", common::hermetic_path())
        .arg("**/*.rs")
        .assert()
        .failure()
        .stderr(predicate::str::contains("No files found"))
        .stderr(predicate::str::contains("--no-ignore").not());
}
