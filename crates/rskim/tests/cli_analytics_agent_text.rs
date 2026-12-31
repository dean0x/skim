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

/// The worker counts the tokens. With `--show-stats`, the main thread does it.
#[test]
fn a_wrapped_tool_row_counts_characters_with_and_without_show_stats() {
    let case = Case::new();
    let stubs = TempDir::new().unwrap();
    let body: String = (0..200)
        .map(|n| format!("src/é{n}.rs:{n}: a warning of the tool\n"))
        .collect();
    common::make_stub(stubs.path(), "make", &body, "", 0);

    for args in [&["make"][..], &["make", "--show-stats"]] {
        stdout_of(
            case.skim()
                .args(args)
                .env("PATH", common::stub_path(stubs.path())),
        );
        let rows = case.rows();
        let row = rows.last().unwrap();
        assert!(row.view_chars.is_some(), "{row:?}");
        assert_eq!(row.raw_chars, Some(body.chars().count()), "{row:?}");
    }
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
