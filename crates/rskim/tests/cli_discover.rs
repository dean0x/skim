//! Integration tests for the measured gap report.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::{Value, json};
use tempfile::TempDir;

mod common;

const READS: &str = include_str!("fixtures/cmd/session/discover_reads.jsonl");
const MIXED: &str = include_str!("fixtures/cmd/session/discover_mixed.jsonl");

fn sandbox_cmd(home: &Path, bin: &Path) -> Command {
    let mut cmd = common::skim_sandboxed_with_bin(home, bin);
    cmd.env("SKIM_PROJECTS_DIR", home.join("projects"))
        .env("SKIM_CODEX_SESSIONS_DIR", home.join("codex"))
        .env("SKIM_COPILOT_DIR", home.join("copilot"))
        .env("SKIM_CURSOR_DB_PATH", home.join("cursor.vscdb"))
        .env("SKIM_GEMINI_DIR", home.join("gemini"))
        .env("SKIM_CRUSH_DIR", home.join("crush"));
    cmd
}

fn discover_cmd(home: &Path) -> Command {
    let mut cmd = sandbox_cmd(home, &common::skim_bin());
    cmd.arg("discover");
    cmd
}

fn claude_session(home: &Path, name: &str, text: &str) -> PathBuf {
    let path = home.join("projects/project").join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

fn call(id: &str, tool: &str, input: Value) -> String {
    format!(
        "{}\n",
        json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","id":id,"name":tool,"input":input}
        ]}})
    )
}

fn result(id: &str, content: &str) -> String {
    format!(
        "{}\n",
        json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":id,"content":content}
        ]}})
    )
}

fn successful_text(output: Output) -> String {
    assert!(output.status.success(), "{:?}", output.status);
    String::from_utf8(output.stdout).unwrap()
}

fn report(cmd: &mut Command) -> Value {
    let text = successful_text(cmd.arg("--json").output().unwrap());
    assert_eq!(text.lines().count(), 1, "{text}");
    let data: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(data["version"], 2);
    data
}

fn command_row<'a>(data: &'a Value, label: &str) -> &'a Value {
    data["commands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["label"] == label)
        .unwrap()
}

#[test]
fn test_discover_help() {
    let home = TempDir::new().unwrap();
    let text = successful_text(
        discover_cmd(home.path())
            .args(["--bad", "--help"])
            .output()
            .unwrap(),
    );
    for name in [
        "claude-code",
        "codex",
        "copilot",
        "cursor",
        "gemini",
        "crush",
        "PATH",
        "working folder",
        "grammar abort",
        "outside --detail files",
    ] {
        assert!(text.contains(name), "{name}: {text}");
    }
    discover_cmd(home.path())
        .args(["--", "--help"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("unknown flag"));
}

#[test]
fn test_discover_forty_programs_fit_in_30_lines() {
    let home = TempDir::new().unwrap();
    let mut log = String::new();
    for n in (0..40).rev() {
        let program = format!("program-{n:02}");
        log.push_str(&call(&program, "Bash", json!({"command":program})));
        log.push_str(&result(&program, "same"));
    }
    claude_session(home.path(), "many.jsonl", &log);
    let text = successful_text(discover_cmd(home.path()).output().unwrap());
    assert!(text.lines().count() <= 30, "{text}");
    assert_eq!(
        text.lines()
            .filter(|line| *line == "32 more (--detail commands)")
            .count(),
        1
    );
    let data = report(&mut discover_cmd(home.path()));
    let rows = data["commands"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    for (n, row) in rows.iter().enumerate() {
        assert_eq!(row["label"], format!("program-{n:02}"));
    }
    assert_eq!(data["counts"]["commands"], json!({"total":40,"shown":8}));
    assert_eq!(
        data["counts"]["non_rewritable_commands"],
        json!({"total":40,"shown":8})
    );
    let detail = report(discover_cmd(home.path()).arg("--detail=commands"));
    assert_eq!(detail["commands"].as_array().unwrap().len(), 25);
    assert_eq!(detail["counts"]["commands"], json!({"total":40,"shown":25}));
}

#[test]
fn test_discover_counts_cursor_sessions_beyond_the_key_limit() {
    let home = TempDir::new().unwrap();
    let db = rusqlite::Connection::open(home.path().join("cursor.vscdb")).unwrap();
    db.execute_batch(
        "CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value TEXT);
         WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i < 1003)
         INSERT INTO cursorDiskKV SELECT 'composer.' || i, '{}' FROM ids;
         INSERT INTO cursorDiskKV VALUES ('not-a-session', '{}');",
    )
    .unwrap();
    drop(db);
    let data = report(discover_cmd(home.path()).arg("--agent=cursor"));
    assert_eq!(data["footer"]["files_read"], 1000);
    assert_eq!(data["footer"]["files_left_out"], 3);
    let latest = report(discover_cmd(home.path()).args(["--agent=cursor", "--session=latest"]));
    assert_eq!(latest["footer"]["files_read"], 1);
    assert_eq!(latest["footer"]["files_left_out"], 0);
}

#[test]
fn test_discover_json_is_one_line_version_2() {
    let home = TempDir::new().unwrap();
    claude_session(home.path(), "mixed.jsonl", MIXED);
    let data = report(&mut discover_cmd(home.path()));
    assert_eq!(
        data["agents"]["claude-code"],
        json!({"files_read":1,"calls":5,"results":5})
    );
    assert_eq!(data["join"], Value::Null);
    assert_eq!(data["join_reason"], "no skim data");
    assert!(data["non_rewritable_commands"].is_array());
    assert_eq!(data["families"][0]["label"], "Grep");
    assert!(data["families"][0]["raw_tokens"].as_u64().unwrap() > 0);
}

#[test]
fn test_discover_empty_paths_print_one_line_each() {
    let home = TempDir::new().unwrap();
    for (setup, expected) in [
        (0, "No AI agent sessions found."),
        (1, "No sessions in the specified time window."),
        (2, "No tool invocations found in the specified time window."),
    ] {
        if setup == 1 {
            fs::create_dir(home.path().join("projects")).unwrap();
        } else if setup == 2 {
            claude_session(home.path(), "empty.jsonl", "");
        }
        let text = successful_text(discover_cmd(home.path()).output().unwrap());
        assert_eq!(text, format!("{expected}\n"));
        let data = report(&mut discover_cmd(home.path()));
        assert_eq!(data["counts"]["commands"], json!({"total":0,"shown":0}));
        assert_eq!(data["non_rewritable_commands"], json!([]));
        assert_eq!(data["read"]["calls"], 0);
        assert_eq!(data["bash"]["results"], 0);
    }
}

#[test]
fn test_discover_read_saving_is_the_measured_difference() {
    let home = TempDir::new().unwrap();
    claude_session(home.path(), "reads.jsonl", READS);
    let raw = concat!(
        "fn notes() {\n",
        "    let a = compute_expensive_value(15, 16);\n",
        "    let b = compute_expensive_value(17, 18);\n",
        "    let c = compute_expensive_value(19, 20);\n",
        "    println!(\"a={a}; b={b}; c={c}\");\n",
        "}\n"
    );
    let (view, _, _, degraded) = rskim_core::transform_with_line_map_for_path(
        raw,
        rskim_core::Language::Rust,
        Path::new("/demo/notes.rs"),
        &rskim_core::TransformConfig::with_mode(rskim_core::Mode::Structure),
    )
    .unwrap();
    assert!(!degraded);
    let counter = rskim_tokens::Counter::new(rskim_tokens::Encoding::Cl100k).unwrap();
    let raw_tokens = counter.count(raw);
    let saving = raw_tokens - counter.count(&view);
    assert!(saving > 0);
    assert_ne!(100 * saving / raw_tokens, 70);
    let data = report(&mut discover_cmd(home.path()));
    assert_eq!(data["read"]["measured"], 2);
    assert_eq!(data["read"]["measured_raw_tokens"], 2 * raw_tokens);
    assert_eq!(data["read"]["saved_tokens"], 2 * saving);
}

#[cfg(unix)]
#[test]
fn test_discover_bash_buckets_and_stdout_split() {
    let home = TempDir::new().unwrap();
    common::write_stub_script(home.path(), "cargo", "#!/bin/sh\nexit 1\n");
    claude_session(home.path(), "mixed.jsonl", MIXED);
    let data = report(discover_cmd(home.path()).env("PATH", home.path()));
    let bash = &data["bash"];
    let streams: Value = serde_json::from_str(MIXED.lines().nth(1).unwrap()).unwrap();
    let counter = rskim_tokens::Counter::new(rskim_tokens::Encoding::Cl100k).unwrap();
    let expected = counter.count(streams["toolUseResult"]["stdout"].as_str().unwrap());
    assert_eq!(bash["measured_raw_tokens"], expected);
    assert!(bash["raw_tokens"].as_u64().unwrap() < expected as u64);
    assert!(bash["saved_tokens"].as_u64().unwrap() > 0);
    assert_eq!(bash["measured"], 1);
    assert_eq!(data["footer"]["interrupted_or_persisted"], 1);
    assert_eq!(data["footer"]["stdout_not_separable"], 3);
    assert_eq!(
        data["footer"]["bash_declines"],
        json!({"error_result":0, "over_cap":0, "interrupted_or_persisted":1,
               "panic":0, "tokenizer_not_ready":0, "shape":1, "no_parser":1,
               "parser_declined":0})
    );
    assert_eq!(command_row(&data, "cargo test")["status"], "rewritable");
    assert_eq!(command_row(&data, "rg")["calls"], 1);
    let served = command_row(&data, "(other)");
    assert_eq!(served["status"], "served by skim");
    assert_eq!(served["calls"], 1);
}

#[test]
fn test_discover_rg_is_raw_by_design_without_rg_on_path() {
    let home = TempDir::new().unwrap();
    let path = home.path().join("empty-bin");
    fs::create_dir(&path).unwrap();
    let log = call("rg", "Bash", json!({"command":"rg a-pattern"})) + &result("rg", "a match");
    claude_session(home.path(), "rg.jsonl", &log);
    let data = report(discover_cmd(home.path()).env("PATH", path));
    assert_eq!(command_row(&data, "rg")["status"], "raw by design");
    assert_eq!(data["non_rewritable_commands"][0]["label"], "rg");
    let a3 = &data["bars"]["a3"];
    assert!(a3["numerator"].as_u64().unwrap() > 0);
    assert_eq!(a3["numerator"], a3["denominator"]);
}

#[test]
fn test_discover_join_reports_rows_and_coverage() {
    let home = TempDir::new().unwrap();
    claude_session(home.path(), "one.jsonl", READS);
    claude_session(home.path(), "two.jsonl", MIXED);
    let source = home.path().join("fixture.rs");
    fs::write(&source, "fn notes() { println!(\"a\"); }\n".repeat(24)).unwrap();
    let db = home.path().join("report.db");
    common::skim_sandboxed(home.path())
        .env_remove("SKIM_DISABLE_ANALYTICS")
        .env("SKIM_SESSION_ID", "one")
        .env("SKIM_ANALYTICS_DB", &db)
        .arg(&source)
        .assert()
        .success();
    let conn =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let rows: u64 = conn
        .query_row(
            "SELECT count(*) FROM token_savings WHERE session_id = ?1",
            ["one"],
            |row| row.get(0),
        )
        .unwrap();
    assert!(rows > 0);
    drop(conn);
    let data = report(discover_cmd(home.path()).env("SKIM_ANALYTICS_DB", &db));
    assert_eq!(data["join"]["rows"], rows);
    assert_eq!(data["join"]["sessions_with_rows"], 1);
    assert_eq!(data["join"]["sessions_queried"], 2);
    let text = successful_text(
        discover_cmd(home.path())
            .env("SKIM_ANALYTICS_DB", &db)
            .output()
            .unwrap(),
    );
    assert!(text.contains("rows in 1 of 2 sessions"));
}

#[test]
fn test_discover_resumed_copy_counts_once() {
    let home = TempDir::new().unwrap();
    for name in ["original.jsonl", "resumed.jsonl"] {
        claude_session(home.path(), name, MIXED);
    }
    let data = report(&mut discover_cmd(home.path()));
    assert_eq!(
        data["agents"]["claude-code"],
        json!({"files_read":2,"calls":5,"results":5})
    );
    assert_eq!(data["footer"]["duplicates_dropped"], 5);
}

#[test]
fn test_discover_subagents_are_counted_not_read() {
    let home = TempDir::new().unwrap();
    claude_session(home.path(), "primary.jsonl", READS);
    claude_session(home.path(), "primary/subagents/nested.jsonl", MIXED);
    let data = report(&mut discover_cmd(home.path()));
    assert_eq!(data["footer"]["nested_not_read"], 1);
    assert_eq!(data["footer"]["files_read"], 1);
    assert_eq!(data["read"]["results"], 2);
    assert!(data["commands"].as_array().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn test_discover_closed_stderr_exits_0() {
    let home = TempDir::new().unwrap();
    claude_session(home.path(), "one.jsonl", READS);
    let control = discover_cmd(home.path()).arg("--debug").output().unwrap();
    assert!(control.status.success());
    assert!(
        String::from_utf8(control.stderr)
            .unwrap()
            .contains("~/projects/project/one.jsonl")
    );
    // Close the reader before spawn. This gives EPIPE, not the EBADF that std can ignore.
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut config = discover_cmd(home.path());
    config.args(["--debug", "--json"]);
    let mut child = std::process::Command::new(config.get_program());
    child
        .args(config.get_args())
        .current_dir(config.get_current_dir().unwrap());
    for (key, value) in config.get_envs() {
        match value {
            Some(value) => {
                child.env(key, value);
            }
            None => {
                child.env_remove(key);
            }
        }
    }
    let data: Value =
        serde_json::from_str(&successful_text(child.stderr(writer).output().unwrap())).unwrap();
    assert_eq!(data["read"]["results"], 2);
}

#[test]
fn test_discover_unknown_flag_and_bad_detail_exit_1() {
    let home = TempDir::new().unwrap();
    for (args, escaped) in [
        (vec!["--bad\nflag"], "--bad\\x0Aflag"),
        (vec!["--detail=bad\nvalue"], "bad\\x0Avalue"),
    ] {
        discover_cmd(home.path())
            .args(args)
            .assert()
            .code(1)
            .stderr(predicate::str::contains("Usage: skim discover"))
            .stderr(predicate::str::contains(escaped));
    }
}

#[test]
fn test_discover_footer_counts_are_exact() {
    let home = TempDir::new().unwrap();
    let log = String::from("{malformed\n")
        + &result("unmatched", "orphan")
        + &call("read", "Read", json!({"file_path":"/demo/bad.rs"}))
        + &result("read", "no line numbers")
        + &call("missing", "Bash", json!({"command":"rg"}));
    claude_session(home.path(), "footer.jsonl", &log);
    let data = report(&mut discover_cmd(home.path()));
    let footer = &data["footer"];
    for key in [
        "files_read",
        "bad_lines",
        "unmatched_results",
        "unknown_read_prefixes",
        "results_not_measured",
        "calls_without_result",
    ] {
        assert_eq!(footer[key], 1, "{key}: {footer}");
    }
    assert_eq!(footer["files_skipped"], 0);
    assert_eq!(footer["read_declines"]["unknown_read_prefix"], 1);
}

#[test]
fn test_discover_read_path_is_escaped_in_detail_files() {
    let home = TempDir::new().unwrap();
    let path = home.path().join("a".repeat(150)).join("note\nname.rs");
    let log =
        call("read", "Read", json!({"file_path":path})) + &result("read", "1\tfn notes() {}\n");
    claude_session(home.path(), "paths.jsonl", &log);
    let text = successful_text(
        discover_cmd(home.path())
            .args(["--detail", "files"])
            .output()
            .unwrap(),
    );
    let data = report(discover_cmd(home.path()).arg("--detail=files"));
    let shown = data["files"][0]["path"].as_str().unwrap();
    assert!(
        shown.starts_with("~/") && shown.ends_with("…/note\\x0Aname.rs"),
        "{shown}"
    );
    assert!(text.contains(shown) && !text.contains("note\nname.rs"));
    let full = report(discover_cmd(home.path()).args(["--detail=files", "--no-truncate"]));
    assert_eq!(
        full["files"][0]["path"],
        format!("~/{}/note\\x0Aname.rs", "a".repeat(150))
    );
}

#[test]
fn test_discover_merges_equal_display_paths_before_counting_rows() {
    let home = TempDir::new().unwrap();
    let stem = "a".repeat(120);
    let first = home.path().join(format!("{stem}x{stem}/note.rs"));
    let second = home.path().join(format!("{stem}y{stem}/note.rs"));
    let log = call("first", "Read", json!({"file_path": first}))
        + &result("first", "1\tfn first() {}\n")
        + &call("second", "Read", json!({"file_path": second}))
        + &result("second", "1\tfn second() { let x = 42; }\n");
    claude_session(home.path(), "paths.jsonl", &log);

    let full = report(discover_cmd(home.path()).args(["--detail=files", "--no-truncate"]));
    assert_eq!(full["counts"]["files"], json!({"total":2,"shown":2}));
    let full_rows = full["files"].as_array().unwrap();
    assert_eq!(full_rows.len(), 2);
    assert_ne!(full_rows[0]["path"], full_rows[1]["path"]);

    let detail = report(discover_cmd(home.path()).arg("--detail=files"));
    assert_eq!(detail["counts"]["files"], json!({"total":1,"shown":1}));
    let rows = detail["files"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    for key in [
        "calls",
        "results",
        "bytes",
        "raw_tokens",
        "measured",
        "measured_raw_tokens",
        "saved_tokens",
    ] {
        let total = full_rows[0][key].as_u64().unwrap() + full_rows[1][key].as_u64().unwrap();
        assert_eq!(rows[0][key], total, "{key}");
    }
    assert!(rows[0]["raw_tokens"].as_u64().unwrap() > 0);
    let path = rows[0]["path"].as_str().unwrap();
    let text = successful_text(
        discover_cmd(home.path())
            .arg("--detail=files")
            .output()
            .unwrap(),
    );
    assert_eq!(text.matches(path).count(), 1);
    assert!(text.contains(&format!(
        "{path}: 2 results; {} tokens; {} saved",
        rows[0]["raw_tokens"], rows[0]["saved_tokens"]
    )));
}

#[test]
fn test_discover_unknown_agent_error() {
    let home = TempDir::new().unwrap();
    discover_cmd(home.path())
        .arg("--agent=not-an-agent")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("expects a supported agent"));
}

#[test]
fn test_discover_invalid_since() {
    let home = TempDir::new().unwrap();
    discover_cmd(home.path())
        .arg("--since=abc")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("expects a duration"));
}

#[test]
fn test_discover_missing_values() {
    let home = TempDir::new().unwrap();
    for flag in ["--since", "--agent", "--session", "--detail"] {
        discover_cmd(home.path())
            .arg(flag)
            .assert()
            .code(1)
            .stderr(predicate::str::contains(format!("{flag} requires a value")));
    }
}

fn create_codex_fixture(home: &Path) {
    let session = home.join("codex/2026/03/25/rollout-abc.jsonl");
    fs::create_dir_all(session.parent().unwrap()).unwrap();
    fs::write(session, include_str!("fixtures/codex/sample-session.jsonl")).unwrap();
}

#[test]
fn test_discover_cross_agent_claude_and_codex() {
    let home = TempDir::new().unwrap();
    claude_session(home.path(), "one.jsonl", READS);
    create_codex_fixture(home.path());
    let data = report(&mut discover_cmd(home.path()));
    assert_eq!(data["agents"]["claude-code"]["results"], 2);
    assert_eq!(data["agents"]["codex"]["results"], 3);
}

#[test]
fn test_discover_agent_filter() {
    let home = TempDir::new().unwrap();
    claude_session(home.path(), "one.jsonl", READS);
    create_codex_fixture(home.path());
    for (agent, calls) in [("claude-code", 2), ("codex", 3)] {
        let data = report(discover_cmd(home.path()).args(["--agent", agent]));
        let agents = data["agents"].as_object().unwrap();
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[agent]["calls"], calls);
    }
}

#[test]
fn test_discover_session_latest() {
    let home = TempDir::new().unwrap();
    let older = claude_session(home.path(), "older.jsonl", READS);
    let file = fs::File::options().write(true).open(older).unwrap();
    file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();
    claude_session(home.path(), "newer.jsonl", MIXED);
    let data = report(discover_cmd(home.path()).arg("--session=latest"));
    assert_eq!(
        data["agents"]["claude-code"],
        json!({"files_read":1,"calls":5,"results":5})
    );
    assert_eq!(data["bash"]["results"], 4);
}
