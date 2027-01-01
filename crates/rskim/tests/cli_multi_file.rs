//! Integration tests for multiple file arguments.
//!
//! Covers `skim file1.ts file2.ts file3.ts` — the ability to pass multiple
//! positional arguments just like `cat file1 file2 file3`.  This is separate
//! from glob patterns (tested in `cli_glob.rs`) even though the underlying
//! dispatch overlaps.

use predicates::prelude::*;
use std::fs;
use tempfile::TempDir;
mod common;

// ============================================================================
// Happy path — multiple plain file arguments
// ============================================================================

#[test]
fn test_multi_file_two_args_both_processed() {
    let temp = TempDir::new().unwrap();

    fs::write(
        temp.path().join("alpha.ts"),
        "function alpha() { return 1; }",
    )
    .unwrap();
    fs::write(temp.path().join("beta.ts"), "function beta() { return 2; }").unwrap();

    common::skim()
        .arg(temp.path().join("alpha.ts"))
        .arg(temp.path().join("beta.ts"))
        .assert()
        .success()
        .stdout(predicate::str::contains("function alpha"))
        .stdout(predicate::str::contains("function beta"));
}

#[test]
fn test_multi_file_three_args() {
    let temp = TempDir::new().unwrap();

    fs::write(temp.path().join("one.ts"), "function one() { return 1; }").unwrap();
    fs::write(temp.path().join("two.ts"), "function two() { return 2; }").unwrap();
    fs::write(
        temp.path().join("three.ts"),
        "function three() { return 3; }",
    )
    .unwrap();

    common::skim()
        .arg(temp.path().join("one.ts"))
        .arg(temp.path().join("two.ts"))
        .arg(temp.path().join("three.ts"))
        .assert()
        .success()
        .stdout(predicate::str::contains("function one"))
        .stdout(predicate::str::contains("function two"))
        .stdout(predicate::str::contains("function three"));
}

#[test]
fn test_multi_file_mixed_languages() {
    let temp = TempDir::new().unwrap();

    fs::write(
        temp.path().join("main.rs"),
        "fn main() { println!(\"hello\"); }",
    )
    .unwrap();
    fs::write(temp.path().join("script.py"), "def run():\n    pass\n").unwrap();

    common::skim()
        .arg(temp.path().join("main.rs"))
        .arg(temp.path().join("script.py"))
        .assert()
        .success()
        .stdout(predicate::str::contains("fn main"))
        .stdout(predicate::str::contains("def run"));
}

// ============================================================================
// Headers in multi-file output
// ============================================================================

#[test]
fn test_multi_file_shows_headers() {
    let temp = TempDir::new().unwrap();

    fs::write(temp.path().join("a.ts"), "function a() {}").unwrap();
    fs::write(temp.path().join("b.ts"), "function b() {}").unwrap();

    let output = common::skim()
        .arg(temp.path().join("a.ts"))
        .arg(temp.path().join("b.ts"))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let stdout = String::from_utf8_lossy(&output);
    // Headers are emitted as "// {full path}" — check the exact prefix+path.
    let header_a = format!("// {}", temp.path().join("a.ts").display());
    let header_b = format!("// {}", temp.path().join("b.ts").display());
    assert!(
        stdout.contains(&header_a),
        "Expected header '{header_a}', got:\n{stdout}"
    );
    assert!(
        stdout.contains(&header_b),
        "Expected header '{header_b}', got:\n{stdout}"
    );
}

fn assert_rewrite_origin_keeps_repeats(flags: &[&str]) {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("c.ts"), "function c() { return 3 }\n").unwrap();

    let output = common::skim_sandboxed(dir.path())
        .current_dir(dir.path())
        .env("SKIM_REWRITTEN_FROM", "cat")
        .args(flags)
        .args(["c.ts", "c.ts"])
        .assert()
        .success()
        .get_output()
        .clone();

    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "// c.ts\nfunction c()  {...}\n\n// c.ts\nfunction c()  {...}\n"
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(
        stderr.contains("each file starts with a // <path> header; ")
            && stderr.contains(": 2/2 files "),
        "{stderr}"
    );
}

#[test]
fn test_default_run_keeps_repeated_rewrite_operands() {
    assert_rewrite_origin_keeps_repeats(&[]);
}

#[test]
fn test_tokens_run_keeps_repeated_rewrite_operands() {
    assert_rewrite_origin_keeps_repeats(&["--tokens", "512"]);
}

#[cfg(unix)]
#[test]
fn test_control_characters_in_a_path_keep_the_header_on_one_line() {
    let dir = TempDir::new().unwrap();
    let path = "a\nb\rc\td\x1be\x7f.ts";
    let body = "function a() {}\n";
    if let Err(error) = fs::write(dir.path().join(path), body) {
        if matches!(
            error.kind(),
            std::io::ErrorKind::InvalidInput | std::io::ErrorKind::Unsupported
        ) {
            return;
        }
        panic!("cannot write fixture: {error}");
    }
    fs::write(dir.path().join("normal.ts"), body).unwrap();

    common::skim_sandboxed(dir.path())
        .current_dir(dir.path())
        .args(["--mode=full", path, "normal.ts"])
        .assert()
        .success()
        .stdout("// a\\nb\\rc\\td\\u{1b}e\\u{7f}.ts\nfunction a() {}\n\n// normal.ts\nfunction a() {}\n");
}

#[test]
fn a_hidden_character_in_the_path_of_a_one_file_folder_is_visible_in_the_header() {
    let dir = TempDir::new().unwrap();
    let body = "type Mask = string;\n";
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/a\u{85}b\u{202e}c.ts"), body).unwrap();

    for flags in [&[][..], &["--tokens", "400"]] {
        common::skim_sandboxed(dir.path())
            .current_dir(dir.path())
            .arg("src")
            .args(flags)
            .assert()
            .success()
            .stdout(format!("// src/a\\u{{85}}b\\u{{202e}}c.ts\n{body}"));
    }
}

/// An explicit list keeps command-line order, as `cat` does. A glob is sorted
/// inside its own argument, and the first time a path appears wins.
#[test]
fn test_multi_file_keeps_command_line_order_and_first_duplicate() {
    let home = TempDir::new().unwrap();
    fs::create_dir(home.path().join("src")).unwrap();
    let files = [
        ("b.ts", "function b() { return 2; }\n"),
        ("src/c.ts", "function c() { return 3; }\n"),
        ("src/d.ts", "function d() { return 4; }\n"),
        ("a.ts", "function a() { return 1; }\n"),
    ];
    for (path, text) in files {
        fs::write(home.path().join(path), text).unwrap();
    }
    let args = ["b.ts", "src/*.ts", "a.ts", "b.ts", "src/c.ts"];

    let mut views = Vec::new();
    for jobs in ["1", "4"] {
        let output = common::skim_sandboxed(home.path())
            .args(args)
            .args(["--mode=full", "--no-cache", "--jobs", jobs])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        let stdout = String::from_utf8(output).unwrap();
        let headers: Vec<&str> = stdout.lines().filter(|l| l.starts_with("// ")).collect();
        assert_eq!(
            headers,
            ["// b.ts", "// src/c.ts", "// src/d.ts", "// a.ts"],
            "--jobs {jobs}:\n{stdout}"
        );
        views.push(stdout);
    }
    assert_eq!(views[0], views[1], "output must not depend on --jobs");

    common::skim_sandboxed(home.path())
        .env("SKIM_PASSTHROUGH", "1")
        .args(args)
        .assert()
        .success()
        .stdout(files.map(|(_, text)| text).concat());
}

#[test]
fn test_multi_file_no_header_flag() {
    let temp = TempDir::new().unwrap();

    fs::write(temp.path().join("a.ts"), "function a() {}").unwrap();
    fs::write(temp.path().join("b.ts"), "function b() {}").unwrap();

    // Headers use the format "// {path}" — assert none appear with --no-header
    common::skim()
        .arg(temp.path().join("a.ts"))
        .arg(temp.path().join("b.ts"))
        .arg("--no-header")
        .assert()
        .success()
        .stdout(predicate::str::contains("// ").not());
}

// ============================================================================
// Mode flag propagates to all files
// ============================================================================

#[test]
fn test_multi_file_signatures_mode_applied_to_all() {
    let temp = TempDir::new().unwrap();

    // Signatures mode strips bodies — `return 1` must not appear
    fs::write(
        temp.path().join("a.ts"),
        "function a(): number { return 1; }",
    )
    .unwrap();
    fs::write(
        temp.path().join("b.ts"),
        "function b(): number { return 2; }",
    )
    .unwrap();

    common::skim()
        .arg(temp.path().join("a.ts"))
        .arg(temp.path().join("b.ts"))
        .arg("--mode=signatures")
        .assert()
        .success()
        .stdout(predicate::str::contains("function a"))
        .stdout(predicate::str::contains("function b"))
        .stdout(predicate::str::contains("return").not());
}

// ============================================================================
// Error cases
// ============================================================================

#[test]
fn test_multi_file_nonexistent_file_warns_but_succeeds() {
    // When some files exist and some don't, skim processes the valid ones and
    // warns about the missing ones on stderr (like `cat` behaviour).
    let temp = TempDir::new().unwrap();

    fs::write(temp.path().join("real.ts"), "function real() {}").unwrap();

    common::skim()
        .arg(temp.path().join("real.ts"))
        .arg(temp.path().join("ghost.ts")) // does not exist
        .assert()
        .success()
        .stdout(predicate::str::contains("function real"))
        .stderr(predicate::str::contains("ghost.ts").or(predicate::str::contains("not found")));
}

#[test]
fn test_multi_file_all_nonexistent_fails() {
    // When ALL specified files are missing, the command fails.
    let temp = TempDir::new().unwrap();

    common::skim()
        .arg(temp.path().join("ghost1.ts"))
        .arg(temp.path().join("ghost2.ts"))
        .assert()
        .failure()
        .stderr(predicate::str::contains("ghost1.ts").or(predicate::str::contains("not found")));
}

#[test]
fn test_multi_file_stdin_mixed_fails() {
    // Stdin ('-') cannot be combined with file arguments.
    let temp = TempDir::new().unwrap();
    fs::write(temp.path().join("file.ts"), "function f() {}").unwrap();

    common::skim()
        .arg("-")
        .arg(temp.path().join("file.ts"))
        .assert()
        .failure()
        .stderr(predicate::str::contains("stdin").or(predicate::str::contains("cannot")));
}

#[test]
fn test_multi_file_filename_flag_rejected() {
    // --filename is only meaningful for stdin ('-'). When multiple file
    // arguments are given, the flag must be rejected with a clear error.
    let temp = TempDir::new().unwrap();
    fs::write(temp.path().join("file1.ts"), "function f1() {}").unwrap();
    fs::write(temp.path().join("file2.ts"), "function f2() {}").unwrap();

    common::skim()
        .arg("--filename=main.rs")
        .arg(temp.path().join("file1.ts"))
        .arg(temp.path().join("file2.ts"))
        .assert()
        .failure()
        .stderr(predicate::str::contains("--filename").or(predicate::str::contains("stdin")));
}

// ============================================================================
// Mixing plain files and glob patterns in multiple args
// ============================================================================

#[test]
fn test_multi_file_mix_plain_and_glob() {
    let temp = TempDir::new().unwrap();

    fs::write(temp.path().join("explicit.ts"), "function explicit() {}").unwrap();
    fs::write(temp.path().join("glob1.ts"), "function glob1() {}").unwrap();
    fs::write(temp.path().join("glob2.ts"), "function glob2() {}").unwrap();

    // Pass explicit.ts as a plain arg and use a glob to match glob*.ts
    let glob_pattern = format!("{}/*.ts", temp.path().display());

    common::skim()
        .arg(temp.path().join("explicit.ts"))
        .arg(&glob_pattern)
        .assert()
        .success()
        .stdout(predicate::str::contains("function explicit"))
        .stdout(
            predicate::str::contains("function glob1")
                .or(predicate::str::contains("function glob2")),
        );
}
