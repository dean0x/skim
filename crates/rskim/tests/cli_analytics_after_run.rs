//! The analytics row of a view that the after-run hook of Claude Code served.
//!
//! Surface: `skim rewrite --hook` with a `PostToolUse` input. The row is a side
//! effect: no state of the database may change the answer, stderr or the exit code.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use rusqlite::types::Value as Cell;
use serde_json::{Value, json};
use tempfile::TempDir;

mod common;

const FIXTURE: &str = include_str!("fixtures/hooks/post_tool_use_plain.json");
const SESSION: &str = "00000000-0000-4000-8000-000000000001";

/// A sandbox home with a `cargo` stub, so that the rewrite rule finds its tool.
struct Case {
    home: TempDir,
}

impl Case {
    /// No database.
    fn new() -> Self {
        let home = TempDir::new().unwrap();
        let bin = home.path().join("bin");
        fs::create_dir(&bin).unwrap();
        fs::create_dir_all(home.path().join(".cache/skim")).unwrap();
        common::write_stub_script(&bin, "cargo", "#!/bin/sh\nexit 1\n");
        Self { home }
    }

    /// A database that a normal run of skim made. It holds the row of that run.
    fn with_database() -> Self {
        let case = Self::new();
        let source = case.home.path().join("a.rs");
        fs::write(&source, "pub fn one() -> i32 {\n    1\n}\n").unwrap();
        let mut read = common::skim_sandboxed(case.home.path());
        read.env_remove("SKIM_DISABLE_ANALYTICS").arg(&source);
        read.assert().success();
        assert_eq!(case.total_rows(), 1);
        case
    }

    /// A closed WAL database from before the columns for the agent text.
    fn with_old_database() -> Self {
        let case = Self::new();
        Connection::open(case.db())
            .unwrap()
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 CREATE TABLE token_savings (
                    id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp INTEGER NOT NULL,
                    command_type TEXT NOT NULL, original_cmd TEXT NOT NULL,
                    raw_tokens INTEGER NOT NULL, compressed_tokens INTEGER NOT NULL,
                    savings_pct REAL NOT NULL, duration_ms INTEGER NOT NULL,
                    project_path TEXT NOT NULL, mode TEXT, language TEXT, parse_tier TEXT,
                    session_id TEXT);
                 PRAGMA user_version = 3;",
            )
            .unwrap();
        case
    }

    fn db(&self) -> PathBuf {
        self.home.path().join(".cache/skim/analytics.db")
    }

    fn sidecar(&self, suffix: &str) -> PathBuf {
        self.db().with_file_name(format!("analytics.db{suffix}"))
    }

    fn hook(&self) -> std::process::Command {
        let mut cmd = common::skim_sandboxed_std(self.home.path(), &common::skim_bin());
        cmd.env_remove("SKIM_DISABLE_ANALYTICS")
            .env("PATH", self.home.path().join("bin"))
            .args(["rewrite", "--hook", "--agent", "claude-code"]);
        cmd
    }

    fn run(&self, input: &Value) -> Output {
        run(self.hook(), input)
    }

    fn total_rows(&self) -> usize {
        Connection::open(self.db())
            .unwrap()
            .query_row("SELECT COUNT(*) FROM token_savings", [], |r| r.get(0))
            .unwrap()
    }

    /// Each after-run row as column name and value.
    fn rows(&self) -> Vec<BTreeMap<String, Cell>> {
        let conn = Connection::open(self.db()).unwrap();
        let mut statement = conn
            .prepare("SELECT * FROM token_savings WHERE command_type = 'after-run' ORDER BY id")
            .unwrap();
        let names: Vec<String> = statement
            .column_names()
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        statement
            .query_map([], |row| {
                names
                    .iter()
                    .map(|name| Ok((name.clone(), row.get(name.as_str())?)))
                    .collect()
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// Each path under the home, so that a new or a missing file is seen.
    fn listing(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut folders = vec![self.home.path().to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    folders.push(entry.path());
                }
                found.push(entry.path());
            }
        }
        found.sort();
        found
    }

    /// The hook gives `answer` and leaves the files as they are.
    fn assert_only_the_answer(&self, state: &str, answer: &[u8]) {
        let before = self.listing();
        let output = self.run(&input());
        assert_quiet(state, &output);
        assert!(output.stdout == answer, "{state}: another answer");
        assert_eq!(self.listing(), before, "{state}");
    }
}

fn run(mut cmd: std::process::Command, input: &Value) -> Output {
    use std::io::Write as _;
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let text = input.to_string();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn assert_quiet(state: &str, output: &Output) {
    assert_eq!(output.status.code(), Some(0), "{state}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.is_empty(), "{state}: {stderr}");
}

/// A passing `cargo test` run in auto mode, which gets a view.
fn input() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

/// The answer with analytics off: what each other run must also print.
fn answer() -> Vec<u8> {
    let case = Case::new();
    let mut cmd = case.hook();
    cmd.env("SKIM_DISABLE_ANALYTICS", "1");
    let output = run(cmd, &input());
    assert_quiet("analytics off", &output);
    assert!(!output.stdout.is_empty(), "the input gets a view");
    output.stdout
}

fn int(row: &BTreeMap<String, Cell>, name: &str) -> usize {
    match row[name] {
        Cell::Integer(n) => usize::try_from(n).unwrap(),
        ref other => panic!("{name}: {other:?}"),
    }
}

fn text(value: &str) -> Cell {
    Cell::Text(value.to_string())
}

#[test]
fn each_served_view_writes_one_row_with_the_sizes_of_both_texts() {
    let case = Case::with_database();

    let output = case.run(&input());
    assert_quiet("first", &output);
    assert_eq!(case.rows().len(), 1);
    case.run(&input());

    let rows = case.rows();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_ne!(rows[0]["run_id"], rows[1]["run_id"]);
    assert_eq!(case.total_rows(), 3);

    let input = input();
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    let after = &response["hookSpecificOutput"]["updatedToolOutput"];
    let raw = input["tool_response"]["stdout"].as_str().unwrap();
    let served = after["stdout"].as_str().unwrap();
    let marker = after["stderr"].as_str().unwrap().lines().last().unwrap();
    let counter = rskim_tokens::Counter::new(rskim_tokens::Encoding::Cl100k).unwrap();
    let row = &rows[0];
    assert_eq!(int(row, "raw_tokens"), counter.count(raw));
    assert_eq!(int(row, "raw_chars"), raw.chars().count());
    assert_eq!(
        int(row, "compressed_tokens"),
        counter.count(served) + counter.count(marker)
    );
    assert_eq!(
        int(row, "view_chars"),
        served.chars().count() + marker.chars().count()
    );
    assert!(marker.starts_with("[skim] "), "{marker}");
    // The sandbox removes the variable that names the caller.
    assert_eq!(row["caller"], text("claude-code"));
    assert_eq!(row["session_id"], text(SESSION));
}

#[test]
fn the_row_holds_no_word_of_the_command_or_the_output() {
    let case = Case::with_database();
    let mut input = input();
    input["tool_input"]["command"] = json!("cargo test hushfilter");
    // Not a safe id, so it must not reach the database either.
    input["session_id"] = json!("hushsession; ls");

    assert!(!case.run(&input).stdout.is_empty(), "the input gets a view");

    let rows = case.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["original_cmd"], text(""));
    assert_eq!(rows[0]["session_id"], Cell::Null);
    let stored = format!("{rows:?}").to_lowercase();
    for word in ["cargo", "hush", "parser", "case_", "passed", "[skim]"] {
        assert!(!stored.contains(word), "{word}: {stored}");
    }
}

#[test]
fn a_declined_view_writes_no_row() {
    let case = Case::with_database();
    for (pointer, value) in [
        ("/permission_mode", json!("default")),
        ("/tool_input/command", json!("cargo build")),
        ("/tool_response/interrupted", json!(true)),
        ("/tool_response/stdout", json!("short\n")),
    ] {
        let mut input = input();
        *input.pointer_mut(pointer).unwrap() = value;
        let output = case.run(&input);
        assert_quiet(pointer, &output);
        assert!(output.stdout.is_empty(), "{pointer}");
    }
    assert_eq!(case.total_rows(), 1);
}

#[test]
fn an_answer_that_nobody_read_writes_no_row() {
    let case = Case::with_database();
    let mut cmd = case.hook();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(writer)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    serde_json::to_writer(child.stdin.take().unwrap(), &input()).unwrap();
    assert_quiet("closed stdout", &child.wait_with_output().unwrap());
    assert_eq!(case.total_rows(), 1);
}

#[test]
fn a_discover_run_that_measures_a_view_writes_no_row() {
    let case = Case::with_database();
    let input = input();
    let session = case.home.path().join("projects/project/one.jsonl");
    fs::create_dir_all(session.parent().unwrap()).unwrap();
    let call = json!({"type":"assistant","message":{"content":[
        {"type":"tool_use","id":"a","name":"Bash","input":input["tool_input"]}]}});
    let result = json!({"type":"user","toolUseResult":input["tool_response"],"message":{"content":[
        {"type":"tool_result","tool_use_id":"a","content":input["tool_response"]["stdout"]}]}});
    fs::write(&session, format!("{call}\n{result}\n")).unwrap();

    let output = common::skim_sandboxed(case.home.path())
        .env_remove("SKIM_DISABLE_ANALYTICS")
        .env("SKIM_PROJECTS_DIR", case.home.path().join("projects"))
        .env("PATH", case.home.path().join("bin"))
        .args(["discover", "--json"])
        .output()
        .unwrap();

    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["bash"]["measured"], 1, "{report}");
    assert_eq!(case.total_rows(), 1);
}

#[test]
fn analytics_off_gives_the_same_answer_and_no_row() {
    let case = Case::with_database();
    for off in ["1", "true"] {
        let before = case.listing();
        let mut cmd = case.hook();
        cmd.env("SKIM_DISABLE_ANALYTICS", off);
        let output = run(cmd, &input());
        assert_quiet(off, &output);
        assert_eq!(output.stdout, answer());
        assert_eq!(case.listing(), before);
    }
    assert_eq!(case.total_rows(), 1);
}

#[test]
fn a_missing_database_is_not_created() {
    let answer = answer();

    Case::new().assert_only_the_answer("no file", &answer);

    let case = Case::new();
    fs::remove_dir_all(case.home.path().join(".cache")).unwrap();
    case.assert_only_the_answer("no cache folder", &answer);

    let case = Case::new();
    fs::create_dir(case.db()).unwrap();
    case.assert_only_the_answer("a folder", &answer);

    let case = Case::new();
    std::os::unix::fs::symlink(case.home.path().join("absent.db"), case.db()).unwrap();
    case.assert_only_the_answer("a link with no target", &answer);

    let case = Case::new();
    fs::write(case.db(), "").unwrap();
    case.assert_only_the_answer("an empty file", &answer);
}

#[test]
fn an_old_database_stays_as_it_is() {
    let answer = answer();
    let case = Case::with_old_database();
    let before = fs::read(case.db()).unwrap();
    case.assert_only_the_answer("closed", &answer);
    assert!(fs::read(case.db()).unwrap() == before, "the file changed");

    // Another program has the database open, so its WAL files are there.
    let other = Connection::open(case.db()).unwrap();
    other
        .execute_batch("PRAGMA user_version; SELECT * FROM token_savings;")
        .unwrap();
    assert!(case.sidecar("-wal").exists() && case.sidecar("-shm").exists());
    case.assert_only_the_answer("open", &answer);
    drop(other);
    assert_eq!(case.total_rows(), 0);
}

/// The normal write refuses such a column, so the hook must not fill it.
#[test]
fn a_column_of_another_type_gets_no_row() {
    let answer = answer();
    let case = Case::with_database();
    let other = Connection::open(case.db()).unwrap();
    other
        .execute_batch(
            "ALTER TABLE token_savings DROP COLUMN raw_chars;
             ALTER TABLE token_savings ADD COLUMN raw_chars TEXT;",
        )
        .unwrap();
    assert!(case.sidecar("-wal").exists() && case.sidecar("-shm").exists());
    case.assert_only_the_answer("open", &answer);
    drop(other);
    assert!(!case.sidecar("-wal").exists());
    case.assert_only_the_answer("closed", &answer);
    assert_eq!(case.total_rows(), 1);
}

#[test]
fn a_read_only_database_gives_the_same_answer_and_no_file() {
    let answer = answer();
    let case = Case::with_database();
    let mode = |path: &Path, mode| {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };

    mode(&case.db(), 0o444);
    case.assert_only_the_answer("read-only file", &answer);
    mode(&case.db(), 0o600);

    let folder = case.db().parent().unwrap().to_path_buf();
    mode(&folder, 0o555);
    let before = case.listing();
    let output = case.run(&input());
    let after = case.listing();
    mode(&folder, 0o755);
    assert_quiet("read-only folder", &output);
    assert!(output.stdout == answer);
    assert_eq!(after, before);
    assert_eq!(case.total_rows(), 1);
}

/// SQLite would make the other file when it opens the database.
#[test]
fn a_wal_file_without_its_index_stays_alone() {
    let answer = answer();
    let source = Case::with_database();
    let other = Connection::open(source.db()).unwrap();
    other
        .execute_batch(
            "DELETE FROM token_savings WHERE id = -1; UPDATE analytics_meta SET value = value;",
        )
        .unwrap();
    let case = Case::new();
    fs::copy(source.db(), case.db()).unwrap();
    fs::copy(source.sidecar("-wal"), case.sidecar("-wal")).unwrap();

    case.assert_only_the_answer("only -wal", &answer);
}

/// Hold a write lock on the database while the hook runs. The answer is the same,
/// and the hook gives up long before the 5000 ms of a normal write.
fn assert_quick_with_a_lock(journal_mode: &str, lock: &str) {
    let answer = answer();
    let case = Case::with_database();
    Connection::open(case.db())
        .unwrap()
        .execute_batch(&format!("PRAGMA journal_mode = {journal_mode}"))
        .unwrap();
    let holder = Connection::open(case.db()).unwrap();
    holder.execute_batch(lock).unwrap();

    let start = Instant::now();
    case.assert_only_the_answer(journal_mode, &answer);
    let elapsed = start.elapsed();

    holder.execute_batch("ROLLBACK").unwrap();
    drop(holder);
    // The wait is 50 ms. The rest is room for a slow machine.
    assert!(
        elapsed < Duration::from_millis(2500),
        "{journal_mode}: {elapsed:?}"
    );
    assert_eq!(case.total_rows(), 1, "{journal_mode}");
    // Only the lock was in the way.
    case.run(&input());
    assert_eq!(case.total_rows(), 2, "{journal_mode}");
}

#[test]
fn a_locked_database_does_not_hold_the_hook() {
    assert_quick_with_a_lock("WAL", "BEGIN IMMEDIATE");
    assert_quick_with_a_lock("DELETE", "BEGIN EXCLUSIVE");
}

/// The shortest of some runs, so that a busy machine does not decide the result.
#[test]
fn a_lock_adds_less_than_100_ms_to_the_hook() {
    let case = Case::with_database();
    let shortest = || {
        (0..7)
            .map(|_| {
                let start = Instant::now();
                assert_quiet("timed", &case.run(&input()));
                start.elapsed()
            })
            .min()
            .unwrap()
    };
    // An open reader keeps the WAL files, so both cases take the same path.
    let holder = Connection::open(case.db()).unwrap();
    holder
        .execute_batch("PRAGMA user_version; SELECT * FROM token_savings;")
        .unwrap();
    let free = shortest();
    assert_eq!(case.total_rows(), 8);

    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let locked = shortest();
    holder.execute_batch("ROLLBACK").unwrap();

    assert_eq!(case.total_rows(), 8);
    assert!(
        locked < free + Duration::from_millis(100),
        "locked {locked:?}, free {free:?}"
    );
}

#[test]
fn a_failed_write_prints_nothing_with_debug_on() {
    let case = Case::with_old_database();
    let mut cmd = case.hook();
    cmd.env("SKIM_DEBUG", "1");
    let output = run(cmd, &input());
    assert_quiet("debug", &output);
    assert_eq!(output.stdout, answer());
}

/// The write leaves the WAL files, because it runs no checkpoint when it closes.
#[test]
fn the_next_skim_run_sees_the_row_and_can_write() {
    let case = Case::with_database();
    case.run(&input());
    for suffix in ["-wal", "-shm"] {
        assert!(case.sidecar(suffix).exists(), "{suffix}: no checkpoint");
    }

    let stats = common::skim_sandboxed(case.home.path())
        .args(["stats", "--format", "json"])
        .output()
        .unwrap();
    assert!(stats.status.success(), "{stats:?}");
    let stats: Value = serde_json::from_slice(&stats.stdout).unwrap();
    let kinds: Vec<_> = stats["by_command"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["type"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"after-run"), "{stats}");

    common::skim_sandboxed(case.home.path())
        .env_remove("SKIM_DISABLE_ANALYTICS")
        .arg(case.home.path().join("a.rs"))
        .assert()
        .success();
    assert_eq!(case.total_rows(), 3);
}
