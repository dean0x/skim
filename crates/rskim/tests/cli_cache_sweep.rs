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
