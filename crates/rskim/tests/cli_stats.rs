//! Integration tests for `skim stats` subcommand (#56).
//!
//! All tests use `tempfile::NamedTempFile` + `SKIM_ANALYTICS_DB` env override
//! for isolation. `SKIM_DISABLE_ANALYTICS=1` prevents test invocations from
//! recording to the database. `NO_COLOR=1` prevents colored output from
//! interfering with assertions.

use predicates::prelude::*;
use std::path::PathBuf;
use tempfile::NamedTempFile;
mod common;

fn sandbox_stats(home: &tempfile::TempDir) -> assert_cmd::Command {
    let mut cmd = common::skim_sandboxed(home.path());
    cmd.arg("stats")
        .env("SKIM_CACHE_DIR", home.path())
        .env("SKIM_ANALYTICS_DB", home.path().join("analytics.db"));
    cmd
}

fn seed_ledger(home: &tempfile::TempDir) -> rusqlite::Connection {
    sandbox_stats(home).arg("--clear").assert().success();
    let conn = rusqlite::Connection::open(home.path().join("analytics.db")).unwrap();
    for (date, family, command, raw, stored, mode, basis, window, path, session) in [
        (
            "1704067200",
            "file",
            "old.rs",
            90,
            70,
            "structure",
            None,
            None,
            "src/old",
            "s1",
        ),
        (
            "unixepoch()",
            "build",
            "skim build cargo --sample-argument",
            15,
            20,
            "structure",
            None,
            None,
            "/discard-this-parent/work/code",
            "s1",
        ),
        (
            "unixepoch()",
            "git",
            "skim git /discard-this-program",
            9,
            9,
            "structure",
            None,
            None,
            "/discard-this-parent/work/code",
            "s2",
        ),
        (
            "unixepoch()",
            "file",
            "cut.rs",
            100,
            13,
            "full",
            Some("window"),
            Some(10),
            "src/old",
            "s2",
        ),
        (
            "unixepoch()",
            "file",
            "old-full.rs",
            100,
            1,
            "full",
            None,
            None,
            "src/old",
            "s2",
        ),
    ] {
        // The SQL expression comes from the fixed fixtures above.
        conn.execute(
            &format!("INSERT INTO token_savings (timestamp, command_type, original_cmd, raw_tokens, compressed_tokens, mode, raw_basis, window_raw_tokens, project_path, session_id, savings_pct, duration_ms) VALUES ({date}, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, 0)"),
            rusqlite::params![family, command, raw, stored, mode, basis, window, path, session],
        ).unwrap();
    }
    conn
}

fn stats_stdout(home: &tempfile::TempDir, args: &[&str]) -> String {
    let result = sandbox_stats(home).args(args).assert().success();
    String::from_utf8(result.get_output().stdout.clone()).unwrap()
}

fn dashboard_headings(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("── "))
        .map(|line| line.split_once(" ─").unwrap().0)
        .collect()
}

#[test]
fn stats_default_prints_the_dashboard_in_order() {
    let home = tempfile::tempdir().unwrap();
    seed_ledger(&home)
        .execute(
            "UPDATE token_savings SET language = 'rust' WHERE command_type = 'file'",
            [],
        )
        .unwrap();

    let stdout = stats_stdout(&home, &[]);
    let border = "═".repeat(78);
    assert_eq!(
        stdout.lines().take(3).collect::<Vec<_>>(),
        [&border, "  skim Token Analytics (all time)", &border],
        "{stdout}"
    );
    assert_eq!(
        dashboard_headings(&stdout),
        [
            "Summary",
            "By Category",
            "By Language",
            "By Mode",
            "By Command",
            "Cost Estimates"
        ]
    );
    assert!(!stdout.contains("Token Ledger"), "{stdout}");
    assert!(!stdout.contains("rows: "), "{stdout}");
}

const EMPTY_DASHBOARD: &str = "No analytics data found.\n\n\
    Run skim commands to start collecting token data.\n\
    Example: skim src/main.rs\n";

fn dashboard_section<'a>(stdout: &'a str, title: &str) -> Vec<&'a str> {
    let heading = format!("── {title} ─");
    let mut lines = stdout.lines();
    assert!(lines.any(|line| line.starts_with(&heading)), "{stdout}");
    lines.take_while(|line| !line.starts_with("──")).collect()
}

const INSERT_COMMAND: &str = "INSERT INTO token_savings
    (timestamp, command_type, original_cmd, raw_tokens, compressed_tokens,
     savings_pct, duration_ms, project_path)
    VALUES (unixepoch(), ?1, ?2, ?3, 5, 0, 0, 'src/project')";

#[test]
fn stats_verbose_puts_the_dashboard_before_the_exact_ledger() {
    let home = tempfile::tempdir().unwrap();
    let conn = seed_ledger(&home);
    conn.execute(
        "UPDATE token_savings SET language = 'rust' WHERE command_type = 'file'",
        [],
    )
    .unwrap();
    for i in 0..26 {
        // The ledger uses the program word as a key for this stored family.
        conn.execute(
            INSERT_COMMAND,
            ("build", format!("skim build task{i:02}"), 15),
        )
        .unwrap();
    }

    let verbose = stats_stdout(&home, &["--verbose"]);
    let ledger = stats_stdout(&home, &["--ledger"]);
    let dashboard = verbose.strip_suffix(&ledger).expect("exact ledger suffix");
    assert_eq!(
        dashboard
            .matches("  skim Token Analytics (all time)\n")
            .count(),
        1
    );
    assert_eq!(
        dashboard_headings(dashboard),
        [
            "Summary",
            "By Category",
            "By Language",
            "By Mode",
            "By Command",
            "Per Session",
            "Parse Quality",
            "Cost Estimates"
        ]
    );
    assert!(dashboard.ends_with("\n\n") && !dashboard.ends_with("\n\n\n"));
    for flags in [&["-v"][..], &["--ledger", "--verbose"]] {
        assert_eq!(stats_stdout(&home, flags), verbose);
    }
    let detailed = stats_stdout(&home, &["--detail", "command"]);
    assert_eq!(
        stats_stdout(&home, &["--verbose", "--detail", "command"]),
        format!("{dashboard}{detailed}")
    );
    let command_rows = detailed.split_once("By command:\n").unwrap().1;
    let command_rows = command_rows.split_once("By project:\n").unwrap().0;
    assert_eq!(
        command_rows
            .lines()
            .filter(|line| line.contains(": "))
            .count(),
        25
    );
    assert!(
        command_rows.contains("5 more (--detail command)"),
        "{command_rows}"
    );
}

#[test]
fn stats_details_select_the_same_ledger_with_or_without_the_flag() {
    let home = tempfile::tempdir().unwrap();
    drop(seed_ledger(&home));
    for detail in ["command", "project", "session"] {
        let stdout = stats_stdout(&home, &["--detail", detail]);
        assert!(stdout.starts_with("skim Token Ledger (all time)\n"));
        assert_eq!(
            stdout,
            stats_stdout(&home, &["--ledger", "--detail", detail])
        );
    }
}

#[test]
fn stats_verbose_appends_the_empty_ledger_after_one_empty_line() {
    let home = tempfile::tempdir().unwrap();
    let ledger = stats_stdout(&home, &["--ledger"]);
    assert!(ledger.starts_with("skim Token Ledger (all time)\n"));
    assert_eq!(
        stats_stdout(&home, &["--verbose"]),
        format!("{EMPTY_DASHBOARD}\n{ledger}")
    );
}

#[test]
fn stats_since_excludes_rows_outside_the_scope() {
    let home = tempfile::tempdir().unwrap();
    seed_ledger(&home)
        .execute(
            "DELETE FROM token_savings WHERE original_cmd <> 'old.rs'",
            [],
        )
        .unwrap();
    assert_eq!(stats_stdout(&home, &["--since=7d"]), EMPTY_DASHBOARD);
}

#[test]
fn stats_uses_the_parsed_period_in_both_titles() {
    let home = tempfile::tempdir().unwrap();
    drop(seed_ledger(&home));
    assert_eq!(
        stats_stdout(&home, &["--since= 7d"]).lines().nth(1),
        Some("  skim Token Analytics (last 7d)")
    );
    assert_eq!(
        stats_stdout(&home, &["--ledger", "--since", " 7d"])
            .lines()
            .next(),
        Some("skim Token Ledger (last 7d)")
    );
}

#[test]
fn stats_json_ignores_text_view_flags() {
    let home = tempfile::tempdir().unwrap();
    drop(seed_ledger(&home));
    let expected = stats_stdout(&home, &["--format", "json"]);
    let json: serde_json::Value = serde_json::from_str(&expected).unwrap();
    assert_eq!(json["version"], 1);
    assert!(json.get("by_original_cmd").is_none());
    assert_eq!(json["ledger"]["headline"]["net_tokens"], 12);
    for flags in [
        &["--ledger"][..],
        &["--verbose"],
        &["--ledger", "--verbose"],
    ] {
        assert_eq!(
            stats_stdout(&home, &[&["--format", "json"], flags].concat()),
            expected
        );
    }
}

#[test]
fn stats_dashboard_merges_before_ranking_commands() {
    let home = tempfile::tempdir().unwrap();
    sandbox_stats(&home).arg("--clear").assert().success();
    let mut conn = rusqlite::Connection::open(home.path().join("analytics.db")).unwrap();
    let txn = conn.transaction().unwrap();
    for i in 0..16 {
        txn.execute(
            INSERT_COMMAND,
            ("test", format!("skim test cargo test arg{i}"), 15),
        )
        .unwrap();
    }
    for i in 0..15 {
        txn.execute(INSERT_COMMAND, ("test", format!("tool{i:02}"), 105))
            .unwrap();
    }
    txn.commit().unwrap();

    let stdout = stats_stdout(&home, &[]);
    let rows = dashboard_section(&stdout, "By Command");
    let rows: Vec<_> = rows
        .iter()
        .filter(|line| {
            !line.is_empty() && !line.contains("AVG TIME") && !line.contains("full text")
        })
        .collect();
    assert_eq!(rows.len(), 15, "{rows:?}");
    assert_eq!(
        rows[0].split_ascii_whitespace().take(5).collect::<Vec<_>>(),
        ["skim", "test", "cargo", "16", "160"]
    );
    for i in 0..14 {
        assert_eq!(
            rows[i + 1].split_ascii_whitespace().next(),
            Some(format!("tool{i:02}").as_str())
        );
    }
}

#[test]
fn stats_dashboard_does_not_print_unsafe_command_text() {
    let home = tempfile::tempdir().unwrap();
    sandbox_stats(&home).arg("--clear").assert().success();
    let conn = rusqlite::Connection::open(home.path().join("analytics.db")).unwrap();
    for command in [
        "/usr/bin/cargo build --token=s3cr3t",
        "API_TOKEN=s3cr3t cargo test",
        "cargo\u{1b}[31m build",
        "skim \u{202e}git log",
    ] {
        conn.execute(INSERT_COMMAND, ("test", command, 15)).unwrap();
    }
    for flags in [&[][..], &["--verbose"]] {
        let stdout = stats_stdout(&home, flags);
        let rows = dashboard_section(&stdout, "By Command");
        let rows: Vec<_> = rows
            .iter()
            .filter(|line| {
                !line.is_empty() && !line.contains("AVG TIME") && !line.contains("full text")
            })
            .collect();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(
            rows[0].split_ascii_whitespace().take(2).collect::<Vec<_>>(),
            ["(other)", "3"]
        );
        assert_eq!(
            rows[1].split_ascii_whitespace().take(2).collect::<Vec<_>>(),
            ["skim", "1"]
        );
        for private in ["s3cr3t", "/usr/bin", "API_TOKEN", "\u{1b}", "\u{202e}"] {
            assert!(!stdout.contains(private), "{stdout}");
        }
    }
}

#[test]
fn stats_use_the_correct_token_baseline_for_each_view() {
    let home = tempfile::tempdir().unwrap();
    seed_ledger(&home)
        .execute(
            "DELETE FROM token_savings WHERE original_cmd <> 'cut.rs'",
            [],
        )
        .unwrap();
    let dashboard = stats_stdout(&home, &[]);
    assert!(
        dashboard_section(&dashboard, "Summary")
            .contains(&"  File reads                 1                87"),
        "{dashboard}"
    );
    let ledger = stats_stdout(&home, &["--ledger"]);
    assert!(
        ledger
            .lines()
            .any(|line| line
                .starts_with("  File reads: -3 not sent (0 left out, 3 added); rows: 1 ")),
        "{ledger}"
    );
}

const READ_VIEWS: [&[&str]; 3] = [&[], &["--ledger"], &["--verbose"]];

#[test]
fn stats_rejects_invalid_ledger_values_in_all_text_views() {
    for sql in [
        "UPDATE token_savings SET project_path = x'61' WHERE original_cmd = 'old.rs'",
        "UPDATE token_savings SET raw_tokens = -1 WHERE original_cmd = 'old.rs'",
    ] {
        let home = tempfile::tempdir().unwrap();
        seed_ledger(&home).execute(sql, []).unwrap();
        let path = home.path().join("analytics.db");
        let before = std::fs::read(&path).unwrap();
        for flags in READ_VIEWS {
            let result = sandbox_stats(&home)
                .args(flags)
                .assert()
                .code(1)
                .stdout(predicate::str::is_empty());
            let stderr = std::str::from_utf8(&result.get_output().stderr).unwrap();
            assert_eq!(stderr.lines().count(), 1, "{stderr}");
            assert!(
                stderr.contains("Cannot read analytics database."),
                "{stderr}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), before, "{flags:?}");
            assert_eq!(home.path().read_dir().unwrap().count(), 1, "{flags:?}");
        }
        // The invalid row is outside the scope of this report.
        assert!(stats_stdout(&home, &["--since=7d"]).contains("last 7d"));
    }
}

#[test]
fn stats_rejects_a_dashboard_above_the_label_limit_without_writes() {
    let home = tempfile::tempdir().unwrap();
    sandbox_stats(&home).arg("--clear").assert().success();
    let path = home.path().join("analytics.db");
    let mut conn = rusqlite::Connection::open(&path).unwrap();
    let txn = conn.transaction().unwrap();
    {
        let mut insert = txn.prepare(INSERT_COMMAND).unwrap();
        for i in 0..10_001 {
            insert.execute(("test", format!("tool{i:05}"), 15)).unwrap();
        }
    }
    txn.commit().unwrap();
    drop(conn);
    let before = std::fs::read(&path).unwrap();

    for flags in [&[][..], &["--verbose"]] {
        let result = sandbox_stats(&home)
            .args(flags)
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty());
        let stderr = std::str::from_utf8(&result.get_output().stderr).unwrap();
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        assert!(stderr.contains("By Command has more than 10000 labels; use skim stats --ledger or skim stats --format json"), "{stderr}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
    assert!(stats_stdout(&home, &["--ledger"]).contains("  Commands: 100,010 not sent"));
    let json: serde_json::Value =
        serde_json::from_str(&stats_stdout(&home, &["--format=json"])).unwrap();
    assert_eq!(json["ledger"]["headline"]["net_tokens"], 100_010);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(home.path().read_dir().unwrap().count(), 1);
}

#[test]
fn stats_clear_accepts_verbose() {
    let home = tempfile::tempdir().unwrap();
    let conn = seed_ledger(&home);
    sandbox_stats(&home)
        .args(["--clear", "--verbose"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Analytics data cleared"));
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM token_savings", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn stats_ledger_and_json_show_net_and_keep_labels_short() {
    let home = tempfile::tempdir().unwrap();
    let _conn = seed_ledger(&home);
    let text = stats_stdout(&home, &["--ledger"]);
    assert_eq!(text.lines().next(), Some("skim Token Ledger (all time)"));
    assert!(dashboard_headings(&text).is_empty(), "{text}");
    for line in [
        "  Commands: -5 not sent (0 left out, 5 added); rows: 2 ",
        "  Views after a run: no rows\n",
        "  File reads: 17 not sent (20 left out, 3 added); rows: 2 ",
    ] {
        assert!(text.contains(line), "{text}");
    }
    assert!(
        text.contains("Unknown basis: 1 full row excluded"),
        "{text}"
    );
    assert!(text.contains("git/(other)"), "{text}");

    for args in [
        &[][..],
        &["--ledger"],
        &["--ledger", "--verbose"],
        &["--format=json"],
        &["--detail=command"],
        &["--detail=project"],
        &["--detail=session"],
        &["--verbose"],
    ] {
        let output = sandbox_stats(&home).args(args).assert().success();
        let stdout = std::str::from_utf8(&output.get_output().stdout).unwrap();
        for filename in ["old.rs", "cut.rs", "old-full.rs"] {
            assert!(!stdout.contains(filename), "{args:?} shows {filename}");
        }
        if args.is_empty() || args == ["--verbose"] {
            let table = dashboard_section(stdout, "By Command");
            for label in ["file/structure", "file/full"] {
                assert!(
                    table
                        .iter()
                        .any(|line| line.split_ascii_whitespace().next() == Some(label)),
                    "{table:?}"
                );
            }
        }
        assert!(!stdout.contains("/discard-this-parent"), "{stdout}");
        assert!(!stdout.contains("--sample-argument"), "{stdout}");
        assert!(!stdout.contains("discard-this-program"), "{stdout}");
        if args == ["--format=json"] {
            assert_eq!(stdout.lines().count(), 1);
            let json: serde_json::Value = serde_json::from_str(stdout).unwrap();
            assert_eq!(json["version"], 1);
            assert!(json.get("by_original_cmd").is_none());
            assert_eq!(json["ledger"]["headline"]["net_tokens"], 12);
            assert_eq!(
                json["counts"]["command"],
                serde_json::json!({"total": 4, "shown": 4})
            );
            assert_eq!(
                json["counts"]["session"],
                serde_json::json!({"total": 2, "shown": 0})
            );
            let commands = json["ledger"]["by_command"].as_array().unwrap();
            let cargo = commands
                .iter()
                .find(|row| row["label"] == "build/cargo")
                .unwrap();
            assert_eq!(cargo["tokens_lost"], 5);
            assert_eq!(cargo["expansions"], 1);
            assert_eq!(cargo["passthrough_rows"], 0);
        }
    }
}

#[test]
fn stats_json_shows_only_safe_session_ids() {
    let home = tempfile::tempdir().unwrap();
    let conn = seed_ledger(&home);
    for (command, id) in [
        ("old.rs", "safe-id"),
        ("skim build cargo --sample-argument", "a'b"),
        ("skim git /discard-this-program", "bad\u{1b}id"),
    ] {
        conn.execute(
            "UPDATE token_savings SET session_id = ?1 WHERE original_cmd = ?2",
            rusqlite::params![id, command],
        )
        .unwrap();
    }

    let output = sandbox_stats(&home)
        .args(["--detail=session", "--format=json"])
        .assert()
        .success();
    let stdout = std::str::from_utf8(&output.get_output().stdout).unwrap();
    let json: serde_json::Value = serde_json::from_str(stdout).unwrap();
    let sessions = json["ledger"]["by_session"].as_array().unwrap();
    let safe = sessions
        .iter()
        .find(|row| row["label"] == "safe-id")
        .unwrap();
    assert_eq!(safe["net_tokens"], 20);
    for id in ["a'b", "bad\u{1b}id"] {
        assert!(!stdout.contains(&serde_json::to_string(id).unwrap()));
    }
}

#[test]
fn stats_maps_unknown_file_modes_and_unsafe_languages() {
    let home = tempfile::tempdir().unwrap();
    let conn = seed_ledger(&home);
    let mode = "custom mode";
    let language = "test language";
    conn.execute(
        "UPDATE token_savings SET mode = ?1 WHERE original_cmd = 'old.rs'",
        [mode],
    )
    .unwrap();
    conn.execute(
        "UPDATE token_savings SET language = ?1 WHERE original_cmd = 'cut.rs'",
        [language],
    )
    .unwrap();

    let output = sandbox_stats(&home)
        .args(["--format", "json"])
        .assert()
        .success();
    let stdout = std::str::from_utf8(&output.get_output().stdout).unwrap();
    let json: serde_json::Value = serde_json::from_str(stdout).unwrap();
    let commands = json["ledger"]["by_command"].as_array().unwrap();
    let other = commands
        .iter()
        .find(|row| row["label"] == "file/(other)")
        .unwrap();
    assert_eq!(other["net_tokens"], 20);
    assert_eq!(json["by_language"][0]["language"], "(other)");
    assert_eq!(json["by_language"][0]["files"], 1);
    assert!(!stdout.contains(mode));
    assert!(!stdout.contains(language));

    let output = sandbox_stats(&home).arg("--verbose").assert().success();
    let stdout = std::str::from_utf8(&output.get_output().stdout).unwrap();
    let (_, tables) = stdout.split_once("By Language").unwrap();
    let (languages, _) = tables.split_once("By Mode").unwrap();
    assert!(
        languages
            .lines()
            .any(|line| line.trim_start().starts_with("(other)"))
    );
    assert!(stdout.contains("file/(other)"));
    assert!(!stdout.contains(mode));
    assert!(!stdout.contains(language));
}

#[test]
fn stats_accepts_both_value_forms_and_filters_the_ledger() {
    let home = tempfile::tempdir().unwrap();
    let _conn = seed_ledger(&home);
    let render = |args: &[&str]| {
        sandbox_stats(&home)
            .args(args)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    };
    let equals = render(&["--since=7d", "--format=json", "--detail=session"]);
    assert_eq!(
        equals,
        render(&["--since", "7d", "--format", "json", "--detail", "session"])
    );
    let json: serde_json::Value = serde_json::from_slice(&equals).unwrap();
    assert_eq!(json["ledger"]["headline"]["net_tokens"], -8);
    assert_eq!(json["counts"]["session"]["shown"], 2);
}

#[test]
fn stats_uses_built_in_guidance_sizes() {
    let home = tempfile::tempdir().unwrap();
    let _conn = seed_ledger(&home);
    let before = sandbox_stats(&home).arg("--format=json").assert().success();
    let config = home.path().join(".claude");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("CLAUDE.md"), "sample guidance\n".repeat(12_000)).unwrap();
    let after = sandbox_stats(&home).arg("--format=json").assert().success();
    assert_eq!(before.get_output().stdout, after.get_output().stdout);
    let json: serde_json::Value = serde_json::from_slice(&after.get_output().stdout).unwrap();
    let guidance = &json["guidance"];
    let hook = guidance["hook_tokens"].as_u64().unwrap();
    let no_hook = guidance["no_hook_tokens"].as_u64().unwrap();
    assert!(hook > no_hook && no_hook > 0);
    assert_eq!(guidance["estimated_hook_tokens"], hook * 2);
    assert_eq!(guidance["estimated_no_hook_tokens"], no_hook * 2);
    sandbox_stats(&home)
        .arg("--ledger")
        .assert()
        .success()
        .stdout(predicate::str::contains("estimate"));
}

#[test]
fn stats_rejects_a_foreign_database_without_writes() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("analytics.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE other(value INTEGER);")
        .unwrap();
    drop(conn);
    let before = std::fs::read(&path).unwrap();
    assert_read_error(&home);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(!home.path().join("analytics.db-shm").exists());
    assert!(!home.path().join("analytics.db-wal").exists());
}

#[test]
fn stats_rejects_wrong_basis_column_types_without_writes() {
    for change in [
        "ALTER TABLE token_savings DROP COLUMN raw_basis;
         ALTER TABLE token_savings ADD COLUMN Raw_Basis INTEGER;",
        "ALTER TABLE token_savings DROP COLUMN raw_basis;
         ALTER TABLE token_savings DROP COLUMN window_raw_tokens;
         ALTER TABLE token_savings ADD COLUMN window_raw_tokens TEXT;",
    ] {
        let home = tempfile::tempdir().unwrap();
        let conn = seed_ledger(&home);
        conn.execute_batch(change).unwrap();
        drop(conn);
        let path = home.path().join("analytics.db");
        let before = std::fs::read(&path).unwrap();

        assert_read_error(&home);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(home.path().read_dir().unwrap().count(), 1);
    }
}

#[test]
fn stats_reads_an_old_database_without_basis_columns() {
    let home = tempfile::tempdir().unwrap();
    let conn = seed_ledger(&home);
    conn.execute_batch(
        "ALTER TABLE token_savings DROP COLUMN raw_basis;
         ALTER TABLE token_savings DROP COLUMN window_raw_tokens;",
    )
    .unwrap();
    drop(conn);
    let path = home.path().join("analytics.db");
    let before = std::fs::read(&path).unwrap();

    for flags in READ_VIEWS {
        let result = sandbox_stats(&home)
            .args(flags)
            .assert()
            .success()
            .stderr(predicate::str::is_empty());
        if flags == ["--ledger"] {
            result
                .stdout(predicate::str::contains(
                    "  Commands: -5 not sent (0 left out, 5 added); rows: 2 ",
                ))
                .stdout(predicate::str::contains(
                    "  File reads: 20 not sent (20 left out, 0 added); rows: 1 ",
                ))
                .stdout(predicate::str::contains(
                    "Unknown basis: 2 full rows excluded",
                ));
        }
        assert!(
            std::fs::read(&path).unwrap() == before,
            "database bytes changed: {flags:?}"
        );
        assert_eq!(home.path().read_dir().unwrap().count(), 1, "{flags:?}");
    }
}

#[test]
fn stats_json_and_verbose_read_a_database_without_notice_columns() {
    let home = tempfile::tempdir().unwrap();
    let conn = seed_ledger(&home);
    conn.execute_batch(
        "ALTER TABLE token_savings DROP COLUMN notice_tokens;
         ALTER TABLE token_savings DROP COLUMN notice_bytes;
         ALTER TABLE token_savings DROP COLUMN served;
         ALTER TABLE token_savings DROP COLUMN raw_basis;
         ALTER TABLE token_savings DROP COLUMN window_raw_tokens;",
    )
    .unwrap();
    drop(conn);
    let path = home.path().join("analytics.db");
    let before = std::fs::read(&path).unwrap();
    let entries = || {
        home.path()
            .read_dir()
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>()
    };
    assert_eq!(entries(), std::slice::from_ref(&path));

    let output = sandbox_stats(&home)
        .arg("--format=json")
        .assert()
        .success()
        .stderr(predicate::str::is_empty());
    let json: serde_json::Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
    assert_eq!(json["ledger"]["headline"]["net_tokens"], 15);
    assert_eq!(json["summary"]["invocations"], 5);
    assert_eq!(json["summary"]["compressed_invocations"], 3);
    assert_eq!(json["summary"]["expansion_invocations"], 1);
    assert_eq!(json["summary"]["tokens_saved"], 206);

    sandbox_stats(&home)
        .arg("--verbose")
        .assert()
        .success()
        .stdout(predicate::str::contains("AVG TIME"));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(entries(), [path]);
}

#[test]
fn stats_rejects_a_locked_database_without_writes() {
    let home = tempfile::tempdir().unwrap();
    let conn = seed_ledger(&home);
    conn.execute_batch("PRAGMA journal_mode=DELETE;").unwrap();
    let path = home.path().join("analytics.db");
    let before = std::fs::read(&path).unwrap();
    // A separate file read in this process can release SQLite's POSIX lock.
    conn.execute_batch("BEGIN EXCLUSIVE;").unwrap();
    assert_read_error(&home);
    conn.execute_batch("ROLLBACK;").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(!home.path().join("analytics.db-journal").exists());
}

fn assert_read_error(home: &tempfile::TempDir) {
    let output = sandbox_stats(home)
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty());
    let stderr = std::str::from_utf8(&output.get_output().stderr).unwrap();
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(
        stderr.contains("Cannot read analytics database"),
        "{stderr}"
    );
}

// ============================================================================
// Helper: build an isolated `skim stats` command
// ============================================================================

/// Create a `skim stats` command with an isolated analytics database.
///
/// Uses `common::skim()` (analytics OFF, NO_COLOR=1) and adds `SKIM_ANALYTICS_DB`
/// pointing at the temp file so the stats subcommand reads from the isolated DB.
fn skim_stats_cmd(db_file: &NamedTempFile) -> assert_cmd::Command {
    let mut cmd = common::skim();
    cmd.arg("stats")
        .env("SKIM_ANALYTICS_DB", db_file.path().as_os_str())
        .env("SKIM_CACHE_DIR", db_file.path().parent().unwrap());
    cmd
}

// ============================================================================
// Help
// ============================================================================

#[test]
fn test_stats_help() {
    let db = NamedTempFile::new().unwrap();
    skim_stats_cmd(&db)
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("stats"))
        .stdout(predicate::str::contains("--since"))
        .stdout(predicate::str::contains("--format"))
        .stdout(predicate::str::contains("--verbose"))
        .stdout(predicate::str::contains("--clear"))
        .stdout(predicate::str::contains("--ledger"))
        .stdout(predicate::str::contains("The dashboard is the default."))
        .stdout(predicate::str::contains(
            "No text view shows a total over them.",
        ))
        .stdout(predicate::str::contains("saved").not())
        .stdout(predicate::str::contains(
            "Do not use with --since, --detail, --format or --ledger.",
        ));
}

#[test]
fn stats_rejects_unknown_flags_formats_and_positional_args() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        &["--bogus"][..],
        &["--format", "xml"],
        &["--format=xml"],
        &["--format", "--verbose"],
        &["--since"],
        &["--since=invalid"],
        &["--detail=bogus"],
        &["--ledger=x"],
        &["--", "--help"],
        &["--", "--session-id=after-separator"],
        &["--", "--session-id", "after-separator"],
        &["project"],
    ] {
        sandbox_stats(&home)
            .args(args)
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains("Usage: skim stats"));
    }
}

#[test]
fn stats_accepts_global_flags_and_keeps_the_cost_notice() {
    let home = tempfile::tempdir().unwrap();
    for args in [
        &["--session-id", "test-run"][..],
        &["--session-id=test-run"],
    ] {
        sandbox_stats(&home)
            .args(args)
            .args(["--debug", "--disable-analytics", "--cost", "--"])
            .assert()
            .success()
            .stdout(predicate::str::contains("No analytics data found"))
            .stderr(predicate::str::contains("--cost is deprecated"));
    }
}

// ============================================================================
// Empty database — graceful message
// ============================================================================

#[test]
fn test_stats_empty_db() {
    let db = NamedTempFile::new().unwrap();
    skim_stats_cmd(&db)
        .assert()
        .success()
        .stdout(predicate::str::contains("No analytics data found"));
}

#[test]
fn stats_on_a_zero_byte_database_file() {
    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("analytics.db");
    std::fs::File::create(&db).unwrap();

    sandbox_stats(&home)
        .assert()
        .success()
        .stderr(predicate::str::is_empty())
        .stdout(predicate::eq(EMPTY_DASHBOARD));
    assert_eq!(db.metadata().unwrap().len(), 0);
    assert_eq!(home.path().read_dir().unwrap().count(), 1);
}

#[test]
fn stats_does_not_create_a_missing_database_or_cache_folder() {
    let home = tempfile::tempdir().unwrap();
    let cache = home.path().join("missing-cache");
    let db = home.path().join("missing-db").join("analytics.db");

    for override_path in [None, Some(db.as_path())] {
        let mut cmd = sandbox_stats(&home);
        cmd.env("SKIM_CACHE_DIR", &cache)
            .env_remove("SKIM_ANALYTICS_DB");
        if let Some(path) = override_path {
            cmd.env("SKIM_ANALYTICS_DB", path);
        }
        cmd.assert()
            .success()
            .stdout(predicate::eq(EMPTY_DASHBOARD));
        assert!(!cache.exists());
        assert!(!db.parent().unwrap().exists());
    }
}

#[test]
fn stats_leaves_a_closed_wal_database_unchanged() {
    let home = tempfile::tempdir().unwrap();
    let db = home.path().join("analytics.db");
    drop(seed_ledger(&home));
    let before = std::fs::read(&db).unwrap();
    assert_eq!(&before[18..20], &[2, 2], "fixture must use WAL");
    assert!(!home.path().join("analytics.db-shm").exists());
    assert!(!home.path().join("analytics.db-wal").exists());

    for flags in READ_VIEWS {
        let stdout = stats_stdout(&home, flags);
        if flags == ["--ledger"] {
            assert!(
                stdout.contains("\n  File reads: 17 not sent (20 left out, 3 added); rows: 2 "),
                "{stdout}"
            );
        }
        assert_eq!(std::fs::read(&db).unwrap(), before, "{flags:?}");
        assert!(!home.path().join("analytics.db-shm").exists(), "{flags:?}");
        assert!(!home.path().join("analytics.db-wal").exists(), "{flags:?}");
        assert_eq!(home.path().read_dir().unwrap().count(), 1, "{flags:?}");
    }
}

#[test]
fn stats_rejects_shm_without_wal_without_writes() {
    let home = tempfile::tempdir().unwrap();
    drop(seed_ledger(&home));
    let files = ["analytics.db", "analytics.db-shm"].map(|name| home.path().join(name));
    assert!(!home.path().join("analytics.db-wal").exists());
    std::fs::write(&files[1], [0; 32 * 1024]).unwrap();
    let before = files.each_ref().map(|path| std::fs::read(path).unwrap());

    assert_read_error(&home);

    assert_eq!(
        files.each_ref().map(|path| std::fs::read(path).unwrap()),
        before
    );
    assert_eq!(home.path().read_dir().unwrap().count(), files.len());
}

#[test]
fn stats_leaves_wal_without_shm_unchanged() {
    let source = tempfile::tempdir().unwrap();
    let writer = seed_ledger(&source);
    writer
        .execute_batch(
            "PRAGMA wal_checkpoint(TRUNCATE);
             INSERT INTO token_savings (timestamp, command_type, original_cmd, raw_tokens,
                 compressed_tokens, savings_pct, duration_ms, project_path)
             VALUES (1, 'git', 'skim git log', 30, 10, 0, 0, '.'),
                    (2, 'git', 'skim git status', 10, 15, 0, 0, '.');",
        )
        .unwrap();
    let home = tempfile::tempdir().unwrap();
    let files = ["analytics.db", "analytics.db-wal"];
    let before = files.map(|name| {
        let bytes = std::fs::read(source.path().join(name)).unwrap();
        std::fs::write(home.path().join(name), &bytes).unwrap();
        bytes
    });
    assert_eq!(&before[0][18..20], &[2, 2], "fixture must use WAL");
    assert!(before[1].len() > 32, "fixture must have WAL frames");

    for flags in READ_VIEWS {
        let output = sandbox_stats(&home)
            .args(flags)
            .assert()
            .success()
            .stderr(predicate::str::is_empty());
        if flags.is_empty() {
            output.stdout(predicate::eq(EMPTY_DASHBOARD));
        } else if flags == ["--ledger"] {
            output.stdout(predicate::str::contains("\n  Commands: no rows\n"));
        }
        for (name, bytes) in files.into_iter().zip(&before) {
            assert_eq!(
                &std::fs::read(home.path().join(name)).unwrap(),
                bytes,
                "{flags:?}"
            );
        }
        assert_eq!(
            home.path().read_dir().unwrap().count(),
            files.len(),
            "{flags:?}"
        );
    }
}

// ============================================================================
// JSON format — empty database should produce valid JSON
// ============================================================================

#[test]
fn test_stats_json_format() {
    let home = tempfile::tempdir().unwrap();
    let output = sandbox_stats(&home)
        .args(["--format", "json"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "skim stats --format json should exit 0"
    );

    let stdout = String::from_utf8(output.stdout).unwrap();
    let json: serde_json::Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("Expected valid JSON, got parse error: {e}\nstdout: {stdout}"));

    // Verify expected top-level keys exist
    assert!(
        json.get("summary").is_some(),
        "JSON should contain 'summary' key"
    );
    assert!(
        json.get("daily").is_some(),
        "JSON should contain 'daily' key"
    );
    assert!(
        json.get("by_command").is_some(),
        "JSON should contain 'by_command' key"
    );
    assert!(
        json.get("by_language").is_some(),
        "JSON should contain 'by_language' key"
    );
    assert!(
        json.get("by_mode").is_some(),
        "JSON should contain 'by_mode' key"
    );
    assert!(
        json.get("tier_distribution").is_some(),
        "JSON should contain 'tier_distribution' key"
    );
    assert!(
        json.get("by_original_cmd").is_none(),
        "JSON must omit original command strings"
    );
}

// ============================================================================
// Clear — should succeed on empty or populated database
// ============================================================================

#[test]
fn test_stats_clear() {
    let db = NamedTempFile::new().unwrap();
    skim_stats_cmd(&db)
        .arg("--clear")
        .assert()
        .success()
        .stdout(predicate::str::contains("Analytics data cleared"));
}

#[test]
fn stats_rejects_clear_with_filter_flags_without_writes() {
    let home = tempfile::tempdir().unwrap();
    drop(seed_ledger(&home));
    let path = home.path().join("analytics.db");
    let before = std::fs::read(&path).unwrap();

    for filter in [
        &["--since", "7d"][..],
        &["--since=7d"],
        &["--detail", "session"],
        &["--detail=session"],
        &["--format", "json"],
        &["--format=json"],
        &["--ledger"],
    ] {
        for args in [
            [&["--clear"][..], filter].concat(),
            [filter, &["--clear"]].concat(),
        ] {
            sandbox_stats(&home)
                .args(&args)
                .assert()
                .code(1)
                .stdout(predicate::str::is_empty())
                .stderr(predicate::str::contains(
                    "Usage: skim stats [--since <duration>] [--format json] [--detail <command|project|session>] [--ledger] [--verbose] [--clear]",
                ));
            assert_eq!(std::fs::read(&path).unwrap(), before, "{args:?}");
        }
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM token_savings", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 5);
}

#[test]
fn stats_clear_accepts_global_flags() {
    let home = tempfile::tempdir().unwrap();
    let conn = seed_ledger(&home);

    sandbox_stats(&home)
        .args([
            "--clear",
            "--debug",
            "--disable-analytics",
            "--session-id=test-run",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("Analytics data cleared"));

    let rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM token_savings", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn stats_preserves_recent_and_old_expansion_rows() {
    let home = tempfile::tempdir().unwrap();
    sandbox_stats(&home).arg("--clear").assert().success();
    let path = home.path().join("analytics.db");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "INSERT INTO token_savings
           (timestamp, command_type, original_cmd, raw_tokens, compressed_tokens,
            savings_pct, duration_ms, project_path)
         VALUES (unixepoch(), 'file', 'skim recent.ts', 10, 15, 0, 0, '/p'),
                (1704067200, 'file', 'skim old.ts', 20, 30, 0, 0, '/p');",
        )
        .unwrap();
    let before = std::fs::read(&path).unwrap();

    for flags in READ_VIEWS {
        let stdout = stats_stdout(&home, flags);
        assert_eq!(std::fs::read(&path).unwrap(), before, "{flags:?}");
        assert_eq!(home.path().read_dir().unwrap().count(), 1, "{flags:?}");
        if flags == ["--ledger"] {
            assert!(
                stdout.contains(
                    "  File reads: -15 not sent (0 left out, 15 added); rows: 2 (2 expansions"
                ),
                "{stdout}"
            );
        }
    }
}

// ============================================================================
// Cost estimate — always present in JSON output
// ============================================================================

#[test]
fn test_stats_json_always_includes_cost_estimate() {
    let home = tempfile::tempdir().unwrap();
    let output = sandbox_stats(&home)
        .args(["--format", "json"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "skim stats --format json should exit 0"
    );

    let stdout = String::from_utf8(output.stdout).unwrap();
    let json: serde_json::Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("Expected valid JSON, got parse error: {e}\nstdout: {stdout}"));

    // cost_estimate is always included in JSON output (no flag required)
    let cost = json.get("cost_estimate");
    assert!(
        cost.is_some(),
        "JSON should always contain 'cost_estimate' key"
    );

    let cost = cost.unwrap();
    assert!(
        cost.get("tier").is_some(),
        "cost_estimate should contain 'tier' key"
    );
    assert!(
        cost.get("input_cost_per_mtok").is_some(),
        "cost_estimate should contain 'input_cost_per_mtok' key"
    );
    assert!(
        cost.get("estimated_savings_usd").is_some(),
        "cost_estimate should contain 'estimated_savings_usd' key"
    );
    assert!(
        cost.get("tokens_saved").is_some(),
        "cost_estimate should contain 'tokens_saved' key"
    );
}

// ============================================================================
// --verbose: Parse Quality section
// ============================================================================

#[test]
fn test_stats_verbose_shows_parse_quality() {
    let db = NamedTempFile::new().unwrap();

    // Run skim on a real source file with analytics ENABLED so the DB contains
    // at least one record.  `--show-stats` is required to populate token counts;
    // without it `ProcessResult::original_tokens` is None and no record is saved.
    // Use common::skim_with_analytics() to enable recording into the isolated DB.
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/typescript/simple.ts")
        .canonicalize()
        .expect("fixture must exist");
    common::skim_with_analytics(db.path())
        .arg(fixture.as_os_str())
        .arg("--show-stats")
        .assert()
        .success();

    // Analytics recording is fire-and-forget on a background thread; give it a
    // brief moment to flush before querying stats.
    std::thread::sleep(std::time::Duration::from_millis(200));

    // `skim stats --verbose` should show the "Parse Quality" section when data
    // is present.
    skim_stats_cmd(&db)
        .arg("--verbose")
        .assert()
        .success()
        .stdout(predicate::str::contains("Parse Quality"));
}
