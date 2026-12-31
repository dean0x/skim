//! The three sources of `skim stats`: commands, views after a run, file reads.
//!
//! Each test writes made-up rows with SQL and reads the output of the binary.

use rusqlite::Connection;
use serde_json::Value;
use tempfile::TempDir;

mod common;

const COMMANDS: &str = "Commands";
const AFTER_RUN: &str = "Views after a run";
const FILE_READS: &str = "File reads";
const OTHER_ROWS: &str = "  Rows without the second number";

const CLAUDE_CODE: Option<&str> = Some("claude-code");

/// One stored row. `chars` holds the characters of the raw text and of the view.
struct Row {
    kind: &'static str,
    run: Option<&'static str>,
    caller: Option<&'static str>,
    tokens: (i64, i64),
    chars: Option<(i64, i64)>,
    window: Option<i64>,
    /// Seconds before now.
    age: i64,
}

/// A short output of Claude Code: the agent would get all of it.
fn row(kind: &'static str, run: &'static str, tokens: (i64, i64)) -> Row {
    Row {
        kind,
        run: Some(run),
        caller: CLAUDE_CODE,
        tokens,
        chars: Some((100, 50)),
        window: None,
        age: 0,
    }
}

struct Case {
    home: TempDir,
    db: Connection,
}

impl Case {
    fn new(rows: &[Row]) -> Self {
        let home = TempDir::new().unwrap();
        // The only stats run that writes. It makes the tables and the marks.
        let mut clear = common::skim_sandboxed(home.path());
        clear.args(["stats", "--clear"]).assert().success();
        let db = Connection::open(home.path().join(".cache/skim/analytics.db")).unwrap();
        let case = Self { home, db };
        for row in rows {
            case.insert(row);
        }
        case
    }

    fn insert(&self, row: &Row) {
        self.db
            .execute(
                "INSERT INTO token_savings
                   (timestamp, command_type, original_cmd, raw_tokens, compressed_tokens,
                    savings_pct, duration_ms, project_path, session_id, mode, raw_basis,
                    window_raw_tokens, run_id, caller, raw_chars, view_chars)
                 VALUES (unixepoch() - ?1, ?2, '', ?3, ?4, 0, 0, '/work/code', 's1',
                    ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                rusqlite::params![
                    row.age,
                    row.kind,
                    row.tokens.0,
                    row.tokens.1,
                    (row.kind == "file").then_some("structure"),
                    row.window.map(|_| "window"),
                    row.window,
                    row.run,
                    row.caller,
                    row.chars.map(|chars| chars.0),
                    row.chars.map(|chars| chars.1),
                ],
            )
            .unwrap();
    }

    fn set_mark(&self, key: &str, value: i64) {
        self.db
            .execute(
                "INSERT OR REPLACE INTO analytics_meta (key, value) VALUES (?1, ?2)",
                rusqlite::params![key, value],
            )
            .unwrap();
    }

    fn stats(&self, args: &[&str]) -> String {
        let mut cmd = common::skim_sandboxed(self.home.path());
        let result = cmd.arg("stats").args(args).assert().success();
        assert!(result.get_output().stderr.is_empty(), "{args:?}");
        String::from_utf8(result.get_output().stdout.clone()).unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        serde_json::from_str(&self.stats(&[&["--format=json"], args].concat())).unwrap()
    }
}

/// The words after a source name, in the table of the summary.
fn numbers(text: &str, source: &str) -> Vec<String> {
    let table = text.split_once(OTHER_ROWS).map_or(text, |(table, _)| table);
    cells(table, source).unwrap_or_else(|| panic!("no line for {source}:\n{text}"))
}

/// The words after a source name, in the list of the rows without the second number.
fn other_rows(text: &str, source: &str) -> Option<Vec<String>> {
    cells(text.split_once(OTHER_ROWS)?.1, source)
}

fn cells(text: &str, source: &str) -> Option<Vec<String>> {
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix(&format!("  {source}  ")))?;
    Some(line.split_ascii_whitespace().map(str::to_owned).collect())
}

/// One run of each source, with sums that no line may show.
fn three_sources() -> [Row; 3] {
    [
        row("build", "b", (1_007, 0)),
        row("after-run", "a", (20_050, 0)),
        row("file", "f", (300_600, 0)),
    ]
}

#[test]
fn the_dashboard_shows_each_source_with_two_numbers() {
    let case = Case::new(&[
        // Another caller: the full text is what the agent would get.
        Row {
            caller: None,
            ..row("git", "g", (900, 100))
        },
        row("build", "b", (500, 100)),
        // 60,000 characters: the agent would get a preview of 2,000, or 100 tokens.
        Row {
            chars: Some((60_000, 50)),
            ..row("after-run", "a", (3_000, 40))
        },
        // A read of a window: the full text is the whole file.
        Row {
            window: Some(70),
            ..row("file", "f", (5_000, 60))
        },
    ]);

    let text = case.stats(&[]);

    assert_eq!(numbers(&text, COMMANDS), ["2", "1,200", "1,200"], "{text}");
    assert_eq!(numbers(&text, AFTER_RUN), ["1", "2,960", "60"], "{text}");
    assert_eq!(numbers(&text, FILE_READS), ["1", "4,940", "10"], "{text}");
    assert!(!text.contains(OTHER_ROWS), "{text}");
    assert_eq!(
        text.matches("Claude Code; its Read tool has another limit.")
            .count(),
        1,
        "{text}"
    );
    assert!(
        text.contains("  For another caller, there is no limit.\n"),
        "{text}"
    );
}

#[test]
fn a_text_above_30000_characters_counts_as_its_preview() {
    let case = Case::new(&[
        Row {
            chars: Some((30_000, 30_000)),
            ..row("build", "at", (30_000, 10_000))
        },
        // The raw text is above the limit: 60,002 * 2,000 / 30,001 = 4,000 tokens.
        Row {
            chars: Some((30_001, 30_000)),
            ..row("file", "raw", (60_002, 1_000))
        },
        // Both texts are above the limit: 4,000 and 2,000 tokens.
        Row {
            chars: Some((30_001, 30_001)),
            ..row("after-run", "view", (60_002, 30_001))
        },
    ]);

    let text = case.stats(&[]);

    assert_eq!(numbers(&text, COMMANDS)[2], "20,000", "{text}");
    assert_eq!(numbers(&text, FILE_READS)[2], "3,000", "{text}");
    assert_eq!(numbers(&text, AFTER_RUN)[2], "2,000", "{text}");
}

#[test]
fn the_files_of_one_run_share_one_preview() {
    let file = |run| Row {
        chars: Some((20_000, 100)),
        ..row("file", run, (4_000, 10))
    };
    // 40,000 characters together: 8,000 * 2,000 / 40,000 = 400 tokens.
    let one_run = Case::new(&[file("one"), file("one")]).stats(&[]);
    assert_eq!(
        numbers(&one_run, FILE_READS),
        ["1", "7,980", "380"],
        "{one_run}"
    );

    let two_runs = Case::new(&[file("one"), file("two")]).stats(&[]);
    assert_eq!(
        numbers(&two_runs, FILE_READS),
        ["2", "7,980", "7,980"],
        "{two_runs}"
    );
}

#[test]
fn a_run_of_another_caller_compares_with_the_full_text_at_each_size() {
    for chars in [Some((100, 50)), Some((90_000, 40_000)), None] {
        let text = Case::new(&[Row {
            caller: None,
            chars,
            ..row("build", "b", (9_000, 4_000))
        }])
        .stats(&[]);
        assert_eq!(
            numbers(&text, COMMANDS),
            ["1", "5,000", "5,000"],
            "{chars:?}: {text}"
        );
    }
}

#[test]
fn a_source_that_gave_more_text_shows_a_negative_number() {
    let case = Case::new(&[
        row("build", "b", (100, 1_350)),
        // Not sent against the full text, but more than the preview of 100 tokens.
        Row {
            chars: Some((60_000, 29_000)),
            ..row("file", "f", (3_000, 2_000_100))
        },
    ]);

    let text = case.stats(&[]);
    assert_eq!(
        numbers(&text, COMMANDS),
        ["1", "-1,250", "-1,250"],
        "{text}"
    );
    assert_eq!(
        numbers(&text, FILE_READS),
        ["1", "-1,997,100", "-2,000,000"],
        "{text}"
    );
    let cost = text.split_once("── Cost Estimates").unwrap().1;
    assert!(cost.contains("-$6.00"), "{cost}");
    assert!(!cost.contains(" $6.00"), "{cost}");

    let ledger = case.stats(&["--ledger"]);
    assert!(ledger.contains("  Commands: -1,250 not sent"), "{ledger}");
}

#[test]
fn no_text_view_shows_a_total_over_the_sources() {
    let case = Case::new(&three_sources());
    for args in [
        &[][..],
        &["--ledger"],
        &["--verbose"],
        &["--detail=command"],
        &["--detail=project"],
        &["--detail=session"],
    ] {
        let text = case.stats(args);
        for total in ["321,657", "321657", "321.7K", "$0.32", "$0.96"] {
            assert!(!text.contains(total), "{args:?} shows {total}:\n{text}");
        }
        for one in ["1,007", "20,050", "300,600"] {
            assert!(text.contains(one), "{args:?} hides {one}:\n{text}");
        }
    }
    let project = case.stats(&["--detail=project"]);
    assert!(
        project.contains(
            "  work/code: commands 1,007 not sent; views after a run 20,050 not sent; file reads 300,600 not sent\n"
        ),
        "{project}"
    );
}

#[test]
fn the_cost_section_has_one_amount_for_each_source() {
    let case = Case::new(&[
        row("build", "b", (1_000_000, 0)),
        row("after-run", "a", (2_000_000, 0)),
    ]);
    let text = case.stats(&[]);
    let cost = text.split_once("── Cost Estimates").unwrap().1;
    let standard = cost.lines().find(|line| line.contains("Standard")).unwrap();
    let amounts: Vec<_> = standard.split_ascii_whitespace().rev().take(3).collect();
    // No measured run of a source is not an amount of zero.
    assert_eq!(amounts, ["-", "$6.00", "$3.00"], "{cost}");
}

#[test]
fn an_amount_that_rounds_to_zero_has_no_sign() {
    let text = Case::new(&[row("build", "b", (100, 130))]).stats(&[]);
    let cost = text.split_once("── Cost Estimates").unwrap().1;
    assert!(cost.contains(" $0.00"), "{cost}");
    assert!(!cost.contains("-$0.00"), "{cost}");
}

#[test]
fn each_table_with_a_saved_column_names_the_text_of_its_comparison() {
    let text = Case::new(&three_sources()).stats(&[]);
    let lines: Vec<_> = text.lines().collect();
    let tables: Vec<_> = (0..lines.len())
        .filter(|&n| lines[n].contains(" SAVED "))
        .collect();
    assert!(tables.len() >= 2, "{text}");
    for n in tables {
        assert_eq!(
            lines[n - 2..n],
            ["  Compared with the full text:", ""],
            "{text}"
        );
    }
}

#[test]
fn no_text_view_calls_the_numbers_saved() {
    let case = Case::new(&three_sources());
    let empty = Case::new(&[]);
    for args in [
        &[][..],
        &["--ledger"],
        &["--verbose"],
        &["--detail=session"],
    ] {
        for text in [case.stats(args), empty.stats(args)] {
            for line in text.lines() {
                // The tables of the dashboard keep their columns.
                if !line.contains("REDUCTION") {
                    let lower = line.to_lowercase();
                    assert!(!lower.contains("saved"), "{args:?}: {line}");
                    assert!(!lower.contains("saving"), "{args:?}: {line}");
                }
            }
        }
    }
}

#[test]
fn rows_without_the_new_facts_have_their_own_lines() {
    let old = |kind, tokens| Row {
        run: None,
        caller: None,
        chars: None,
        ..row(kind, "", tokens)
    };
    let case = Case::new(&[
        old("git", (4_000, 1_000)),
        old("git", (10, 20)),
        old("file", (700, 100)),
        row("file", "f", (90, 10)),
        // Claude Code, but nobody counted the characters: bytes on both sides.
        Row {
            chars: None,
            ..row("fileops", "s", (5_000_000, 5_000_000))
        },
        // One unknown part makes the size of the whole run unknown.
        row("file", "part", (50, 20)),
        Row {
            chars: None,
            ..row("file", "part", (50, 20))
        },
    ]);

    let text = case.stats(&[]);

    assert_eq!(numbers(&text, COMMANDS), ["0", "-", "-"], "{text}");
    assert_eq!(numbers(&text, FILE_READS), ["1", "80", "80"], "{text}");
    assert_eq!(
        other_rows(&text, COMMANDS).unwrap(),
        ["3", "2,990"],
        "{text}"
    );
    assert_eq!(
        other_rows(&text, FILE_READS).unwrap(),
        ["3", "660"],
        "{text}"
    );
    assert_eq!(other_rows(&text, AFTER_RUN), None, "{text}");
    assert!(!text.contains("5,000,000"), "{text}");
    assert!(!text.contains("5.0M"), "{text}");
}

#[test]
fn a_run_with_two_sources_has_no_second_number() {
    let case = Case::new(&[
        row("file", "mixed", (90, 10)),
        row("git", "mixed", (50, 10)),
    ]);
    let text = case.stats(&[]);
    assert_eq!(numbers(&text, COMMANDS)[0], "0", "{text}");
    assert_eq!(numbers(&text, FILE_READS)[0], "0", "{text}");
    assert_eq!(other_rows(&text, COMMANDS).unwrap(), ["1", "40"], "{text}");
    assert_eq!(
        other_rows(&text, FILE_READS).unwrap(),
        ["1", "80"],
        "{text}"
    );
}

#[test]
fn a_period_never_cuts_a_run() {
    let day = 24 * 60 * 60;
    let part = |run, age| Row {
        chars: Some((20_000, 100)),
        age,
        ..row("file", run, (4_000, 10))
    };
    let case = Case::new(&[
        part("cut", 7 * day + 60),
        part("cut", 7 * day - 60),
        part("before", 8 * day),
    ]);
    let text = case.stats(&["--since=7d"]);
    assert_eq!(numbers(&text, FILE_READS), ["1", "7,980", "380"], "{text}");
}

#[test]
fn stats_reads_a_database_without_the_new_facts() {
    for (state, sql) in [
        (
            "no column",
            "ALTER TABLE token_savings DROP COLUMN run_id;
             ALTER TABLE token_savings DROP COLUMN caller;
             ALTER TABLE token_savings DROP COLUMN raw_chars;
             ALTER TABLE token_savings DROP COLUMN view_chars;
             DELETE FROM analytics_meta;",
        ),
        // Without the caller nothing tells which limit a run had.
        (
            "no caller column",
            "ALTER TABLE token_savings DROP COLUMN caller;
             DELETE FROM analytics_meta;",
        ),
        (
            "no table for the marks",
            "ALTER TABLE token_savings DROP COLUMN run_id;
             DROP TABLE analytics_meta;",
        ),
        (
            "a foreign column with the same name",
            "ALTER TABLE token_savings DROP COLUMN raw_chars;
             ALTER TABLE token_savings ADD COLUMN raw_chars TEXT;
             DELETE FROM analytics_meta;",
        ),
    ] {
        let case = Case::new(&three_sources());
        case.db.execute_batch(sql).unwrap();
        let text = case.stats(&[]);
        assert_eq!(numbers(&text, COMMANDS), ["0", "-", "-"], "{state}: {text}");
        assert_eq!(
            other_rows(&text, FILE_READS).unwrap(),
            ["1", "300,600"],
            "{state}: {text}"
        );
        assert!(!text.contains("on, with skim"), "{state}: {text}");
        let json = case.json(&[]);
        assert_eq!(json["sources"]["commands"]["runs"], 0, "{state}");
        assert_eq!(json["sources"].get("counted_from"), None, "{state}");
        case.stats(&["--verbose"]);
        case.db
            .execute_batch(
                "UPDATE token_savings SET timestamp = timestamp - 8 * 24 * 60 * 60
                 WHERE command_type = 'after-run'",
            )
            .unwrap();
        let recent = case.stats(&["--since=7d"]);
        assert_eq!(other_rows(&recent, AFTER_RUN), None, "{state}: {recent}");
        assert_eq!(
            other_rows(&recent, FILE_READS).unwrap(),
            ["1", "300,600"],
            "{state}: {recent}"
        );
    }
}

#[test]
fn the_report_names_the_version_and_the_date_of_the_new_count() {
    let case = Case::new(&three_sources());
    case.set_mark("agent_text_opened_at", 1_798_675_200); // 2026-12-31
    case.set_mark("agent_text_opened_version", 3_020_001);
    let line =
        |date| format!("  Both numbers are true from {date} (UTC) on, with skim 3.20.1 or later.");
    let text = case.stats(&[]);
    assert!(text.lines().any(|l| l == line("2026-12-31")), "{text}");
    assert_eq!(
        case.json(&[])["sources"]["counted_from"],
        serde_json::json!({"at": 1_798_675_200, "date": "2026-12-31", "skim_version": "3.20.1"})
    );

    // A rebuild of the table removed the first counts.
    case.set_mark("agent_text_reset_at", 1_801_353_600);
    let text = case.stats(&[]);
    assert!(text.lines().any(|l| l == line("2027-01-31")), "{text}");
}

#[test]
fn json_keeps_its_keys_and_adds_the_numbers_of_the_text() {
    let case = Case::new(&[
        row("git", "g", (1_900, 100)),
        Row {
            chars: Some((60_000, 50)),
            ..row("after-run", "a", (3_000, 140))
        },
        row("file", "f", (5_000, 60)),
        Row {
            run: None,
            ..row("file", "", (1_000, 100))
        },
    ]);
    let json = case.json(&[]);
    assert_eq!(json["version"], 1);
    for key in [
        "ledger",
        "counts",
        "guidance",
        "summary",
        "daily",
        "by_command",
        "by_language",
        "by_mode",
        "tier_distribution",
        "session_stats",
        "cost_estimate",
    ] {
        assert!(json.get(key).is_some(), "{key}");
    }
    assert_eq!(json.as_object().unwrap().len(), 13, "one new key");
    assert_eq!(json["summary"]["tokens_saved"], 10_500);
    assert_eq!(json["ledger"]["headline"]["net_tokens"], 10_500);

    let text = case.stats(&[]);
    let plain = |cell: &String| cell.replace(',', "").parse::<i64>().unwrap();
    for (name, key) in [
        (COMMANDS, "commands"),
        (AFTER_RUN, "after_run"),
        (FILE_READS, "file_reads"),
    ] {
        let source = &json["sources"][key];
        let shown: Vec<_> = numbers(&text, name).iter().map(plain).collect();
        assert_eq!(source["runs"], shown[0], "{name}");
        assert_eq!(source["not_sent_full_text"], shown[1], "{name}");
        assert_eq!(source["not_sent_agent_text"], shown[2], "{name}");
        let other = other_rows(&text, name).unwrap_or(vec!["0".into(), "0".into()]);
        let other: Vec<_> = other.iter().map(plain).collect();
        assert_eq!(source["other_rows"]["rows"], other[0], "{name}");
        assert_eq!(
            source["other_rows"]["not_sent_full_text"], other[1],
            "{name}"
        );
    }
    assert_eq!(json["sources"]["after_run"]["not_sent_agent_text"], -40);
}

#[test]
fn a_view_after_a_run_has_a_label_in_each_table() {
    let case = Case::new(&[row("after-run", "a", (3_000, 40))]);
    let text = case.stats(&["--verbose"]);
    assert!(!text.contains("Other"), "{text}");
    assert!(!text.contains("(other)"), "{text}");
    for (title, label) in [
        ("── By Category", "  After a run "),
        ("── By Command", "  view after a run "),
        ("By command:", "  after-run: "),
    ] {
        let section = text.split_once(title).unwrap().1;
        assert!(section.contains(label), "{title}: {text}");
    }
    // Such a view is never a passthrough, so it is not in that rate.
    let json = case.json(&[]);
    assert_eq!(json["ledger"]["headline"]["passthrough_eligible_rows"], 0);
}

#[test]
fn a_real_folder_read_of_claude_code_is_one_run_of_file_reads() {
    let case = Case::new(&[]);
    let folder = case.home.path().join("src");
    std::fs::create_dir(&folder).unwrap();
    for name in ["a.rs", "b.rs"] {
        let body = "    let value = 1;\n".repeat(20);
        std::fs::write(folder.join(name), format!("pub fn one() {{\n{body}}}\n")).unwrap();
    }
    common::skim_sandboxed(case.home.path())
        .env_remove("SKIM_DISABLE_ANALYTICS")
        .env("CLAUDE_CODE_CHILD_SESSION", "1")
        .arg(&folder)
        .assert()
        .success();

    let text = case.stats(&[]);
    let shown = numbers(&text, FILE_READS);
    assert_eq!(shown[0], "1", "{text}");
    assert_eq!(shown[1], shown[2], "{text}");
    assert!(text.contains("on, with skim"), "{text}");
}
