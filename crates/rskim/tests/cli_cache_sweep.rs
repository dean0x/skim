//! The age and size limits of the parser cache, through the binary.
//!
//! Each test has its own cache folder and its own analytics database.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Point `command` at the cache folder of a test.
fn isolate<'a>(command: &'a mut assert_cmd::Command, cache: &Path) -> &'a mut assert_cmd::Command {
    command
        .env("SKIM_CACHE_DIR", cache)
        .env("SKIM_ANALYTICS_DB", cache.join("analytics.db"))
}

fn set_age(path: &Path, age: Duration) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - age)
        .unwrap();
}

/// A cache entry written `age` ago.
fn entry(cache: &Path, n: u32, age: Duration) -> PathBuf {
    let path = cache.join(format!("{n:064x}.json"));
    fs::write(&path, "{}").unwrap();
    set_age(&path, age);
    path
}

#[test]
fn sweep_flag_removes_old_entries_and_prints_nothing() {
    let cache = TempDir::new().unwrap();
    let old = entry(cache.path(), 1, 4 * DAY);
    let young = entry(cache.path(), 2, DAY);

    isolate(&mut common::skim(), cache.path())
        .arg("--sweep-cache")
        .assert()
        .success()
        .stdout("")
        .stderr("");

    assert!(!old.exists(), "the old entry goes");
    assert!(young.exists(), "the young entry stays");
}

/// A source file in its own folder.
fn source() -> (TempDir, PathBuf) {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("greet.ts");
    fs::write(
        &file,
        "export function greet(name: string): string {\n  return `Hello ${name}`;\n}\n",
    )
    .unwrap();
    (dir, file)
}

fn read(cache: &Path, args: &[&str], file: &Path) -> (String, String) {
    let output = isolate(&mut common::skim(), cache)
        .args(args)
        .arg(file)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

fn stamp(cache: &Path) -> PathBuf {
    cache.join("cache-sweep.stamp")
}

/// A stamp that makes a sweep due.
fn old_stamp(cache: &Path) {
    fs::write(stamp(cache), "").unwrap();
    set_age(&stamp(cache), 2 * DAY);
}

fn mtime(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

/// Wait at most 10 seconds for the sweep process to remove `path`.
fn gone(path: &Path) -> bool {
    for _ in 0..200 {
        if !path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn first_write_creates_the_stamp_and_sweeps_nothing() {
    let cache = TempDir::new().unwrap();
    let (_dir, file) = source();
    let old = entry(cache.path(), 1, 4 * DAY);

    read(cache.path(), &[], &file);

    assert!(stamp(cache.path()).is_file());
    assert!(old.exists());
}

#[test]
fn cold_read_with_an_old_stamp_sweeps_and_prints_the_same() {
    let (_dir, file) = source();
    let without = TempDir::new().unwrap();
    let expected = read(without.path(), &[], &file);
    let cache = TempDir::new().unwrap();
    old_stamp(cache.path());
    let old = entry(cache.path(), 1, 4 * DAY);
    let young = entry(cache.path(), 2, DAY);

    assert_eq!(read(cache.path(), &[], &file), expected);

    assert!(gone(&old), "the old entry goes");
    assert!(young.exists());
}

/// The claim runs before the read ends. So an old stamp that stays old shows
/// that nothing started.
#[test]
fn a_read_that_writes_no_entry_starts_nothing() {
    let cache = TempDir::new().unwrap();
    let (_dir, file) = source();
    let cold = read(cache.path(), &[], &file);
    old_stamp(cache.path());
    let before = mtime(&stamp(cache.path()));
    let old = entry(cache.path(), 1, 4 * DAY);

    assert_eq!(read(cache.path(), &[], &file), cold, "a warm read");
    read(cache.path(), &["--no-cache"], &file);

    assert_eq!(mtime(&stamp(cache.path())), before);
    assert!(old.exists());
}

/// The sweep process is skim also when the file of the binary has the name of a
/// tool that skim wraps. It must not run that tool with `--sweep-cache`.
#[test]
#[cfg(unix)]
fn a_binary_named_like_a_tool_sweeps_and_does_not_run_the_tool() {
    use std::os::unix::process::CommandExt as _;

    let bin = TempDir::new().unwrap();
    let named = bin.path().join("git");
    common::copy_skim_bin(&named);
    let stubs = TempDir::new().unwrap();
    let ran = stubs.path().join("ran");
    common::write_stub_script(
        stubs.path(),
        "git",
        &format!("#!/bin/sh\ntouch '{}'\n", ran.display()),
    );
    let (_dir, file) = source();
    let cache = TempDir::new().unwrap();
    old_stamp(cache.path());
    let old = entry(cache.path(), 1, 4 * DAY);

    let mut command = std::process::Command::new(&named);
    command
        .arg0("skim")
        .arg(&file)
        .env("PATH", common::stub_path(stubs.path()))
        .env("SKIM_CACHE_DIR", cache.path())
        .env("SKIM_ANALYTICS_DB", cache.path().join("analytics.db"))
        .env("SKIM_DISABLE_ANALYTICS", "1");
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");

    assert!(gone(&old), "the old entry goes");
    assert!(!ran.exists(), "the tool did not run");
}

/// The cache entries of `cache`.
fn entries(cache: &Path) -> Vec<PathBuf> {
    fs::read_dir(cache)
        .unwrap()
        .map(|item| item.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect()
}

/// The stderr of a read without the line about a `--tokens` step-down. A read
/// from the cache does not print that line.
fn without_step_line(stderr: &str) -> String {
    stderr
        .split_inclusive('\n')
        .filter(|line| !line.starts_with("[skim] token budget: escalated"))
        .collect()
}

/// A lost entry costs one new transform and changes no byte of a read. A
/// `--symbol` read and a `--tokens` read keep their notice in the entry.
#[test]
fn a_read_after_a_sweep_prints_what_it_printed_before() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("shapes.ts");
    let source: String = ["area", "volume", "weight"]
        .iter()
        .map(|name| {
            format!(
                "export function {name}(sides: number[]): number {{\n{}  return total;\n}}\n\n",
                "  const total = sides.reduce((sum, side) => sum * side, 1);\n".repeat(6)
            )
        })
        .collect();
    fs::write(&file, source).unwrap();

    for args in [&[][..], &["--symbol", "volume"], &["--tokens", "30"]] {
        let cache = TempDir::new().unwrap();
        let cold = read(cache.path(), args, &file);
        let written = entries(cache.path());
        assert_eq!(written.len(), 1, "{args:?}: the cold read writes an entry");
        let warm = read(cache.path(), args, &file);

        set_age(&written[0], 4 * DAY);
        isolate(&mut common::skim(), cache.path())
            .arg("--sweep-cache")
            .assert()
            .success();
        assert!(
            !written[0].exists(),
            "{args:?}: the sweep removes the entry"
        );
        let again = read(cache.path(), args, &file);

        assert!(cold.1.contains("[skim]"), "{args:?}: {cold:?}");
        assert_eq!(warm.0, cold.0, "{args:?}: a warm read");
        assert_eq!(warm.1, without_step_line(&cold.1), "{args:?}: a warm read");
        assert_eq!(again, cold, "{args:?}: a read after the sweep");
    }
}
