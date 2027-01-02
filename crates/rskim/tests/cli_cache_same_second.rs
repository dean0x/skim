mod common;

use std::fs;
use std::path::Path;
use std::process::Output;
use std::time::SystemTime;
use tempfile::TempDir;

fn read(home: &Path, path: &Path, args: &[&str]) -> Output {
    common::skim_sandboxed(home)
        .env("SKIM_CACHE_DIR", home.join("parser-cache"))
        .arg(path)
        .args(args)
        .output()
        .unwrap()
}

fn stdout(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn mtime(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

fn set_mtime(path: &Path, mtime: SystemTime) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
}

#[test]
fn signatures_follow_a_same_size_edit_with_the_same_mtime() {
    let home = TempDir::new().unwrap();
    let path = home.path().join("source.rs");
    let source = format!(
        "fn alpha() -> u32 {{\n    // {}\n    42\n}}\n",
        "body ".repeat(80)
    );
    fs::write(&path, &source).unwrap();
    let modified = mtime(&path);
    let args = ["--mode=signatures"];

    let first = stdout(read(home.path(), &path, &args));
    assert_eq!(first.trim(), "fn alpha() -> u32");
    assert_eq!(stdout(read(home.path(), &path, &args)), first);

    let updated = source.replace("alpha", "bravo");
    assert_eq!(source.len(), updated.len());
    fs::write(&path, updated).unwrap();
    set_mtime(&path, modified);
    assert_eq!(mtime(&path), modified);

    let second = stdout(read(home.path(), &path, &args));
    assert_eq!(second.trim(), "fn bravo() -> u32");
    assert_eq!(stdout(read(home.path(), &path, &args)), second);
}

#[test]
fn symbol_reads_follow_a_same_size_edit_with_the_same_mtime() {
    let home = TempDir::new().unwrap();
    let path = home.path().join("source.rs");
    let source = "fn value() -> u32 { 1 }\n";
    let updated = "fn value() -> u32 { 2 }\n";
    let args = ["--symbol", "value"];
    fs::write(&path, source).unwrap();
    let modified = mtime(&path);

    assert_eq!(stdout(read(home.path(), &path, &args)), source);
    fs::write(&path, updated).unwrap();
    set_mtime(&path, modified);
    assert_eq!(mtime(&path), modified);

    assert_eq!(stdout(read(home.path(), &path, &args)), updated);
}

#[test]
fn file_and_symbol_reads_reject_invalid_sources_after_a_cached_read() {
    let home = TempDir::new().unwrap();
    let path = home.path().join("source.rs");
    fs::write(&path, "fn value() {}\n").unwrap();
    let modified = mtime(&path);
    let modes: [&[&str]; 2] = [&["--mode=signatures"], &["--symbol", "value"]];
    for args in &modes {
        assert!(read(home.path(), &path, args).status.success());
    }

    fs::write(&path, b"fn value() {\xff}\n").unwrap();
    set_mtime(&path, modified);
    assert_read_errors(
        home.path(),
        &path,
        &modes,
        "stream did not contain valid UTF-8; SKIM_PASSTHROUGH=1 for full output",
    );
    for args in modes {
        let raw = common::skim_sandboxed(home.path())
            .env("SKIM_PASSTHROUGH", "1")
            .arg(&path)
            .args(args)
            .output()
            .unwrap();
        assert!(raw.status.success());
        assert!(raw.stderr.is_empty());
        assert_eq!(raw.stdout, b"fn value() {\xff}\n");
    }

    fs::File::create(&path)
        .unwrap()
        .set_len(50 * 1024 * 1024 + 1)
        .unwrap();
    set_mtime(&path, modified);
    assert_read_errors(
        home.path(),
        &path,
        &modes,
        "File too large: 52428801 bytes exceeds maximum of 52428800 bytes (50MB); SKIM_PASSTHROUGH=1 for full output",
    );
    let output_path = home.path().join("raw.bin");
    let raw = common::skim_sandboxed_std(home.path(), &common::skim_bin())
        .env("SKIM_PASSTHROUGH", "1")
        .arg(&path)
        .stdout(fs::File::create(&output_path).unwrap())
        .output()
        .unwrap();
    assert!(raw.status.success());
    assert!(raw.stderr.is_empty());
    assert_eq!(
        fs::metadata(output_path).unwrap().len(),
        50 * 1024 * 1024 + 1
    );

    fs::remove_file(&path).unwrap();
    let missing = fs::File::open(&path).unwrap_err();
    assert_read_errors(home.path(), &path, &modes, &missing.to_string());
}

fn assert_read_errors(home: &Path, path: &Path, modes: &[&[&str]], message: &str) {
    for &args in modes {
        let uncached = read(home, path, &[args, &["--no-cache"]].concat());
        let cached = read(home, path, args);
        assert!(!uncached.status.success(), "{uncached:?}");
        assert!(String::from_utf8_lossy(&uncached.stderr).contains(message));
        assert_eq!(cached.status, uncached.status, "{cached:?}");
        assert_eq!(cached.stderr, uncached.stderr);
        assert!(cached.stdout.is_empty());
    }
}
