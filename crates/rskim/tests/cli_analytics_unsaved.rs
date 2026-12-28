//! The message for a run that `skim stats` can not count, because the analytics
//! database can not be opened or written.
//!
//! Each test sets the database path and `TMPDIR`, so no test opens the database
//! of the user or leaves a stamp in the real temp folder.

use std::path::{Path, PathBuf};
use std::process::Output;

use tempfile::TempDir;
mod common;

const NOTICE: &str = "[skim] this run is not in skim stats: ";

/// A folder with a source file, an empty temp folder, and a folder where the
/// database file should be.
struct Broken {
    dir: TempDir,
}

impl Broken {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir(dir.path().join("tmp")).unwrap();
        std::fs::create_dir(dir.path().join("folder.db")).unwrap();
        std::fs::write(dir.path().join("a.rs"), "fn a() -> u8 {\n    1\n}\n").unwrap();
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn command(&self, db: &Path, args: &[&str]) -> assert_cmd::Command {
        let mut cmd = common::skim_with_analytics(db);
        cmd.env("SKIM_CACHE_DIR", self.path("cache"))
            .env("TMPDIR", self.path("tmp"))
            .env_remove("SKIM_PASSTHROUGH")
            .env_remove("SKIM_DEBUG")
            .current_dir(self.dir.path())
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(&self.path("folder.db"), args)
            .output()
            .unwrap()
    }

    fn stamps(&self) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(self.path("tmp")).unwrap();
        entries.map(|entry| entry.unwrap().path()).collect()
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

/// The two ways to record: a file read and a wrapped tool.
const RECORDED: [&[&str]; 2] = [&["a.rs"], &["wc", "a.rs"]];

#[test]
fn a_run_that_is_not_saved_says_so_once_a_day_for_each_database() {
    for args in RECORDED {
        let broken = Broken::new();
        let control = broken
            .command(&broken.path("folder.db"), args)
            .env("SKIM_DISABLE_ANALYTICS", "1")
            .output()
            .unwrap();
        assert!(!stderr(&control).contains(NOTICE), "{args:?}");

        let first = broken.run(args);
        let text = stderr(&first);
        let line = text
            .strip_prefix(&stderr(&control))
            .unwrap_or_else(|| panic!("{args:?}: the other notices must stay: {text}"));
        assert!(line.starts_with(NOTICE), "{args:?}: {text}");
        let db = broken.path("folder.db").display().to_string();
        assert!(
            line.ends_with(&format!(
                " ({db}). To stop this message, set SKIM_DISABLE_ANALYTICS=1\n"
            )),
            "{args:?}: {text}"
        );
        assert_eq!(line.lines().count(), 1, "{args:?}: {text}");
        assert_eq!(first.stdout, control.stdout, "{args:?}");
        assert_eq!(first.status.code(), control.status.code(), "{args:?}");

        let second = broken.run(args);
        assert_eq!(stderr(&second), stderr(&control), "{args:?}: second run");

        std::fs::create_dir(broken.path("other.db")).unwrap();
        let other = broken
            .command(&broken.path("other.db"), args)
            .output()
            .unwrap();
        assert!(stderr(&other).contains("other.db"), "{args:?}: other path");
    }
}

#[test]
fn a_saved_run_says_nothing_and_leaves_no_stamp() {
    for args in RECORDED {
        let broken = Broken::new();
        let output = broken
            .command(&broken.path("good.db"), args)
            .output()
            .unwrap();
        assert!(!stderr(&output).contains(NOTICE), "{args:?}");
        assert_eq!(broken.stamps(), Vec::<PathBuf>::new(), "{args:?}");
    }
}

/// Without a stamp, skim can not know that it already printed the line.
#[test]
fn a_temp_folder_that_can_not_hold_the_stamp_does_not_hide_the_message() {
    let broken = Broken::new();
    for _ in 0..2 {
        let output = broken
            .command(&broken.path("folder.db"), &["a.rs"])
            .env("TMPDIR", broken.path("missing"))
            .output()
            .unwrap();
        assert!(stderr(&output).contains(NOTICE), "{}", stderr(&output));
    }
}

/// The temp folder can be open to other users, so a link with the name of the
/// stamp must not make skim create or change the file that it points to.
#[cfg(unix)]
#[test]
fn the_stamp_never_follows_a_planted_link() {
    let broken = Broken::new();
    broken.run(&["a.rs"]);
    let stamps = broken.stamps();
    let [stamp] = stamps.as_slice() else {
        panic!("one stamp expected: {stamps:?}");
    };
    std::fs::remove_file(stamp).unwrap();
    let target = broken.path("target");
    std::os::unix::fs::symlink(&target, stamp).unwrap();

    broken.run(&["a.rs"]);
    assert!(!target.exists(), "skim followed the link");
}

/// Claude Code reads each byte on the stderr of a hook as an error.
#[test]
fn the_rewrite_hook_never_prints_the_message() {
    let home = TempDir::new().unwrap();
    let db = home.path().join("folder.db");
    std::fs::create_dir(&db).unwrap();
    let output = common::skim_sandboxed(home.path())
        .env_remove("SKIM_DISABLE_ANALYTICS")
        .env("SKIM_ANALYTICS_DB", &db)
        .env("TMPDIR", home.path())
        .args(["rewrite", "--hook"])
        .write_stdin(common::claude_hook_input("git log -n 3").to_string())
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        !output.stdout.is_empty(),
        "the hook must have done its work"
    );
    assert_eq!(stderr(&output), "");
}
