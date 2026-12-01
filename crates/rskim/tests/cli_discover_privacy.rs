//! Discover reports counts without exposing session contents or changing its inputs.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::SystemTime;

use assert_cmd::Command;
use rusqlite::{Connection, ErrorCode, OpenFlags, params};
use serde_json::{Value, json};
use tempfile::{Builder, TempDir};

mod common;

const ANALYTICS_DB: &str = "ledger/analytics.db";
const CURSOR_DB: &str = "cursor/session.vscdb";
const SESSION_ID: &str = "fixture-session";
const MIB: u64 = 1024 * 1024;
const SERVED_FILE_MARKER: &str = "fixture-served-file.md";
const SERVED_ORIGIN_MARKER: &str = "fixture-served-origin";

fn sandbox(home: &Path, sessions: &Path) -> Command {
    let mut cmd = common::skim_sandboxed(home);
    cmd.env("SKIM_PROJECTS_DIR", sessions.join("projects"))
        .env("SKIM_CODEX_SESSIONS_DIR", sessions.join("codex"))
        .env("SKIM_COPILOT_DIR", sessions.join("copilot"))
        .env("SKIM_CURSOR_DB_PATH", sessions.join(CURSOR_DB))
        .env("SKIM_GEMINI_DIR", sessions.join("gemini"))
        .env("SKIM_CRUSH_DIR", sessions.join("crush"))
        .env("SKIM_ANALYTICS_DB", home.join(ANALYTICS_DB));
    cmd
}

fn discover(home: &Path) -> Command {
    let mut cmd = sandbox(home, home);
    cmd.arg("discover");
    cmd
}

fn text(output: &Output) -> (&str, &str) {
    assert!(output.status.success(), "exit: {}", output.status);
    (
        std::str::from_utf8(&output.stdout).unwrap(),
        std::str::from_utf8(&output.stderr).unwrap(),
    )
}

fn report(output: &Output) -> Value {
    let (stdout, _) = text(output);
    assert_eq!(stdout.lines().count(), 1);
    let value: Value = serde_json::from_str(stdout).unwrap();
    assert_eq!(value["version"], 2);
    value
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Provider {
    Claude,
    Codex,
    Copilot,
    Cursor,
    Gemini,
    Crush,
}

impl Provider {
    const ALL: [Self; 6] = [
        Self::Claude,
        Self::Codex,
        Self::Copilot,
        Self::Cursor,
        Self::Gemini,
        Self::Crush,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude-code",
            Self::Codex => "codex",
            Self::Copilot => "copilot",
            Self::Cursor => "cursor",
            Self::Gemini => "gemini",
            Self::Crush => "crush",
        }
    }

    fn path(self, root: &Path, stem: &str) -> PathBuf {
        let base = match self {
            Self::Claude => "projects/fixture",
            Self::Codex => "codex/2026/03/25",
            Self::Copilot => "copilot",
            Self::Cursor => return root.join(CURSOR_DB).with_file_name(format!("{stem}.vscdb")),
            Self::Gemini => "gemini",
            Self::Crush => "crush",
        };
        let prefix = if self == Self::Codex { "rollout-" } else { "" };
        root.join(base).join(format!("{prefix}{stem}.jsonl"))
    }

    fn tool(self, tool: &str) -> &str {
        match (self, tool) {
            (Self::Claude | Self::Crush, _) => tool,
            (Self::Cursor, "Bash") => "run_terminal_command",
            (Self::Copilot, "Read") => "readFile",
            (Self::Cursor | Self::Gemini, "Read") => "read_file",
            (_, "Bash") => "bash",
            (Self::Codex, "Read") => "read",
            (Self::Codex, "Grep") => "grep",
            (Self::Codex, "Glob") => "glob",
            _ => tool,
        }
    }

    fn events(self, id: &str, tool: &str, input: &Value, result: &str) -> [Value; 2] {
        let tool = self.tool(tool);
        match self {
            Self::Claude | Self::Crush => [
                json!({"type":"assistant","message":{"content":[
                    {"type":"tool_use","id":id,"name":tool,"input":input}
                ]}}),
                json!({"type":"user","message":{"content":[
                    {"type":"tool_result","tool_use_id":id,"content":result}
                ]}}),
            ],
            Self::Codex => [
                json!({"type":"codex.tool_decision","tool_decision_id":id,"tool":tool,"args":input}),
                json!({"type":"codex.tool_result","tool_decision_id":id,"result":{"content":result}}),
            ],
            Self::Copilot => [
                json!({"type":"tool_use","id":id,"toolName":tool,"toolArgs":input}),
                json!({"type":"tool_result","toolUseId":id,"content":result}),
            ],
            Self::Cursor => [
                json!({"role":"assistant","tool_calls":[
                    {"id":id,"type":"function","function":{"name":tool,"arguments":input.to_string()}}
                ]}),
                json!({"role":"tool","tool_call_id":id,"content":result}),
            ],
            Self::Gemini => [
                json!({"type":"tool_use","id":id,"tool":tool,"args":input}),
                json!({"type":"tool_result","tool_use_id":id,"content":result}),
            ],
        }
    }
}

fn jsonl(path: &Path, events: impl IntoIterator<Item = Value>) -> File {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = File::create(path).unwrap();
    for event in events {
        writeln!(file, "{event}").unwrap();
    }
    file
}

fn assert_read_report(provider: Provider) {
    let home = TempDir::new().unwrap();
    let input = json!({"file_path":"sample.rs"});
    jsonl(
        &provider.path(home.path(), SESSION_ID),
        provider.events("read", "Read", &input, "1\tfn sample() {}"),
    );

    let output = discover(home.path()).output().unwrap();
    assert!(
        text(&output)
            .0
            .lines()
            .any(|line| line == "Other families: none")
    );

    let output = discover(home.path())
        .args(["--detail", "families"])
        .output()
        .unwrap();
    let (stdout, _) = text(&output);
    assert!(!stdout.contains(&format!("  {}:", provider.tool("Read"))));
    assert!(stdout.contains("  Read (code): 1 calls; 1 results;"));

    let json = report(&discover(home.path()).arg("--json").output().unwrap());
    assert_eq!(json["read"]["calls"], 1);
    assert_eq!(json["families"], json!([]));
}

#[test]
fn codex_read_only_appears_in_the_read_family() {
    assert_read_report(Provider::Codex);
}

#[test]
fn gemini_read_only_appears_in_the_read_family() {
    assert_read_report(Provider::Gemini);
}

#[test]
fn codex_grep_family_shows_stored_tokens() {
    let home = TempDir::new().unwrap();
    jsonl(
        &Provider::Codex.path(home.path(), SESSION_ID),
        Provider::Codex.events("grep", "Grep", &json!({"pattern":"match"}), "match"),
    );

    let output = discover(home.path()).output().unwrap();
    assert!(
        text(&output)
            .0
            .lines()
            .any(|line| line == "Other families: Grep (5 bytes, 1 tokens)")
    );
}

fn bash_fixture(home: &Path, command: &str) -> PathBuf {
    let path = Provider::Claude.path(home, SESSION_ID);
    jsonl(
        &path,
        Provider::Claude.events("bash", "Bash", &json!({"command":command}), "result"),
    );
    path
}

fn cursor_fixture(path: &Path, messages: Vec<Value>) -> Connection {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch("CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value TEXT);")
        .unwrap();
    let value = json!({"composerData":{"conversations":[{"messages":messages}]}});
    db.execute(
        "INSERT INTO cursorDiskKV (key, value) VALUES (?1, ?2)",
        params!["composer.private-key-fixture", value.to_string()],
    )
    .unwrap();
    db
}

struct Markers {
    home: TempDir,
    sessions: TempDir,
    content: String,
    path: String,
}

impl Markers {
    fn new() -> Self {
        let home = TempDir::new().unwrap();
        let sessions = random_folder(home.path(), "path-");
        let content = basename(random_folder(home.path(), "content-").path());
        let path = basename(sessions.path());
        Self {
            home,
            sessions,
            content,
            path,
        }
    }

    fn read_path(&self) -> String {
        format!("read/{}.rs", self.path)
    }

    fn session_path(&self, provider: Provider) -> PathBuf {
        provider.path(self.sessions.path(), &format!("{}-session", self.path))
    }

    fn fixture(&self, provider: Provider) -> PathBuf {
        let path = self.session_path(provider);
        let marker = &self.content;
        let read = self.read_path();
        let read_result = format!("1\tfn sample() {{ /* {marker} */ }}");
        let read_input = if provider == Provider::Copilot {
            json!({"path":read})
        } else {
            json!({"file_path":read})
        };
        let calls = [
            (
                "arg",
                "Bash",
                json!({"command":format!("cargo test {marker}")}),
                marker.as_str(),
            ),
            (
                "env",
                "Bash",
                json!({"command":format!("VAR={marker} git diff")}),
                marker.as_str(),
            ),
            (
                "served-file",
                "Bash",
                json!({"command":format!("skim {SERVED_FILE_MARKER}")}),
                marker.as_str(),
            ),
            (
                "served-origin",
                "Bash",
                json!({"command":format!("SKIM_REWRITTEN_FROM={SERVED_ORIGIN_MARKER} skim git diff")}),
                marker.as_str(),
            ),
            ("read", "Read", read_input, &read_result),
            ("grep", "Grep", json!({"pattern":marker}), marker.as_str()),
            ("glob", "Glob", json!({"pattern":marker}), marker.as_str()),
            ("task", "Task", json!({"prompt":marker}), marker.as_str()),
            (
                "mcp",
                "mcp__sample__query",
                json!({"input":marker}),
                marker.as_str(),
            ),
        ];
        let events = calls
            .into_iter()
            .flat_map(|(id, tool, input, result)| provider.events(id, tool, &input, result));
        if provider == Provider::Cursor {
            drop(cursor_fixture(&path, events.collect()));
        } else {
            let mut file = jsonl(&path, events);
            if provider == Provider::Claude {
                writeln!(file, "{{malformed:{marker}").unwrap();
                // A valid event above the line cap. Only the cap rejects it.
                write!(file, "{{\"type\":\"metadata\",\"padding\":\"{marker}").unwrap();
                let block = [b'x'; 8192];
                for _ in 0..(16 * MIB / block.len() as u64) {
                    file.write_all(&block).unwrap();
                }
                writeln!(file, "\"}}").unwrap();
            }
        }
        path
    }

    fn command(&self, provider: Provider) -> Command {
        let mut cmd = sandbox(self.home.path(), self.sessions.path());
        let db = self.session_path(provider);
        if provider == Provider::Cursor {
            cmd.env("SKIM_CURSOR_DB_PATH", db);
        }
        cmd.args(["discover", "--agent", provider.name()]);
        cmd
    }
}

fn random_folder(parent: &Path, prefix: &str) -> TempDir {
    Builder::new()
        .prefix(prefix)
        .rand_bytes(16)
        .tempdir_in(parent)
        .unwrap()
}

fn basename(path: &Path) -> String {
    path.file_name().unwrap().to_str().unwrap().to_owned()
}

const MODES: &[&[&str]] = &[
    &[],
    &["--json"],
    &["--detail", "commands"],
    &["--detail", "families"],
    &["--detail", "files"],
    &["--json", "--detail", "files"],
    &["--debug"],
];

fn assert_absent(stdout: &str, stderr: &str, marker: &str, case: &str) {
    assert!(!stdout.contains(marker), "{case}: marker on stdout");
    assert!(!stderr.contains(marker), "{case}: marker on stderr");
}

#[test]
fn markers_are_absent_for_six_providers_in_every_mode() {
    let markers = Markers::new();
    let mut served_marker_hits = Vec::new();
    for provider in Provider::ALL {
        markers.fixture(provider);
        for args in MODES {
            let output = markers.command(provider).args(*args).output().unwrap();
            let (stdout, stderr) = text(&output);
            let case = format!("{} {args:?}", provider.name());
            assert_absent(stdout, stderr, &markers.content, &case);
            for marker in [SERVED_FILE_MARKER, SERVED_ORIGIN_MARKER] {
                if stdout.contains(marker) || stderr.contains(marker) {
                    served_marker_hits.push(format!("{case}: {marker}"));
                }
            }
            if *args == ["--json"] {
                let data = report(&output);
                let totals = &data["agents"][provider.name()];
                assert_eq!(totals["files_read"], 1, "{case}");
                assert_eq!(totals["calls"], 9, "{case}");
                let expected = if provider == Provider::Crush { 0 } else { 9 };
                assert_eq!(totals["results"], expected, "{case}");
                let served_calls: u64 = data["non_rewritable_commands"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|row| row["status"] == "served by skim")
                    .map(|row| row["calls"].as_u64().unwrap())
                    .sum();
                assert_eq!(served_calls, 2, "{case}");
                if provider == Provider::Claude {
                    assert_eq!(data["footer"]["bad_lines"], 2);
                }
            }
        }
        let output = markers
            .command(provider)
            .env("SKIM_DEBUG", "1")
            .output()
            .unwrap();
        let (stdout, stderr) = text(&output);
        assert_absent(stdout, stderr, &markers.content, provider.name());
    }
    assert!(
        served_marker_hits.is_empty(),
        "served markers in report output: {served_marker_hits:#?}"
    );
    assert!(!markers.home.path().join(".cache/skim/hook.log").exists());
}

#[test]
fn path_marker_shows_only_with_detail_files_or_debug() {
    let markers = Markers::new();
    for provider in Provider::ALL {
        let session = markers.fixture(provider);
        for args in MODES {
            let output = markers.command(provider).args(*args).output().unwrap();
            let (stdout, stderr) = text(&output);
            let case = format!("{} {args:?}", provider.name());
            let read_path_visible = args.contains(&"files") && provider != Provider::Crush;
            assert_eq!(stdout.contains(&markers.path), read_path_visible, "{case}");
            assert_eq!(
                stderr.contains(&markers.path),
                args.contains(&"--debug"),
                "{case}"
            );
            let stem = session.file_stem().unwrap().to_str().unwrap();
            assert!(!stdout.contains(stem), "{case}: session stem on stdout");
            let stem_lines = stderr.lines().filter(|line| line.contains(stem)).count();
            assert_eq!(stem_lines, usize::from(args.contains(&"--debug")), "{case}");
            assert_absent(stdout, stderr, "composer.private-key-fixture", &case);
            if read_path_visible {
                if args.contains(&"--json") {
                    assert_eq!(
                        report(&output)["files"][0]["path"],
                        markers.read_path(),
                        "{case}"
                    );
                } else {
                    assert!(stdout.contains(&markers.read_path()), "{case}");
                }
            }
            if args.contains(&"--debug") {
                assert!(
                    stderr.lines().any(|line| {
                        line.starts_with(&format!("{} session: ~/", provider.name()))
                            && line.ends_with(&basename(&session))
                    }),
                    "{case}"
                );
                assert!(!stderr.contains(&markers.read_path()), "{case}");
            }
        }
        let output = markers
            .command(provider)
            .env("SKIM_DEBUG", "1")
            .output()
            .unwrap();
        let (stdout, stderr) = text(&output);
        assert_absent(stdout, stderr, &markers.path, provider.name());
    }
}

fn assert_script_label(suffix: &str, label: &str) {
    let home = TempDir::new().unwrap();
    let marker = basename(random_folder(home.path(), "script-").path());
    bash_fixture(home.path(), &format!("./{marker}{suffix}"));
    let output = discover(home.path())
        .args(["--json", "--debug"])
        .output()
        .unwrap();
    let (stdout, stderr) = text(&output);
    assert_absent(stdout, stderr, &marker, label);
    let data = report(&output);
    assert_eq!(data["bash"]["results"], 1);
    assert_eq!(data["commands"][0]["label"], label);
}

#[test]
fn path_invoked_script_name_is_hidden() {
    assert_script_label(" arg", "(script)");
}

#[test]
fn path_invoked_script_in_two_segments_is_hidden() {
    assert_script_label(" arg && git diff", "(compound)");
}

#[test]
fn measure_error_marker_is_absent() {
    let home = TempDir::new().unwrap();
    let marker = basename(random_folder(home.path(), "unknown-").path());
    jsonl(
        &Provider::Claude.path(home.path(), SESSION_ID),
        Provider::Claude.events(
            "read",
            "Read",
            &json!({"file_path":format!("{marker}.unmapped")}),
            "1\tfixture",
        ),
    );
    let output = discover(home.path())
        .args(["--json", "--debug"])
        .output()
        .unwrap();
    let (stdout, stderr) = text(&output);
    assert_absent(stdout, stderr, &marker, "Read measurement error");
    assert_eq!(report(&output)["footer"]["read_declines"]["no_language"], 1);
}

#[test]
#[cfg(unix)]
fn skipped_files_of_each_provider_print_counts_only() {
    use std::io::ErrorKind;
    use std::os::unix::fs::{PermissionsExt, symlink};

    let markers = Markers::new();
    let outside = markers.home.path().join("outside.jsonl");
    for provider in Provider::ALL.into_iter().filter(|&p| p != Provider::Cursor) {
        markers.fixture(provider);
        let root = markers.sessions.path();
        let key = |kind| provider.path(root, &format!("{kind}-{}", markers.path));
        let cap = if provider == Provider::Claude {
            1024 * MIB
        } else {
            100 * MIB
        };
        File::create(key("large"))
            .unwrap()
            .set_len(cap + 1)
            .unwrap();
        let events = provider.events("extra", "Bash", &json!({"command":"rg"}), "fixture");
        jsonl(&outside, events.clone());
        symlink(&outside, key("link")).unwrap();
        let unreadable = key("unreadable");
        jsonl(&unreadable, events);
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
        let denied = match File::open(&unreadable) {
            Ok(_) => false, // A privileged test user can read mode-000 files.
            Err(err) => {
                assert_eq!(err.kind(), ErrorKind::PermissionDenied);
                true
            }
        };

        let output = markers
            .command(provider)
            .arg("--json")
            .env("SKIM_DEBUG", "1")
            .output()
            .unwrap();
        let (stdout, stderr) = text(&output);
        assert_absent(stdout, stderr, &markers.path, provider.name());
        let data = report(&output);
        assert_eq!(
            data["footer"]["files_skipped"],
            2 + usize::from(denied),
            "{}",
            provider.name()
        );
        assert_eq!(
            data["footer"]["files_read"],
            2 - usize::from(denied),
            "{}",
            provider.name()
        );
        assert_eq!(data["footer"]["files_left_out"], 0);
    }
}

#[test]
fn over_cap_cursor_database_is_skipped_without_printing_its_path() {
    let markers = Markers::new();
    let path = markers.session_path(Provider::Cursor);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    File::create(path).unwrap().set_len(100 * MIB + 1).unwrap();
    for args in [&[][..], &["--debug"], &["--json"]] {
        let output = markers
            .command(Provider::Cursor)
            .args(args)
            .env("SKIM_DEBUG", "1")
            .output()
            .unwrap();
        let (stdout, stderr) = text(&output);
        assert_absent(stdout, stderr, &markers.path, "cursor");
        if args == ["--json"] {
            let data = report(&output);
            assert_eq!(data["footer"]["files_read"], 0);
            assert_eq!(data["footer"]["files_skipped"], 1);
            assert_eq!(data["footer"]["files_left_out"], 0);
        }
    }
}

#[test]
#[cfg(unix)]
fn named_pipe_session_file_is_skipped_without_waiting() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let home = TempDir::new().unwrap();
    bash_fixture(home.path(), "rg");
    for provider in [Provider::Claude, Provider::Gemini] {
        let path = provider.path(home.path(), "x");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let path = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: The path is NUL-terminated and lives through the call.
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        discover(home.path())
            .args(["--agent", provider.name(), "--json"])
            .timeout(common::RUN_TIMEOUT)
            .assert()
            .success()
            .stdout(predicates::str::contains("\"files_skipped\":1"));
    }
}

#[test]
#[cfg(unix)]
fn outside_link_session_file_is_skipped() {
    use std::os::unix::fs::symlink;

    let home = TempDir::new().unwrap();
    bash_fixture(home.path(), "rg");
    let outside = home.path().join("outside.jsonl");
    jsonl(
        &outside,
        Provider::Claude.events("outside", "Bash", &json!({"command":"git diff"}), "fixture"),
    );
    symlink(&outside, Provider::Claude.path(home.path(), "y")).unwrap();

    let data = report(&discover(home.path()).arg("--json").output().unwrap());
    assert_eq!(data["footer"]["files_skipped"], 1);
    assert_eq!(data["footer"]["files_read"], 1);
    assert_eq!(data["bash"]["results"], 1);
}

#[derive(Debug, PartialEq, Eq)]
struct FileState {
    bytes: Vec<u8>,
    size: u64,
    modified: SystemTime,
}

fn file_state(path: &Path) -> Option<FileState> {
    match fs::metadata(path) {
        Ok(meta) => Some(FileState {
            bytes: fs::read(path).unwrap(),
            size: meta.len(),
            modified: meta.modified().unwrap(),
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => panic!("stat fixture: {err}"),
    }
}

fn sandbox_entries(home: &Path) -> Vec<PathBuf> {
    // These fixtures have no links and at most four folder levels.
    let mut entries = Vec::new();
    let mut dirs = vec![home.to_owned()];
    for _ in 0..5 {
        for dir in std::mem::take(&mut dirs) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    dirs.push(entry.path());
                }
                entries.push(entry.path().strip_prefix(home).unwrap().to_owned());
            }
        }
    }
    assert!(dirs.is_empty(), "sandbox listing must be complete");
    entries.sort_unstable();
    entries
}

fn seed_analytics(home: &Path) -> Connection {
    sandbox(home, home)
        .args(["stats", "--clear"])
        .assert()
        .success();
    let db = Connection::open(home.join(ANALYTICS_DB)).unwrap();
    db.execute(
        "INSERT INTO token_savings (timestamp, command_type, original_cmd, raw_tokens,
            compressed_tokens, savings_pct, duration_ms, project_path, session_id)
         VALUES (unixepoch(), 'build', 'cargo test', 30, 10, 0, 0, '.', ?1)",
        [SESSION_ID],
    )
    .unwrap();
    db
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LedgerCase {
    Absent,
    Locked,
    Foreign,
    Older,
}

fn seed_rollback_ledger(home: &Path) -> Connection {
    let db = seed_analytics(home);
    db.execute_batch("PRAGMA journal_mode=DELETE;").unwrap();
    db
}

fn prepare_ledger(home: &Path, case: LedgerCase) -> Option<Connection> {
    match case {
        LedgerCase::Absent => None,
        LedgerCase::Locked | LedgerCase::Older => {
            let db = seed_rollback_ledger(home);
            let output = discover(home).arg("--json").output().unwrap();
            assert_eq!(report(&output)["join"]["rows"], 1, "{case:?}");
            if case == LedgerCase::Locked {
                return Some(db);
            }
            db.execute_batch(
                "DROP INDEX idx_ts_session_id;
                 ALTER TABLE token_savings DROP COLUMN session_id;
                 PRAGMA user_version = 2;",
            )
            .unwrap();
            None
        }
        LedgerCase::Foreign => {
            let path = home.join(ANALYTICS_DB);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            Connection::open(path)
                .unwrap()
                .execute_batch(
                    "CREATE TABLE other (note TEXT); INSERT INTO other VALUES ('fixture');",
                )
                .unwrap();
            None
        }
    }
}

#[test]
fn database_cases_print_no_skim_data_and_change_nothing() {
    for case in [
        LedgerCase::Absent,
        LedgerCase::Locked,
        LedgerCase::Foreign,
        LedgerCase::Older,
    ] {
        let home = TempDir::new().unwrap();
        bash_fixture(home.path(), "cargo test");
        let lock = prepare_ledger(home.path(), case);
        let path = home.path().join(ANALYTICS_DB);
        let before = file_state(&path);
        assert_eq!(before.is_none(), case == LedgerCase::Absent);
        let entries = sandbox_entries(home.path());

        // A file read in this process could release SQLite's POSIX lock.
        if let Some(db) = &lock {
            db.execute_batch("BEGIN EXCLUSIVE;").unwrap();
        }
        let output = discover(home.path()).output().unwrap();
        if let Some(db) = &lock {
            db.execute_batch("ROLLBACK;").unwrap();
        }

        let (stdout, stderr) = text(&output);
        assert!(stderr.is_empty(), "{case:?}");
        assert_eq!(
            stdout
                .lines()
                .filter(|&line| line == "Skim: no skim data")
                .count(),
            1,
            "{case:?}"
        );
        assert_eq!(sandbox_entries(home.path()), entries, "{case:?}");
        assert_eq!(file_state(&path), before, "{case:?}");
    }
}

#[test]
fn locked_fixture_fails_the_read_only_open() {
    let home = TempDir::new().unwrap();
    let writer = seed_rollback_ledger(home.path());
    let reader = Connection::open_with_flags(
        home.path().join(ANALYTICS_DB),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    reader.busy_timeout(std::time::Duration::ZERO).unwrap();
    let count = || {
        reader.query_row("SELECT count(*) FROM token_savings", [], |row| {
            row.get::<_, u64>(0)
        })
    };
    assert_eq!(count().unwrap(), 1);
    writer.execute_batch("BEGIN EXCLUSIVE;").unwrap();
    assert_eq!(
        count().unwrap_err().sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy)
    );
    writer.execute_batch("ROLLBACK;").unwrap();
    assert_eq!(count().unwrap(), 1);
}

#[test]
fn discover_adds_no_analytics_row() {
    let home = TempDir::new().unwrap();
    bash_fixture(home.path(), "cargo test");
    drop(seed_analytics(home.path()));
    let path = home.path().join(ANALYTICS_DB);
    let before = file_state(&path).unwrap();
    let entries = sandbox_entries(home.path());

    let output = discover(home.path())
        .env_remove("SKIM_DISABLE_ANALYTICS")
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(report(&output)["join"]["rows"], 1);
    assert_eq!(file_state(&path).unwrap(), before);
    assert_eq!(sandbox_entries(home.path()), entries);

    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let rows: u64 = db
        .query_row("SELECT count(*) FROM token_savings", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 1);
}

#[test]
fn cursor_wal_database_gets_no_sidecars() {
    let home = TempDir::new().unwrap();
    let path = home.path().join(CURSOR_DB);
    let events =
        Provider::Cursor.events("bash", "Bash", &json!({"command":"cargo test"}), "fixture");
    let db = cursor_fixture(&path, events.into());
    db.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
    drop(db);
    let before = file_state(&path).unwrap();
    assert_eq!(&before.bytes[18..20], &[2, 2], "fixture must use WAL");
    let entries = sandbox_entries(home.path());
    assert_eq!(entries, [PathBuf::from("cursor"), PathBuf::from(CURSOR_DB)]);

    let output = discover(home.path())
        .args(["--agent=cursor", "--json"])
        .output()
        .unwrap();
    let data = report(&output);
    assert_eq!(data["agents"]["cursor"]["results"], 1);
    assert_eq!(data["footer"]["files_skipped"], 0);
    assert_eq!(sandbox_entries(home.path()), entries);
    assert_eq!(file_state(&path).unwrap(), before);
}

#[test]
#[cfg(unix)]
fn discover_starts_no_process() {
    let home = TempDir::new().unwrap();
    bash_fixture(home.path(), "cargo test");
    let bin = home.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let stamp = home.path().join("cargo.stamp");
    let quoted = stamp.to_str().unwrap().replace('\'', "'\\''");
    common::write_stub_script(
        &bin,
        "cargo",
        &format!("#!/bin/sh\nprintf 'ran\\n' > '{quoted}'\n"),
    );
    let status = std::process::Command::new(bin.join("cargo"))
        .current_dir(&bin)
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(fs::read_to_string(&stamp).unwrap(), "ran\n");
    fs::remove_file(&stamp).unwrap();

    let output = discover(home.path())
        .env("PATH", &bin)
        .arg("--json")
        .output()
        .unwrap();
    let data = report(&output);
    assert_eq!(data["commands"][0]["label"], "cargo test");
    assert_eq!(data["commands"][0]["status"], "rewritable");
    assert!(!stamp.exists());
}
