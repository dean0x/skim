//! CLI integration tests for directory processing
//!
//! Tests recursive directory processing with auto-detection

mod common;

use predicates::prelude::*;
use std::fs;
use tempfile::TempDir;

#[test]
fn test_directory_single_language() {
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
        .arg(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("function test1"))
        .stdout(predicate::str::contains("function test2"))
        .stdout(predicate::str::contains("function test3"));
}

#[test]
fn test_directory_mixed_languages() {
    let temp_dir = TempDir::new().unwrap();

    // Create files with different languages
    fs::write(temp_dir.path().join("test.ts"), "function tsFunc() {}").unwrap();
    fs::write(temp_dir.path().join("test.py"), "def py_func(): pass").unwrap();
    fs::write(temp_dir.path().join("test.rs"), "fn rust_func() {}").unwrap();

    let output = common::skim()
        .arg(temp_dir.path())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8(output).unwrap();

    // Verify all languages are processed
    assert!(stdout.contains("tsFunc"));
    assert!(stdout.contains("py_func"));
    assert!(stdout.contains("rust_func"));
}

#[test]
fn test_directory_recursive() {
    let temp_dir = TempDir::new().unwrap();

    // Create nested directory structure
    fs::create_dir_all(temp_dir.path().join("src/utils")).unwrap();
    fs::write(temp_dir.path().join("root.ts"), "function root() {}").unwrap();
    fs::write(temp_dir.path().join("src/main.ts"), "function main() {}").unwrap();
    fs::write(
        temp_dir.path().join("src/utils/helper.ts"),
        "function helper() {}",
    )
    .unwrap();

    let output = common::skim()
        .arg(temp_dir.path())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8(output).unwrap();

    // Verify all nested files are processed
    assert!(stdout.contains("root"));
    assert!(stdout.contains("main"));
    assert!(stdout.contains("helper"));
}

#[test]
fn test_directory_with_headers() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("a.ts"), "function a() {}").unwrap();
    fs::write(temp_dir.path().join("b.ts"), "function b() {}").unwrap();

    common::skim()
        .arg(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("/a.ts"))
        .stdout(predicate::str::contains("/b.ts"));
}

#[test]
fn test_directory_no_header_flag() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("a.ts"), "function a() {}").unwrap();
    fs::write(temp_dir.path().join("b.ts"), "function b() {}").unwrap();

    common::skim()
        .arg(temp_dir.path())
        .arg("--no-header")
        .assert()
        .success()
        .stdout(predicate::str::contains("// === ").not());
}

#[test]
fn literal_bracket_directory_works_in_explicit_list() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("[ab]")).unwrap();
    fs::write(dir.path().join("[ab]/inside.ts"), "function inside() {}\n").unwrap();
    fs::write(dir.path().join("extra.ts"), "function extra() {}\n").unwrap();
    common::skim_sandboxed(dir.path())
        .env("PATH", common::hermetic_path())
        .args(["[ab]", "extra.ts"])
        .assert()
        .stdout(predicate::str::contains("function inside"))
        .stdout(predicate::str::contains("function extra"))
        .success();
}

#[test]
fn test_directory_empty() {
    let temp_dir = TempDir::new().unwrap();

    common::skim_sandboxed(temp_dir.path())
        .env("PATH", common::hermetic_path())
        .arg(".")
        .assert()
        .failure()
        .stderr(predicate::str::contains("No files found"))
        .stderr(predicate::str::contains("--no-ignore").not());
}

#[test]
fn empty_directory_in_list_has_no_ignore_hint() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("empty")).unwrap();
    fs::write(dir.path().join("extra.ts"), "function extra() {}\n").unwrap();
    common::skim_sandboxed(dir.path())
        .env("PATH", common::hermetic_path())
        .args(["empty", "extra.ts"])
        .assert()
        .stderr(predicate::str::contains(
            "No files found in directory 'empty'",
        ))
        .stderr(predicate::str::contains("--no-ignore").not())
        .stdout(predicate::str::contains("function extra"))
        .success();
}

#[test]
fn test_directory_only_unsupported_files() {
    let temp_dir = TempDir::new().unwrap();

    // Create files with unsupported extensions
    fs::write(temp_dir.path().join("file.txt"), "some text").unwrap();
    fs::write(temp_dir.path().join("file.md.bak"), "backup").unwrap();

    common::skim()
        .arg(temp_dir.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("No files found"));
}

#[test]
fn test_directory_with_modes() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(
        temp_dir.path().join("test.ts"),
        "function test() { console.log('impl'); }",
    )
    .unwrap();

    // Test structure mode (default)
    common::skim()
        .arg(temp_dir.path())
        .arg("--mode=structure")
        .assert()
        .success()
        .stdout(predicate::str::contains("function test"))
        .stdout(predicate::str::contains("{...}"));

    // Test signatures mode
    common::skim()
        .arg(temp_dir.path())
        .arg("--mode=signatures")
        .assert()
        .success()
        .stdout(predicate::str::contains("function test"));
}

#[test]
fn test_directory_with_jobs_flag() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("a.ts"), "function a() {}").unwrap();
    fs::write(temp_dir.path().join("b.ts"), "function b() {}").unwrap();
    fs::write(temp_dir.path().join("c.ts"), "function c() {}").unwrap();

    common::skim()
        .arg(temp_dir.path())
        .arg("--jobs")
        .arg("2")
        .assert()
        .success()
        .stdout(predicate::str::contains("function a"))
        .stdout(predicate::str::contains("function b"))
        .stdout(predicate::str::contains("function c"));
}

#[test]
fn test_directory_skips_symlinks() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("real.ts"), "function real() {}").unwrap();

    // Create a symlink (skip on Windows if not supported)
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        let _ = symlink(
            temp_dir.path().join("real.ts"),
            temp_dir.path().join("link.ts"),
        );

        // The ignore crate silently skips symlinks (follow_links=false).
        // Verify the real file is processed but the symlink is not duplicated.
        let output = common::skim()
            .arg(temp_dir.path())
            .arg("--no-header")
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();

        let stdout = String::from_utf8(output).unwrap();
        // The real file should be processed exactly once
        assert!(
            stdout.contains("function real"),
            "real file should be in output"
        );
        // Count occurrences of "function real" to ensure symlink was not followed
        let count = stdout.matches("function real").count();
        assert_eq!(
            count, 1,
            "expected exactly 1 occurrence (symlink should be skipped), got: {count}"
        );
    }
}

#[test]
fn test_directory_with_subdirectory() {
    let temp_dir = TempDir::new().unwrap();

    // Create subdirectory
    fs::create_dir_all(temp_dir.path().join("subdir")).unwrap();
    fs::write(temp_dir.path().join("subdir/file.ts"), "function sub() {}").unwrap();

    common::skim()
        .arg(temp_dir.path().join("subdir"))
        .assert()
        .success()
        .stdout(predicate::str::contains("function sub"));
}

#[test]
fn test_directory_language_override_ignored() {
    let temp_dir = TempDir::new().unwrap();

    // Create mixed language files
    fs::write(temp_dir.path().join("test.ts"), "function ts() {}").unwrap();
    fs::write(temp_dir.path().join("test.py"), "def py(): pass").unwrap();

    // Even with --language flag, each file should be auto-detected
    let output = common::skim()
        .arg(temp_dir.path())
        .arg("--language=typescript")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8(output).unwrap();

    // Both should be processed correctly by their own language
    assert!(stdout.contains("ts"));
    assert!(stdout.contains("py"));
}

#[test]
fn test_directory_current_directory() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("test.ts"), "function test() {}").unwrap();

    // Using "." should work
    common::skim()
        .arg(".")
        .current_dir(temp_dir.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("function test"));
}

// ========================================================================
// Gitignore support tests
// ========================================================================

/// Helper: create a minimal .git directory so the ignore crate recognises
/// the directory as a git repository and applies .gitignore rules.
///
/// NOTE: Duplicated in `cli_glob.rs`. Keep both in sync.
fn init_fake_git_repo(dir: &std::path::Path) {
    fs::create_dir_all(dir.join(".git")).unwrap();
}

#[test]
fn test_directory_respects_gitignore() {
    let temp_dir = TempDir::new().unwrap();
    init_fake_git_repo(temp_dir.path());

    // Create .gitignore that ignores the "ignored_dir/" directory
    fs::write(temp_dir.path().join(".gitignore"), "ignored_dir/\n").unwrap();

    // Create a visible file and an ignored file
    fs::write(temp_dir.path().join("visible.ts"), "function visible() {}").unwrap();
    fs::create_dir_all(temp_dir.path().join("ignored_dir")).unwrap();
    fs::write(
        temp_dir.path().join("ignored_dir/secret.ts"),
        "function secret() {}",
    )
    .unwrap();

    let output = common::skim()
        .arg(temp_dir.path())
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
        !stdout.contains("function secret"),
        "gitignored file should NOT be in output"
    );
}

#[test]
fn test_directory_no_ignore_includes_gitignored() {
    let temp_dir = TempDir::new().unwrap();
    init_fake_git_repo(temp_dir.path());

    fs::write(temp_dir.path().join(".gitignore"), "ignored_dir/\n").unwrap();

    fs::write(temp_dir.path().join("visible.ts"), "function visible() {}").unwrap();
    fs::create_dir_all(temp_dir.path().join("ignored_dir")).unwrap();
    fs::write(
        temp_dir.path().join("ignored_dir/secret.ts"),
        "function secret() {}",
    )
    .unwrap();

    let output = common::skim()
        .arg(temp_dir.path())
        .arg("--no-header")
        .arg("--no-ignore")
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
        stdout.contains("function secret"),
        "with --no-ignore, gitignored file SHOULD be in output"
    );
}

#[test]
fn test_directory_skips_hidden_files_by_default() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("visible.ts"), "function visible() {}").unwrap();
    fs::write(temp_dir.path().join(".hidden.ts"), "function hidden() {}").unwrap();

    let output = common::skim()
        .arg(temp_dir.path())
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
        !stdout.contains("function hidden"),
        "hidden file should NOT be in output by default"
    );
}

#[test]
fn test_directory_no_ignore_shows_hidden_files() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("visible.ts"), "function visible() {}").unwrap();
    fs::write(temp_dir.path().join(".hidden.ts"), "function hidden() {}").unwrap();

    let output = common::skim()
        .arg(temp_dir.path())
        .arg("--no-header")
        .arg("--no-ignore")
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
        stdout.contains("function hidden"),
        "with --no-ignore, hidden file SHOULD be in output"
    );
}

#[test]
fn test_directory_gitignore_without_git_repo() {
    let temp_dir = TempDir::new().unwrap();
    // Deliberately NO .git/ directory — .gitignore should still be respected
    // because we configure require_git(false)

    fs::write(temp_dir.path().join(".gitignore"), "ignored.ts\n").unwrap();

    fs::write(temp_dir.path().join("visible.ts"), "function visible() {}").unwrap();
    fs::write(temp_dir.path().join("ignored.ts"), "function ignored() {}").unwrap();

    let output = common::skim()
        .arg(temp_dir.path())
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
        !stdout.contains("function ignored"),
        ".gitignore should be respected even without .git/ directory"
    );
}

#[test]
fn test_directory_skips_hidden_directories() {
    let temp_dir = TempDir::new().unwrap();

    fs::write(temp_dir.path().join("visible.ts"), "function visible() {}").unwrap();
    fs::create_dir_all(temp_dir.path().join(".hidden_dir")).unwrap();
    fs::write(
        temp_dir.path().join(".hidden_dir/file.ts"),
        "function in_hidden_dir() {}",
    )
    .unwrap();

    let output = common::skim()
        .arg(temp_dir.path())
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
        !stdout.contains("function in_hidden_dir"),
        "files in hidden directories should NOT be in output"
    );
}

#[test]
fn test_directory_nested_gitignore() {
    let temp_dir = TempDir::new().unwrap();
    init_fake_git_repo(temp_dir.path());

    // Root .gitignore ignores the "build/" directory
    fs::write(temp_dir.path().join(".gitignore"), "build/\n").unwrap();

    // Subdirectory .gitignore ignores *.generated.ts files
    fs::create_dir_all(temp_dir.path().join("src")).unwrap();
    fs::write(temp_dir.path().join("src/.gitignore"), "*.generated.ts\n").unwrap();

    // Create files that should be visible
    fs::write(temp_dir.path().join("src/app.ts"), "function app() {}").unwrap();

    // Create files that should be ignored by root .gitignore
    fs::create_dir_all(temp_dir.path().join("build")).unwrap();
    fs::write(
        temp_dir.path().join("build/bundle.ts"),
        "function bundle() {}",
    )
    .unwrap();

    // Create files that should be ignored by nested .gitignore
    fs::write(
        temp_dir.path().join("src/schema.generated.ts"),
        "function generated() {}",
    )
    .unwrap();

    let output = common::skim()
        .arg(temp_dir.path())
        .arg("--no-header")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8(output).unwrap();
    assert!(
        stdout.contains("function app"),
        "non-ignored file should be in output"
    );
    assert!(
        !stdout.contains("function bundle"),
        "file in build/ should be excluded by root .gitignore"
    );
    assert!(
        !stdout.contains("function generated"),
        "*.generated.ts should be excluded by nested src/.gitignore"
    );
}

#[test]
fn test_directory_no_ignore_hint_in_error() {
    let temp_dir = TempDir::new().unwrap();
    init_fake_git_repo(temp_dir.path());

    // Gitignore ignores all .ts files — so the directory has no processable files
    fs::write(temp_dir.path().join(".gitignore"), "*.ts\n").unwrap();
    fs::write(temp_dir.path().join("only.ts"), "function only() {}").unwrap();

    common::skim_sandboxed(temp_dir.path())
        .env("PATH", common::hermetic_path())
        .arg(".")
        .assert()
        .failure()
        .stderr(predicate::str::contains("No files found"))
        .stderr(predicate::str::contains("--no-ignore"));
}

#[test]
fn ignored_file_in_list_directory_gives_ignore_hint() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join(".gitignore"), "src/only.ts\n").unwrap();
    fs::write(dir.path().join("src/only.ts"), "function only() {}\n").unwrap();
    fs::write(dir.path().join("extra.ts"), "function extra() {}\n").unwrap();
    common::skim_sandboxed(dir.path())
        .env("PATH", common::hermetic_path())
        .args(["src", "extra.ts"])
        .assert()
        .stderr(predicate::str::contains(
            "No files found in directory 'src'",
        ))
        .stderr(predicate::str::contains("--no-ignore"))
        .stdout(predicate::str::contains("function extra"))
        .stdout(predicate::str::contains("function only").not())
        .success();
}

/// The stdout of a run in `dir`.
fn stdout_in(dir: &TempDir, args: &[&str]) -> String {
    let output = common::skim()
        .current_dir(dir.path())
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_folder_or_a_glob_with_one_file_prints_the_path() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/only.ts"), "type Only = string;\n").unwrap();

    for args in [
        &["src"][..],
        &["src/*.ts"],
        &["src", "src"],
        &["src", "--tokens", "15000", "--show-stats"],
        &["src", "--mode=signatures"],
    ] {
        let stdout = stdout_in(&dir, args);
        assert!(stdout.starts_with("// src/only.ts\n"), "{args:?}: {stdout}");
        assert_eq!(stdout.matches("// src/only.ts").count(), 1, "{args:?}");
    }
}

#[test]
fn one_file_that_the_command_names_prints_no_path() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/only.ts"), "type Only = string;\n").unwrap();

    for args in [
        &["src/only.ts"][..],
        &["src/only.ts", "src/only.ts"],
        &["src/only.ts", "src"],
        &["src", "--no-header"],
    ] {
        let stdout = stdout_in(&dir, args);
        assert_eq!(stdout, "type Only = string;\n", "{args:?}");
    }
}

#[test]
fn the_path_of_one_file_counts_in_the_token_budget() {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/only.ts"), "type Only = string;\n").unwrap();

    // The body alone fits in 5 tokens, the body with its header does not.
    assert_eq!(
        stdout_in(&dir, &["src", "--no-header", "--tokens", "5"]),
        "type Only = string;\n"
    );
    let stdout = stdout_in(&dir, &["src", "--tokens", "5"]);
    assert!(!stdout.contains("type Only"), "{stdout}");
}
