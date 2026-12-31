//! What each analytics row says about its run, its caller and the size of its texts.

mod common;

use std::path::Path;

use rusqlite::Connection;
use tempfile::TempDir;

const CALLER_VAR: &str = "CLAUDE_CODE_CHILD_SESSION";

#[derive(Debug)]
struct Row {
    cmd: String,
    run_id: Option<String>,
    caller: Option<String>,
    raw_chars: Option<usize>,
    view_chars: Option<usize>,
}

/// A folder with its own database and cache, apart from the files that skim reads.
struct Case {
    dir: TempDir,
}

impl Case {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        Self { dir }
    }

    fn src(&self) -> std::path::PathBuf {
        self.dir.path().join("src")
    }

    fn db(&self) -> std::path::PathBuf {
        self.dir.path().join("state/analytics.db")
    }

    fn write(&self, name: &str, text: &str) -> std::path::PathBuf {
        let path = self.src().join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    /// Skim with no caller, also when the test itself runs in Claude Code.
    fn skim(&self) -> assert_cmd::Command {
        let mut cmd = common::skim_with_analytics(&self.db());
        cmd.env("SKIM_CACHE_DIR", self.dir.path().join("state/cache"))
            .env_remove("SKIM_PASSTHROUGH")
            .env_remove(CALLER_VAR);
        cmd
    }

    fn rows(&self) -> Vec<Row> {
        Connection::open(self.db())
            .unwrap()
            .prepare(
                "SELECT original_cmd, run_id, caller, raw_chars, view_chars
                 FROM token_savings ORDER BY id",
            )
            .unwrap()
            .query_map([], |r| {
                Ok(Row {
                    cmd: r.get("original_cmd")?,
                    run_id: r.get("run_id")?,
                    caller: r.get("caller")?,
                    raw_chars: r.get("raw_chars")?,
                    view_chars: r.get("view_chars")?,
                })
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}

fn stdout_of(cmd: &mut assert_cmd::Command) -> String {
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn columns(db: &Path) -> Vec<String> {
    Connection::open(db)
        .unwrap()
        .prepare("PRAGMA table_info(token_savings)")
        .unwrap()
        .query_map([], |r| r.get(1))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// Text with more bytes than characters, so that a byte count is seen.
const SOURCE: &str = "// é ü 漢字
pub fn one(input: i32) -> i32 {
    let doubled = input * 2;
    let adjusted = doubled + 10;
    let shifted = adjusted - 7;
    let clamped = shifted.clamp(0, 1_000);
    let folded = (0..clamped).fold(0, |sum, value| sum + value * doubled);
    folded - 1
}
";

#[test]
fn the_rows_of_one_folder_read_have_one_run_id_and_the_next_run_has_another() {
    let case = Case::new();
    case.write("a.rs", SOURCE);
    case.write("b.rs", SOURCE);

    stdout_of(case.skim().arg(case.src()));
    stdout_of(case.skim().arg(case.src().join("a.rs")));

    let rows = case.rows();
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows[0].run_id.is_some(), "{rows:?}");
    assert_eq!(rows[0].run_id, rows[1].run_id);
    assert_ne!(rows[0].run_id, rows[2].run_id);
}

#[test]
fn only_a_run_that_claude_code_started_has_a_caller() {
    let case = Case::new();
    let file = case.write("a.rs", SOURCE);

    stdout_of(case.skim().arg(&file).env(CALLER_VAR, "1"));
    stdout_of(case.skim().arg(&file));
    stdout_of(case.skim().arg("log").write_stdin(LOG).env(CALLER_VAR, "1"));

    let callers: Vec<_> = case.rows().into_iter().map(|r| r.caller).collect();
    assert_eq!(
        callers,
        [
            Some("claude-code".to_string()),
            None,
            Some("claude-code".to_string())
        ]
    );
}

#[test]
fn a_file_row_counts_the_characters_of_the_file_and_of_the_view() {
    let case = Case::new();
    let file = case.write("a.rs", SOURCE);

    let cold = stdout_of(case.skim().arg(&file));
    let warm = stdout_of(case.skim().arg(&file).arg("--show-stats"));
    let counted = stdout_of(case.skim().arg(&file));

    assert_ne!(cold, SOURCE);
    let views = [&cold, &warm, &counted];
    let rows = case.rows();
    assert_eq!(rows.len(), views.len());
    for (row, view) in rows.iter().zip(views) {
        assert_eq!(row.raw_chars, Some(SOURCE.chars().count()), "{row:?}");
        assert_eq!(row.view_chars, Some(view.chars().count()), "{row:?}");
    }
}

#[test]
fn a_line_window_counts_the_characters_of_the_window() {
    let case = Case::new();
    let file = case.write("a.rs", SOURCE);

    let view = stdout_of(
        case.skim()
            .args(["--mode", "full", "--max-lines", "2"])
            .arg(&file),
    );

    let window: String = SOURCE.split_inclusive('\n').take(2).collect();
    let rows = case.rows();
    assert_eq!(rows[0].raw_chars, Some(window.chars().count()));
    assert_eq!(rows[0].view_chars, Some(view.chars().count()));
}

#[test]
fn a_row_without_its_text_has_no_character_counts() {
    let case = Case::new();

    stdout_of(
        case.skim()
            .args(["-", "--language", "rust", "--show-stats"])
            .write_stdin(SOURCE),
    );

    let rows = case.rows();
    assert_eq!(rows.len(), 1, "the row itself is kept");
    assert_eq!((rows[0].raw_chars, rows[0].view_chars), (None, None));
}

/// The default limit cuts files and leaves out the last ones. The rows hold only
/// what the run printed.
#[test]
fn a_bounded_folder_read_counts_only_the_printed_text() {
    let case = Case::new();
    const FILES: usize = 1_500;
    for file in 0..FILES {
        let source: String = (0..10)
            .map(|f| {
                format!("pub fn value_{file:04}_{f:02}(input: i32) -> i32 {{\n    input\n}}\n")
            })
            .collect();
        case.write(&format!("f{file:04}.rs"), &source);
    }

    let output = case
        .skim()
        .arg("--no-header")
        .arg(case.src())
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();

    let rows = case.rows();
    assert!(rows.len() < FILES, "files are left out: {stderr}");
    let printed = stdout.chars().count();
    let counted: usize = rows.iter().map(|r| r.view_chars.unwrap()).sum();
    // The end line of the run and the line ends between two files are in no row.
    let between = rows.len() + 200;
    assert!(
        counted <= printed && printed - counted <= between,
        "printed {printed}, counted {counted}, rows {}, stderr {stderr}",
        rows.len()
    );
    assert!(rows.iter().all(|r| !r.cmd.ends_with("f1499.rs")));
}

const LOG: &str = "2026-01-01 INFO é same line\n2026-01-01 INFO é same line\n2026-01-01 INFO é same line\n2026-01-01 ERROR other line\n";

#[test]
fn a_command_row_counts_the_characters_of_both_texts() {
    let case = Case::new();

    for args in [&["log"][..], &["log", "--show-stats"]] {
        let view = stdout_of(case.skim().args(args).write_stdin(LOG));
        let rows = case.rows();
        let row = rows.last().unwrap();
        assert_eq!(row.raw_chars, Some(LOG.chars().count()), "{row:?}");
        let seen = row.view_chars.unwrap();
        assert!(
            view.chars().count().abs_diff(seen) <= 1,
            "{seen} against {view:?}"
        );
    }
}

/// The worker counts the tokens. With `--show-stats`, the main thread does it for a
/// lint tool, but not for a build tool.
#[test]
fn a_wrapped_tool_row_counts_characters_with_and_without_show_stats() {
    let case = Case::new();
    let stubs = TempDir::new().unwrap();
    let make: String = (0..200)
        .map(|n| format!("gcc -c src/é{n}.c -o é{n}.o\n"))
        .collect();
    let mypy: String = (0..100)
        .map(|n| {
            format!(
                r#"{{"file": "src/é.py", "line": {n}, "column": 4, "message": "Name x is not defined", "hint": null, "code": "name-defined", "severity": "error"}}"#
            ) + "\n"
        })
        .collect();

    for (tool, body) in [("make", make), ("mypy", mypy)] {
        common::make_stub(stubs.path(), tool, &body, "", 0);
        for args in [&[tool][..], &[tool, "--show-stats"]] {
            let view = stdout_of(
                case.skim()
                    .args(args)
                    .env("PATH", common::stub_path(stubs.path())),
            );
            let rows = case.rows();
            let row = rows.last().unwrap();
            let raw = body.chars().count();
            let printed = view.chars().count();
            assert!(printed < raw, "{args:?}: the view is shorter: {view}");
            assert_eq!(row.raw_chars, Some(raw), "{args:?}: {row:?}");
            assert!(
                printed.abs_diff(row.view_chars.unwrap()) <= 1,
                "{args:?}: {printed} printed: {row:?}"
            );
        }
    }
}

/// Run `cmd` and stop it if it does not end.
#[cfg(unix)]
fn output_in_time(cmd: &mut std::process::Command) -> std::process::Output {
    use std::time::{Duration, Instant};

    let mut child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > end {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("skim did not end");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

/// A pipe gives its text one time. A second open waits for a writer that never comes.
#[cfg(unix)]
#[test]
fn a_named_pipe_is_read_only_once() {
    let case = Case::new();
    let file = case.write("a.rs", SOURCE);
    stdout_of(case.skim().arg(&file));

    for (args, rows_after) in [(&["--show-stats"][..], 2), (&[], 2)] {
        let pipe = case.src().join(format!("pipe{}.rs", args.len()));
        let name = std::ffi::CString::new(pipe.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: mkfifo takes a NUL-terminated path and a mode; both are valid.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        // Not joined: it waits for a reader, also when skim fails before the read.
        let writer = pipe.clone();
        std::thread::spawn(move || std::fs::write(writer, SOURCE));

        let mut cmd = std::process::Command::new(common::skim_bin());
        cmd.arg(&pipe)
            .args(args)
            .env("SKIM_ANALYTICS_DB", case.db())
            .env("SKIM_CACHE_DIR", case.dir.path().join("state/cache"))
            .env_remove("SKIM_DISABLE_ANALYTICS")
            .env_remove("SKIM_PASSTHROUGH")
            .env_remove(CALLER_VAR);
        let output = output_in_time(&mut cmd);

        assert!(output.status.success(), "{args:?}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("pub fn one"),
            "{args:?}: {output:?}"
        );
        let rows = case.rows();
        // With no count from the first read, there is nothing to store.
        assert_eq!(rows.len(), rows_after, "{args:?}: {rows:?}");
        assert_eq!((rows[1].raw_chars, rows[1].view_chars), (None, None));
    }
}

/// On macOS, a second read of a redirected stdin starts at the end of the file.
#[cfg(unix)]
#[test]
fn an_input_that_is_used_up_does_not_count_as_an_empty_text() {
    let case = Case::new();
    let file = case.write("a.rs", SOURCE);

    let mut cmd = std::process::Command::new(common::skim_bin());
    cmd.args(["/dev/stdin", "--language=rust", "--show-stats"])
        .stdin(std::fs::File::open(&file).unwrap())
        .env("SKIM_ANALYTICS_DB", case.db())
        .env("SKIM_CACHE_DIR", case.dir.path().join("state/cache"))
        .env_remove("SKIM_DISABLE_ANALYTICS")
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove(CALLER_VAR);
    let output = output_in_time(&mut cmd);

    assert!(output.status.success(), "{output:?}");
    let rows = case.rows();
    assert_eq!(rows.len(), 1, "{rows:?}");
    // Linux opens the file again from its start.
    assert!(
        matches!(rows[0].raw_chars, None | Some(1..)),
        "a text with tokens has characters: {rows:?}"
    );
}

/// The rows of one run share one limit, so a part of them gives a wrong number.
#[test]
fn a_failed_write_leaves_no_part_of_a_run() {
    let case = Case::new();
    for name in ["a.rs", "b.rs", "c.rs"] {
        case.write(name, SOURCE);
    }
    stdout_of(case.skim().arg(case.src().join("a.rs")));
    Connection::open(case.db())
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER stop BEFORE INSERT ON token_savings
             WHEN (SELECT COUNT(*) FROM token_savings) >= 2
             BEGIN SELECT RAISE(ABORT, 'no more rows'); END;",
        )
        .unwrap();

    let output = case
        .skim()
        .arg(case.src())
        .env("SKIM_DEBUG", "1")
        .output()
        .unwrap();

    assert!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(case.rows().len(), 1, "{:?}", case.rows());
    assert!(
        stderr.contains("[skim:debug] analytics: 3 file-op records discarded: "),
        "{stderr}"
    );
    assert!(
        stderr.contains("[skim] this run is not in skim stats: "),
        "{stderr}"
    );
}

#[test]
fn stats_reads_an_old_database_and_the_next_read_adds_the_columns() {
    const NEW: [&str; 4] = ["run_id", "caller", "raw_chars", "view_chars"];
    let case = Case::new();
    let file = case.write("a.rs", SOURCE);
    stdout_of(case.skim().arg(&file));
    {
        let conn = Connection::open(case.db()).unwrap();
        for name in NEW {
            conn.execute_batch(&format!("ALTER TABLE token_savings DROP COLUMN {name}"))
                .unwrap();
        }
        conn.execute_batch(
            "DELETE FROM analytics_meta WHERE key LIKE 'agent_text%'; PRAGMA user_version = 5;",
        )
        .unwrap();
    }

    let report = stdout_of(case.skim().args(["stats", "--format", "json"]));
    assert!(report.contains("\"invocations\":1"), "{report}");
    let after_report = columns(&case.db());
    assert!(NEW.iter().all(|n| !after_report.iter().any(|c| c == n)));

    stdout_of(case.skim().arg(&file));

    let rows = case.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (&rows[0].run_id, rows[0].raw_chars, rows[0].view_chars),
        (&None, None, None),
        "the old row does not change"
    );
    assert!(rows[1].run_id.is_some() && rows[1].raw_chars.is_some());
    let version: i64 = Connection::open(case.db())
        .unwrap()
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 5);
}
