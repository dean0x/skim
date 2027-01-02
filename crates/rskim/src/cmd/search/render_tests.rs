//! Tests for the output grammar: the labelled view, the word view, `-l` and
//! `-c`, the escapes, the notes of each bound, and the JSON envelope.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use super::*;
use crate::cmd::search::args::MAX_LIMIT;
use crate::cmd::search::rank::FilePrior;
use crate::cmd::search::roles::{BestDeclaration, Holder, RoleCounts};
use crate::cmd::search::scan::{CapsHit, ContextLine, Cost, DefinitionMode, ParseStats};
use crate::cmd::search::universe::LeftOutCounts;

// ============================================================================
// Helpers
// ============================================================================

fn record(line: u32, role: Role, holder: Option<&str>, text: &str) -> Record {
    Record {
        line,
        column: 1,
        role,
        holder: holder.map(|name| Holder {
            name: name.to_owned(),
            first_line: line,
            last_line: line,
            heading_last_line: None,
        }),
        def_lines: None,
        def_macro: None,
        call_def: None,
        call_shapes: Default::default(),
        text: text.to_owned(),
        truncated_bytes: 0,
        distinct_words: 1,
    }
}

fn definition(line: u32, first: u32, last: u32, name: &str, text: &str) -> Record {
    Record {
        def_lines: Some((first, last)),
        ..record(line, Role::Def, Some(name), text)
    }
}

/// A matched file whose counts come from its records.
fn file(path: impl Into<PathBuf>, prior: FilePrior, records: Vec<Record>) -> FileScan {
    let mut roles = RoleCounts::default();
    let (mut defs, mut rest) = (Vec::new(), Vec::new());
    for record in records {
        roles.add(record.role);
        if record.role == Role::Def {
            defs.push(record);
        } else {
            rest.push(record);
        }
    }
    FileScan {
        lines: (defs.len() + rest.len()) as u32,
        roles,
        assigned_calls: rest.iter().filter(|r| r.call_def.is_some()).count() as u32,
        defs,
        records: rest,
        ..FileScan::fixture(path, prior)
    }
}

fn scan_of(mut files: Vec<FileScan>) -> ScanOutput {
    files.sort_by(|a, b| a.path.cmp(&b.path));
    ScanOutput {
        link_only: Vec::new(),
        counted_words: false,
        counted_unread_blocks: false,
        budget_definitions: Default::default(),
        files,
        searched_files: 364,
        left_out: LeftOutCounts::default(),
        cost: Cost::default(),
        parse: ParseStats::default(),
        caps: CapsHit::default(),
        context_hidden: 0,
    }
}

fn file_named_mut<'a>(scan: &'a mut ScanOutput, path: &str) -> &'a mut FileScan {
    scan.files
        .iter_mut()
        .find(|file| file.path == Path::new(path))
        .expect("fixture file exists")
}

fn pattern(text: &str) -> QueryInfo {
    QueryInfo {
        text: text.to_owned(),
        words: Vec::new(),
        mode: MatchMode::Literal,
        ignore_case: false,
    }
}

fn words(list: &[&str]) -> QueryInfo {
    QueryInfo {
        text: list.join(" "),
        words: list.iter().map(|w| (*w).to_owned()).collect(),
        mode: MatchMode::Words,
        ignore_case: false,
    }
}

fn render_with(query: &QueryInfo, scan: &ScanOutput, layout: Layout, format: Format) -> Rendered {
    render(
        &Report {
            query,
            scan,
            layout,
            duration_ms: 21,
        },
        format,
    )
}

fn text(query: &QueryInfo, scan: &ScanOutput) -> String {
    render_with(query, scan, Layout::default(), Format::Text).stdout
}

fn lines(output: &str) -> Vec<&str> {
    output.lines().collect()
}

#[test]
fn printed_bodies_remove_calls_before_packing_but_keep_the_counts() {
    let q = pattern("north_lamp");
    let records = std::iter::once(definition(1, 1, 10, "north_lamp", "fn north_lamp() {"))
        .chain((2..=35).map(|line| Record {
            call_def: Some(1),
            ..record(line, Role::Call, None, "north_lamp();")
        }))
        .collect();
    let a = file("a.rs", FilePrior::Source, records);
    let b = file(
        "b.rs",
        FilePrior::Source,
        vec![definition(1, 1, 1, "north_lamp", "fn north_lamp() {}")],
    );
    let scan = scan_of(vec![a, b]);
    let report = Report {
        query: &q,
        scan: &scan,
        layout: Layout::default(),
        duration_ms: 0,
    };
    let printed = DefinitionSite {
        path: "a.rs".into(),
        name: "north_lamp".into(),
        first_line: 1,
        last_line: 10,
        word_count: 1,
        name_words: 1,
        name_count: 1,
        comment_answer: false,
        doc_words: Vec::new(),
        doc_limited: false,
        body: Ok(super::super::scan::WholeDefText::fixture(
            "fn north_lamp() {}\n",
        )),
        match_lines: Vec::new(),
    };
    let view = usual_view(&report, &[&printed]);
    assert!(!view.text().contains("def a.rs:1-10:"));
    assert!(view.text().contains("calls: 34 lines in 1 file"));
    assert!(
        view.text().contains("a.rs (def 1): 11,12,13"),
        "{}",
        view.text()
    );
    assert_eq!(view.records(view.len()), 26);
    assert!(total_line(&report, None).contains("36 lines in 2 files, all listed or counted"));
}

fn call_file(path: &str, prior: FilePrior, numbers: &[u32]) -> FileScan {
    let records = numbers
        .iter()
        .map(|n| record(*n, Role::Call, Some("run"), &format!("call{n}()")))
        .collect();
    file(path, prior, records)
}

/// Two assigned call lines, one other call line, and one reference.
fn assigned_file() -> FileScan {
    file(
        "a.rs",
        FilePrior::Source,
        vec![
            definition(12, 10, 15, "dup", "fn dup("),
            Record {
                call_def: Some(12),
                ..record(20, Role::Call, Some("run"), "  self.dup();")
            },
            record(21, Role::Call, Some("run"), "  other.dup();"),
            Record {
                call_def: Some(12),
                ..record(22, Role::Call, Some("run"), "  self.dup(); self.dup();")
            },
            record(23, Role::Ref, Some("run"), "  let f = dup;"),
        ],
    )
}

fn assignment_scan() -> ScanOutput {
    scan_of(vec![
        assigned_file(),
        file(
            "b.rs",
            FilePrior::Source,
            vec![definition(1, 1, 1, "dup", "fn dup() {}")],
        ),
    ])
}

// ============================================================================
// Definition text
// ============================================================================

fn scan_definition(source: &str) -> ScanOutput {
    scan_fixture(source, &["needle", "--def"], DefinitionMode::Unique).1
}

fn scan_fixture(
    source: &str,
    args: &[&str],
    definition_mode: DefinitionMode,
) -> (QueryInfo, ScanOutput) {
    scan_tree(&[("a.rs", source)], args, definition_mode)
}

/// A real scan of a small tree, so that each file of a word list has the data
/// of both word rules.
fn scan_tree(
    files: &[(&str, &str)],
    args: &[&str],
    definition_mode: DefinitionMode,
) -> (QueryInfo, ScanOutput) {
    scan_tree_with(files, args, definition_mode, Limits::default())
}

fn scan_tree_with(
    files: &[(&str, &str)],
    args: &[&str],
    definition_mode: DefinitionMode,
    limits: Limits,
) -> (QueryInfo, ScanOutput) {
    use crate::cmd::search::{args, build_query, scan, universe};

    let dir = tempfile::tempdir().unwrap();
    for (path, source) in files {
        std::fs::write(dir.path().join(path), source).unwrap();
    }
    let args: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let args::SearchAction::Query(flags) = args::parse_flags(&args).unwrap() else {
        panic!("expected query flags");
    };
    let (query, info) = build_query(&flags).unwrap();
    let config = scan::ScanConfig {
        root: dir.path(),
        query: &query,
        limits,
        context: 0,
        definition_mode,
    };
    let scan = scan::count(&config, universe::list_universe(dir.path()).unwrap())
        .unwrap()
        .label();
    (info, scan)
}

fn def_layout() -> Layout {
    Layout {
        def: true,
        ..Layout::default()
    }
}

#[test]
fn def_json_adds_exact_crlf_text_only_to_the_site() {
    let source = "fn needle() {\r\n    step();\r\n}";
    let query = pattern("needle");
    let scan = scan_definition(source);
    let plain = json_of(&query, &scan, Layout::default());
    let mut actual = json_of(&query, &scan, def_layout());
    let site = actual["definitions"]["sites"][0].as_object_mut().unwrap();
    assert_eq!(site.remove("text"), Some(json!(source)));
    assert_eq!(actual, plain);
}

#[test]
fn def_keeps_normal_output_and_adds_one_note_if_uniqueness_is_not_known() {
    let query = pattern("needle");
    let one = scan_definition("fn needle() {\n    step();\n}\n");
    let mut two = one.clone();
    let mut other = two.files[0].clone();
    other.path = "b.rs".into();
    two.files.push(other);
    let mut unlabelled = one.clone();
    unlabelled.parse.unlabelled_files = 1;
    unlabelled.parse.by_reason.insert(Unlabelled::Changed, 1);
    let mut budget = one.clone();
    budget.parse.budget_hit = true;
    let mut no_body = one;
    no_body.files[0].def_body = None;

    for (scan, reason) in [
        (scan_of(vec![]), "0 definitions (needs exactly 1)"),
        (two, "2 definitions (needs exactly 1)"),
        (
            budget,
            "parse budget hit (1 definition, 0 unlabelled matched files)",
        ),
        (unlabelled, "1 unlabelled matched file"),
        (no_body, "no stored body for 1 definition"),
    ] {
        for format in [Format::Text, Format::Json] {
            let mut plain = render_with(&query, &scan, Layout::default(), format);
            let actual = render_with(&query, &scan, def_layout(), format);
            plain.stderr.push(format!(
                "skim search: --def prints no definition text: {reason}"
            ));
            assert_eq!(actual, plain, "{format:?}: {reason}");
        }
    }
}

#[test]
fn def_line_cap_reserves_space_for_the_exact_hidden_count() {
    let source = format!("fn needle() {{\n{}}}\n", "    step();\n".repeat(448));
    let query = pattern("needle");
    let scan = scan_definition(&source);
    let expected: String = source.split_inclusive('\n').take(199).collect();
    let text = render_with(&query, &scan, def_layout(), Format::Text);
    let body = text.stdout.strip_prefix("def a.rs:1-450:\n").unwrap();
    let (body, _) = body.split_once("total: ").unwrap();
    assert_eq!(body.lines().count(), 200);
    assert_eq!(
        body,
        format!("{expected}[skim] lines elided beyond 199 of 450 — use skim FILE --symbol NAME\n")
    );
    assert!(text.stderr.is_empty());

    let json = json_of(&query, &scan, def_layout());
    let site = &json["definitions"]["sites"][0];
    assert_eq!(site["text"], expected);
    assert_eq!(site["text_lines_hidden"], 251);
}

#[test]
fn def_byte_cap_counts_escaped_bytes_and_drops_an_overlong_first_line() {
    let query = pattern("needle");
    for (fill, json_hidden) in [("é".repeat(15_000), 1), ("\x1b".repeat(7_000), 0)] {
        let source = format!("fn needle() {{ /* {fill} */ }}\n");
        let scan = scan_definition(&source);
        let text = render_with(&query, &scan, def_layout(), Format::Text);
        assert!(
            text.stdout.starts_with(concat!(
                "def a.rs:1-1:\n",
                "[skim] lines elided beyond 0 of 1 — use skim FILE --symbol NAME\n",
            )),
            "expected the marker directly below the header; got {} bytes",
            text.stdout.len(),
        );
        assert_eq!(text.stdout.lines().count(), 3);
        assert!(text.stderr.is_empty(), "no escaped lines were shown");

        let json = json_of(&query, &scan, def_layout());
        let site = &json["definitions"]["sites"][0];
        if json_hidden == 0 {
            assert_eq!(site["text"], source);
            assert!(site.get("text_lines_hidden").is_none());
        } else {
            assert_eq!(site["text"], "");
            assert_eq!(site["text_lines_hidden"], json_hidden);
        }
    }
}

#[test]
fn def_text_can_fit_a_crlf_line_that_exceeds_the_exact_byte_cap() {
    let prefix = "fn needle() { /* ";
    let suffix = " */ }\r\n";
    let padding = "a".repeat(24_001 - prefix.len() - suffix.len());
    let source = format!("{prefix}{padding}{suffix}");
    let query = pattern("needle");
    let scan = scan_definition(&source);
    let text = render_with(&query, &scan, def_layout(), Format::Text);
    let body = text.stdout.strip_prefix("def a.rs:1-1:\n").unwrap();
    let (body, _) = body.split_once("total: ").unwrap();
    assert_eq!(body, format!("{}\n", source.strip_suffix("\r\n").unwrap()));
    assert!(text.stderr.is_empty());

    let json = json_of(&query, &scan, def_layout());
    let site = &json["definitions"]["sites"][0];
    assert_eq!(site["text"], "");
    assert_eq!(site["text_lines_hidden"], 1);
}

// ============================================================================
// Labelled view
// ============================================================================

#[test]
fn the_default_view_follows_the_grammar() {
    let scan = scan_of(vec![
        file(
            "src/workers/launch.ts",
            FilePrior::Source,
            vec![definition(
                302,
                302,
                361,
                "launchWorker",
                "export const launchWorker = async (",
            )],
        ),
        file(
            "src/commands/worker.ts",
            FilePrior::Source,
            vec![
                record(
                    3,
                    Role::Import,
                    None,
                    "import { launchWorker } from \"../x\";",
                ),
                record(
                    457,
                    Role::Call,
                    Some("runWorker"),
                    "  const launched = await launchWorker(deps, slot);",
                ),
            ],
        ),
        file(
            "test/unit/worker-launch.test.ts",
            FilePrior::Test,
            vec![record(
                88,
                Role::Call,
                None,
                "await launchWorker(fake, slot);",
            )],
        ),
        file(
            "docs/design.md",
            FilePrior::Docs,
            vec![record(40, Role::Text, None, "launchWorker starts one pane")],
        ),
    ]);

    let output = text(&pattern("launchWorker"), &scan);

    assert_eq!(
        output,
        "def src/workers/launch.ts:302-361: export const launchWorker = async (\n\
         calls: 2 lines in 2 files\n\
         src/commands/worker.ts:457: [runWorker] const launched = await launchWorker(deps, slot);\n\
         test/unit/worker-launch.test.ts:88: [top] await launchWorker(fake, slot);\n\
         other: 1 import, 1 text lines (--all lists them)\n\
         total: 5 lines in 4 files, all listed or counted; 364 files searched, 0 left out\n"
    );
}

#[test]
fn a_definition_whose_name_is_not_on_its_first_line_says_where_the_name_is() {
    let scan = scan_of(vec![file(
        "a.rs",
        FilePrior::Source,
        vec![definition(12, 10, 20, "run", "fn run(")],
    )]);

    let output = text(&pattern("run"), &scan);

    assert_eq!(lines(&output)[0], "def a.rs:10-20 (name at 12): fn run(");
}

#[test]
fn a_result_with_no_definition_or_unread_block_keeps_its_text() {
    let scan = scan_of(vec![call_file("a.rs", FilePrior::Source, &[4])]);
    let result = render_with(&pattern("run"), &scan, Layout::default(), Format::Text);

    assert_eq!(lines(&result.stdout)[0], "def: none in labelled files");
    assert!(result.stderr.is_empty());
}

#[test]
fn a_macro_definition_names_its_macro_in_json_and_one_escaped_notice() {
    let name = "discard\u{202e}\u{7f}";
    let def = Record {
        def_macro: Some(name.into()),
        ..definition(2, 2, 2, "run", "fn run() {}")
    };
    let scan = scan_of(vec![file("a.rs", FilePrior::Source, vec![def])]);
    let query = pattern("run");

    let result = render_with(&query, &scan, Layout::default(), Format::Text);
    assert_eq!(lines(&result.stdout)[0], "def a.rs:2-2: fn run() {}");
    assert_eq!(
        result.stderr,
        ["skim search: definitions from macro blocks: discard\\u{202e}\\x7F!"]
    );

    let result = render_with(&query, &scan, Layout::default(), Format::Json);
    let json: Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(json["definitions"]["sites"][0]["macro"], name);
}

#[test]
fn a_macro_definition_miss_counts_unread_blocks_across_the_page_limit() {
    let mut a = call_file("a.rs", FilePrior::Source, &[4]);
    let mut b = call_file("b.rs", FilePrior::Source, &[1]);
    a.macro_blocks_not_read = 1;
    b.macro_blocks_not_read = 2;
    let mut scan = scan_of(vec![a, b, call_file("c.rs", FilePrior::Source, &[2])]);
    scan.counted_unread_blocks = true;
    let query = pattern("run");
    let layout = Layout {
        limit: Some(1),
        ..Layout::default()
    };

    let result = render_with(&query, &scan, layout, Format::Text);
    assert_eq!(
        lines(&result.stdout)[0],
        "def: none found; 3 macro blocks in 2 files not read"
    );

    let result = render_with(&query, &scan, layout, Format::Json);
    let json: Value = serde_json::from_str(&result.stdout).unwrap();
    assert_eq!(json["definitions"]["macro_blocks_not_read"], 3);
}

#[test]
fn a_name_with_several_definitions_gets_the_clash_note() {
    let scan = scan_of(vec![
        file(
            "crates/rskim/src/cmd/build/mod.rs",
            FilePrior::Source,
            vec![definition(
                150,
                150,
                188,
                "run_parsed_command",
                "pub(super) fn run_parsed_command(",
            )],
        ),
        file(
            "crates/rskim/src/cmd/git/mod.rs",
            FilePrior::Source,
            vec![definition(
                414,
                414,
                470,
                "run_parsed_command",
                "pub(super) fn run_parsed_command<F>(",
            )],
        ),
    ]);

    let output = text(&pattern("run_parsed_command"), &scan);

    assert_eq!(
        &lines(&output)[..3],
        [
            "def crates/rskim/src/cmd/build/mod.rs:150-188: pub(super) fn run_parsed_command(",
            "def crates/rskim/src/cmd/git/mod.rs:414-470: pub(super) fn run_parsed_command<F>(",
            "note: 2 definitions of run_parsed_command; calls are not split by definition",
        ]
    );
}

#[test]
fn a_spent_parse_budget_turns_the_clash_note_into_an_at_least_note() {
    let mut scan = scan_of(vec![
        file(
            "a.rs",
            FilePrior::Source,
            vec![definition(1, 1, 3, "go", "fn go() {")],
        ),
        file(
            "b.rs",
            FilePrior::Source,
            vec![definition(1, 1, 3, "go", "fn go() {")],
        ),
    ]);
    scan.parse.budget_hit = true;
    scan.parse.unlabelled_files = 37;
    scan.parse.by_reason.insert(Unlabelled::Budget, 37);

    let output = text(&pattern("go"), &scan);

    assert!(
        output.contains(
            "note: at least 2 definitions of go (37 matched files have no labels); \
             calls are not split by definition\n"
        ),
        "{output}"
    );
    assert!(
        output.contains(
            "note: 37 matched files have no labels (parse budget: 500 files or 32 MiB); \
             their lines are under \"unlabelled\"\n"
        ),
        "{output}"
    );
}

#[test]
fn an_assigned_call_line_names_its_definition_line() {
    let output = text(&pattern("dup"), &assignment_scan());

    assert!(
        output.contains("a.rs:20: [run] (def 12) self.dup();\n"),
        "{output}"
    );
    assert!(output.contains("a.rs:21: [run] other.dup();\n"), "{output}");
    assert!(
        output.contains("a.rs:22: [run] (def 12) self.dup(); self.dup();\n"),
        "{output}"
    );
    assert!(output.contains("a.rs:23: [run] let f = dup;\n"), "{output}");
}

#[test]
fn context_lines_keep_the_definition_line_of_an_assigned_call() {
    let mut scan = assignment_scan();
    scan.files[0].context = vec![ContextLine {
        line: 19,
        text: "  before();".to_owned(),
        truncated_bytes: 0,
    }];
    let layout = Layout {
        context: 1,
        ..Layout::default()
    };

    let output = render_with(&pattern("dup"), &scan, layout, Format::Text).stdout;

    assert!(
        output.contains(
            "a.rs-19-  before();\na.rs:20: [run] (def 12) self.dup();\n\
         a.rs:21: [run] other.dup();\na.rs:22: [run] (def 12) self.dup(); self.dup();\n"
        ),
        "{output}"
    );
    assert!(output.contains("a.rs-23-  let f = dup;\n"), "{output}");
}

#[test]
fn a_compact_section_splits_assigned_and_other_line_numbers() {
    let mut scan = assignment_scan();
    // Exact counts include call lines beyond the stored prefix.
    for _ in 0..32 {
        scan.files[0].roles.add(Role::Call);
    }
    scan.files[0].lines += 32;
    scan.files[0].assigned_calls += 32;
    scan.caps.stored_lines = true;
    scan.files.push(call_file("c.rs", FilePrior::Source, &[7]));

    let output = text(&pattern("dup"), &scan);

    assert!(
        output.contains("a.rs (def 12): 20,22\na.rs: 21\n"),
        "{output}"
    );
    assert!(output.contains("c.rs:7\n"), "{output}");
    assert!(!output.contains("self.dup()"), "{output}");

    scan.files[0]
        .records
        .retain(|record| record.call_def.is_some());
    let assigned_only = text(&pattern("dup"), &scan);
    assert!(
        assigned_only.contains("a.rs (def 12): 20,22\n"),
        "{assigned_only}"
    );
    assert!(!assigned_only.contains("\na.rs:"), "{assigned_only}");
}

#[test]
fn assigned_compact_lines_quote_paths_with_control_bytes() {
    let mut scan = assignment_scan();
    scan.files[0].path = "a\n.rs".into();
    for _ in 0..32 {
        scan.files[0].roles.add(Role::Call);
    }
    scan.files[0].lines += 32;
    scan.files[0].assigned_calls += 32;
    scan.caps.stored_lines = true;

    let output = text(&pattern("dup"), &scan);

    assert!(
        output.contains("\"a\\n.rs\" (def 12): 20,22\n\"a\\n.rs\": 21\n"),
        "{output}"
    );
    assert!(!output.contains("\na\n.rs"), "{output}");
}

#[test]
fn the_clash_note_counts_assigned_and_not_split_calls() {
    let mut scan = assignment_scan();
    for _ in 0..32 {
        scan.files[0].roles.add(Role::Call);
    }
    scan.files[0].lines += 32;
    scan.files[0].assigned_calls = 33;
    scan.caps.stored_lines = true;
    for unlabelled in [0, 1] {
        scan.parse.unlabelled_files = unlabelled;
        let output = text(&pattern("dup"), &scan);
        let prefix = if unlabelled == 0 {
            "note: 2 definitions of dup"
        } else {
            "note: at least 2 definitions of dup (1 matched file has no labels)"
        };
        assert!(
            output.contains(&format!(
                "{prefix}; call lines assigned to the one definition in their file: 33; \
             call lines not split by definition: 2\n"
            )),
            "{output}"
        );
    }
}

#[test]
fn one_definition_over_all_files_prints_no_assignment() {
    let mut scan = scan_of(vec![assigned_file()]);
    let query = pattern("dup");
    for layout in [
        Layout::default(),
        Layout {
            full: true,
            ..Layout::default()
        },
        Layout {
            context: 1,
            ..Layout::default()
        },
    ] {
        let output = render_with(&query, &scan, layout, Format::Text).stdout;
        assert!(!output.contains("(def "), "{output}");
        assert!(output.contains("a.rs:20: [run] self.dup();\n"), "{output}");
    }
    for _ in 0..32 {
        scan.files[0].roles.add(Role::Call);
    }
    scan.files[0].lines += 32;
    scan.files[0].assigned_calls += 32;
    scan.caps.stored_lines = true;
    let compact = text(&query, &scan);
    assert!(compact.contains("a.rs:20,21,22\n"), "{compact}");
    assert!(!compact.contains("(def "), "{compact}");
    let json = json_of(&query, &scan, Layout::default());
    for occurrence in json["files"][0]["occurrences"].as_array().unwrap() {
        assert!(occurrence.get("def_line").is_none(), "{json}");
    }
}

#[test]
fn json_occurrences_carry_def_line_only_when_assigned() {
    let scan = assignment_scan();
    // A page can hide the second definition; the gate still counts all files.
    for limit in [None, Some(1)] {
        let json = json_of(
            &pattern("dup"),
            &scan,
            Layout {
                limit,
                ..Layout::default()
            },
        );
        let a = json["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == "a.rs")
            .unwrap();
        for occurrence in a["occurrences"].as_array().unwrap() {
            let line = occurrence["line"].as_u64().unwrap();
            if [20, 22].contains(&line) {
                assert_eq!(occurrence["def_line"], 12, "{json}");
                assert_eq!(occurrence["role"], "call");
            } else {
                assert!(occurrence.get("def_line").is_none(), "{json}");
            }
        }
    }
    let word_json = json_of(&words(&["dup", "run"]), &scan, Layout::default());
    assert!(!word_json.to_string().contains("def_line"), "{word_json}");
}

#[test]
fn a_parse_budget_of_one_file_shows_in_the_note() {
    let mut scan = scan_of(vec![call_file("a.rs", FilePrior::Source, &[1])]);
    scan.parse.unlabelled_files = 1;
    scan.parse.by_reason.insert(Unlabelled::Budget, 1);
    let mut layout = Layout::default();
    layout.limits.parse_files = 1;

    let output = render_with(&pattern("run"), &scan, layout, Format::Text).stdout;

    assert!(
        output.contains(
            "note: 1 matched file has no labels (parse budget: 1 file or 32 MiB); \
             their lines are under \"unlabelled\"\n"
        ),
        "{output}"
    );
}

#[test]
fn several_reasons_for_missing_labels_are_counted_apart() {
    let mut scan = scan_of(vec![call_file("a.rs", FilePrior::Source, &[1])]);
    scan.parse.unlabelled_files = 3;
    scan.parse.by_reason.insert(Unlabelled::Budget, 2);
    scan.parse.by_reason.insert(Unlabelled::ParseFailed, 1);

    let output = text(&pattern("run"), &scan);

    assert!(
        output.contains(
            "note: 3 matched files have no labels (2 parse budget: 500 files or 32 MiB, \
             1 the parser failed); their lines are under \"unlabelled\"\n"
        ),
        "{output}"
    );
}

#[test]
fn all_lists_every_section_in_order_and_has_no_other_line() {
    let scan = scan_of(vec![file(
        "a.rs",
        FilePrior::Source,
        vec![
            record(1, Role::Partial, None, "launchWorkerPool"),
            record(2, Role::Text, None, "prose"),
            record(3, Role::Comment, Some("f"), "// note"),
            record(4, Role::StringLit, Some("f"), "\"launchWorker\""),
            record(5, Role::Import, None, "use launchWorker;"),
            record(6, Role::Unlabelled, None, "unknown"),
            record(7, Role::Ref, Some("f"), "let x = launchWorker;"),
            record(8, Role::Call, Some("f"), "launchWorker()"),
        ],
    )]);
    let layout = Layout {
        all: true,
        ..Layout::default()
    };

    let output = render_with(&pattern("launchWorker"), &scan, layout, Format::Text).stdout;

    let headers: Vec<&str> = output
        .lines()
        .filter(|l| l.ends_with("in 1 file"))
        .collect();
    assert_eq!(
        headers,
        [
            "calls: 1 line in 1 file",
            "refs: 1 line in 1 file",
            "unlabelled: 1 line in 1 file",
            "imports: 1 line in 1 file",
            "strings: 1 line in 1 file",
            "comments: 1 line in 1 file",
            "text: 1 line in 1 file",
            "partial: 1 line in 1 file",
        ]
    );
    assert!(!output.contains("other:"), "{output}");
    assert!(output.contains("a.rs:2: prose\n"), "{output}");
    assert!(output.contains("a.rs:1: launchWorkerPool\n"), "{output}");
    assert!(output.contains("a.rs:3: [f] // note\n"), "{output}");
}

#[test]
fn a_hit_with_no_holder_names_the_top_only_in_code_roles() {
    let scan = scan_of(vec![file(
        "a.rs",
        FilePrior::Source,
        vec![
            record(1, Role::Comment, None, "// c"),
            record(2, Role::Import, None, "use x;"),
            record(3, Role::Ref, None, "x"),
        ],
    )]);
    let layout = Layout {
        all: true,
        ..Layout::default()
    };

    let output = render_with(&pattern("x"), &scan, layout, Format::Text).stdout;

    assert!(output.contains("a.rs:1: [top] // c\n"), "{output}");
    assert!(output.contains("a.rs:2: use x;\n"), "{output}");
    assert!(output.contains("a.rs:3: [top] x\n"), "{output}");
}

#[test]
fn a_group_above_the_compact_size_lists_line_numbers_only() {
    let numbers: Vec<u32> = (1..=31).collect();
    let scan = scan_of(vec![call_file("a.rs", FilePrior::Source, &numbers)]);

    let output = text(&pattern("call"), &scan);

    let expected_numbers = (1..=31)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    assert!(
        output.contains(&format!(
            "calls: 31 lines in 1 file (line numbers only; --full adds the text)\n\
             a.rs:{expected_numbers}\n"
        )),
        "{output}"
    );
    assert!(!output.contains("call1()"), "{output}");
}

#[test]
fn a_group_at_the_compact_size_still_lists_its_text() {
    let numbers: Vec<u32> = (1..=COMPACT_GROUP_LINES as u32).collect();
    let scan = scan_of(vec![call_file("a.rs", FilePrior::Source, &numbers)]);

    let output = text(&pattern("call"), &scan);

    assert!(output.contains("calls: 30 lines in 1 file\n"), "{output}");
    assert!(output.contains("a.rs:1: [run] call1()\n"), "{output}");
}

#[test]
fn full_lists_the_text_of_a_large_group() {
    let numbers: Vec<u32> = (1..=40).collect();
    let scan = scan_of(vec![call_file("a.rs", FilePrior::Source, &numbers)]);
    let layout = Layout {
        full: true,
        ..Layout::default()
    };

    let output = render_with(&pattern("call"), &scan, layout, Format::Text).stdout;

    assert!(output.contains("calls: 40 lines in 1 file\n"), "{output}");
    assert!(output.contains("a.rs:40: [run] call40()\n"), "{output}");
}

#[test]
fn context_prints_blocks_in_the_path_line_text_form() {
    let mut a = call_file("a.rs", FilePrior::Source, &[5, 7, 20]);
    a.context = [4, 6, 8, 19, 21]
        .iter()
        .map(|n| ContextLine {
            line: *n,
            text: format!("  ctx{n}"),
            truncated_bytes: 0,
        })
        .collect();
    let scan = scan_of(vec![a]);
    let layout = Layout {
        context: 1,
        ..Layout::default()
    };

    let output = render_with(&pattern("call"), &scan, layout, Format::Text).stdout;

    assert_eq!(
        &lines(&output)[1..11],
        [
            "calls: 3 lines in 1 file",
            "a.rs-4-  ctx4",
            "a.rs:5: [run] call5()",
            "a.rs-6-  ctx6",
            "a.rs:7: [run] call7()",
            "a.rs-8-  ctx8",
            "--",
            "a.rs-19-  ctx19",
            "a.rs:20: [run] call20()",
            "a.rs-21-  ctx21",
        ]
    );
}

#[test]
fn context_blocks_that_touch_join_and_blocks_that_do_not_are_split() {
    let ctx = |numbers: &[u32]| -> Vec<ContextLine> {
        numbers
            .iter()
            .map(|n| ContextLine {
                line: *n,
                text: format!("c{n}"),
                truncated_bytes: 0,
            })
            .collect()
    };
    let layout = Layout {
        context: 1,
        ..Layout::default()
    };

    // Lines 5 and 8 reach 4-6 and 7-9: adjacent, so one block.
    let mut touching = call_file("a.rs", FilePrior::Source, &[5, 8]);
    touching.context = ctx(&[4, 6, 7, 9]);
    let output = render_with(
        &pattern("call"),
        &scan_of(vec![touching]),
        layout,
        Format::Text,
    )
    .stdout;
    assert!(!output.contains("--\n"), "{output}");

    // Lines 5 and 9 reach 4-6 and 8-10: a gap at 7, so two blocks.
    let mut apart = call_file("a.rs", FilePrior::Source, &[5, 9]);
    apart.context = ctx(&[4, 6, 8, 10]);
    let output = render_with(
        &pattern("call"),
        &scan_of(vec![apart]),
        layout,
        Format::Text,
    )
    .stdout;
    assert_eq!(output.matches("--\n").count(), 1, "{output}");
}

#[test]
fn context_blocks_of_two_files_are_split_by_a_separator() {
    let mut a = call_file("a.rs", FilePrior::Source, &[5]);
    a.context = vec![ContextLine {
        line: 4,
        text: "before".to_owned(),
        truncated_bytes: 0,
    }];
    let b = call_file("b.rs", FilePrior::Source, &[9]);
    let layout = Layout {
        context: 1,
        ..Layout::default()
    };

    let output = render_with(&pattern("call"), &scan_of(vec![a, b]), layout, Format::Text).stdout;

    assert!(
        output.contains("a.rs:5: [run] call5()\n--\nb.rs:9: [run] call9()\n"),
        "{output}"
    );
}

#[test]
fn files_with_matches_lists_paths_in_order_and_summarises_on_stderr() {
    let scan = scan_of(vec![
        call_file("src/workers/launch.ts", FilePrior::Source, &[1, 2, 3]),
        call_file("src/commands/worker.ts", FilePrior::Source, &[4, 5]),
    ]);

    let rendered = render_with(
        &pattern("x"),
        &scan,
        Layout::default(),
        Format::FilesWithMatches,
    );

    assert_eq!(
        rendered.stdout,
        "src/commands/worker.ts\nsrc/workers/launch.ts\n"
    );
    assert_eq!(
        rendered.stderr,
        ["skim search: total: 5 lines in 2 files; 364 files searched, 0 left out"]
    );
}

#[test]
fn counts_prints_one_count_per_file() {
    let scan = scan_of(vec![
        call_file("src/workers/launch.ts", FilePrior::Source, &[1, 2, 3]),
        call_file("src/commands/worker.ts", FilePrior::Source, &[4, 5]),
    ]);

    let rendered = render_with(&pattern("x"), &scan, Layout::default(), Format::Counts);

    assert_eq!(
        rendered.stdout,
        "src/commands/worker.ts:2\nsrc/workers/launch.ts:3\n"
    );
    assert_eq!(rendered.stderr.len(), 1);
}

#[test]
fn the_total_line_names_each_reason_a_file_was_left_out() {
    let mut scan = scan_of(vec![call_file("a.rs", FilePrior::Source, &[1])]);
    scan.left_out.add(LeftOut::Binary);
    scan.left_out.add(LeftOut::Binary);
    scan.left_out.add(LeftOut::OutsideRoot);

    let output = text(&pattern("call"), &scan);

    assert!(
        output.ends_with(
            "total: 1 line in 1 file, all listed or counted; \
             364 files searched, 3 left out (2 binary, 1 outside_root)\n"
        ),
        "{output}"
    );
}

#[test]
fn a_limit_pages_each_section_and_names_the_files_it_leaves_out() {
    let scan = scan_of(vec![
        call_file("a.rs", FilePrior::Source, &[1]),
        call_file("b.rs", FilePrior::Source, &[1]),
        call_file("c.rs", FilePrior::Source, &[1]),
    ]);
    let layout = Layout {
        limit: Some(1),
        ..Layout::default()
    };

    let output = render_with(&pattern("call"), &scan, layout, Format::Text).stdout;

    assert!(
        output.contains(
            "calls: 3 lines in 3 files\n\
             a.rs:1: [run] call1()\n\
             not listed: 2 more files in calls (--limit N lists more)\n"
        ),
        "{output}"
    );

    let layout = Layout {
        limit: Some(1),
        offset: 1,
        ..Layout::default()
    };
    let output = render_with(&pattern("call"), &scan, layout, Format::Text).stdout;
    assert!(output.contains("b.rs:1: [run] call1()\n"), "{output}");
    assert!(!output.contains("a.rs:1"), "{output}");
}

// ============================================================================
// Bounds
// ============================================================================

#[test]
fn a_line_longer_than_the_width_cap_prints_with_the_hidden_byte_count() {
    let mut long = record(7, Role::Call, Some("f"), &"x".repeat(300));
    long.truncated_bytes = 812;
    let mut def = definition(1, 1, 9, "f", &"y".repeat(300));
    def.truncated_bytes = 5;
    let scan = scan_of(vec![file("a.rs", FilePrior::Source, vec![def, long])]);

    let output = text(&pattern("f"), &scan);

    assert!(
        output.contains(&format!("a.rs:7: [f] {}…[+812 bytes]\n", "x".repeat(300))),
        "{output}"
    );
    assert!(
        output.contains(&format!("def a.rs:1-9: {}…[+5 bytes]\n", "y".repeat(300))),
        "{output}"
    );
}

#[test]
fn lines_the_stored_line_cap_left_out_get_a_note_and_a_marker() {
    let mut a = call_file("a.rs", FilePrior::Source, &[1, 2, 3]);
    a.lines = 5;
    a.roles.add(Role::Call);
    a.roles.add(Role::Call);
    let mut scan = scan_of(vec![a]);
    scan.caps.stored_lines = true;
    let mut layout = Layout::default();
    layout.limits.max_stored_lines = 3;

    let rendered = render_with(&pattern("call"), &scan, layout, Format::Text);

    assert!(
        rendered
            .stdout
            .contains("note: 2 lines in 1 file are counted, not listed (stored-line cap 3)\n"),
        "{}",
        rendered.stdout
    );
    assert_eq!(
        rendered.stderr,
        ["[skim] lines elided beyond 3 of 5 — use -c or -l for every file, or narrow the pattern"]
    );
}

#[test]
fn definitions_the_definition_cap_left_out_get_a_note_naming_the_cap_and_a_marker() {
    let mut a = file(
        "a.rs",
        FilePrior::Source,
        vec![record(1, Role::Def, Some("needle"), "fn needle() {}")],
    );
    a.lines = 4;
    for _ in 0..3 {
        a.roles.add(Role::Def);
    }
    let mut scan = scan_of(vec![a]);
    scan.caps.all_defs = true;
    let mut layout = Layout::default();
    layout.limits.max_def_sites = 1;

    let rendered = render_with(&pattern("needle"), &scan, layout, Format::Text);

    assert!(
        rendered
            .stdout
            .contains("note: 3 lines in 1 file are counted, not listed (definition cap 1)\n"),
        "{}",
        rendered.stdout
    );
    assert_eq!(
        rendered.stderr,
        ["[skim] lines elided beyond 1 of 4 — use -c or -l for every file, or narrow the pattern"]
    );
}
#[test]
fn definitions_the_per_file_cap_left_out_get_a_note_naming_the_cap_and_a_marker_that_reads_the_file()
 {
    let mut a = file(
        "a.rs",
        FilePrior::Source,
        vec![record(1, Role::Def, Some("needle"), "fn needle() {}")],
    );
    a.lines = 4;
    for _ in 0..3 {
        a.roles.add(Role::Def);
    }
    let mut scan = scan_of(vec![a]);
    scan.caps.file_defs = true;
    let mut layout = Layout::default();
    layout.limits.max_def_sites_per_file = 1;

    let rendered = render_with(&pattern("needle"), &scan, layout, Format::Text);

    assert!(
        rendered.stdout.contains(
            "note: 3 lines in 1 file are counted, not listed (per-file definition cap 1)\n"
        ),
        "{}",
        rendered.stdout
    );
    assert_eq!(
        rendered.stderr,
        ["[skim] lines elided beyond 1 of 4 — \
             read the file with skim FILE --mode=signatures, or narrow the pattern"]
    );
}

#[test]
fn name_link_caps_do_not_claim_that_matching_lines_were_cut() {
    let caps = CapsHit {
        called_names: true,
        file_word_defs: true,
        all_word_defs: true,
        name_bytes: true,
        ..CapsHit::default()
    };
    assert!(caps_reached(&caps, &Limits::default()).is_empty());
}

#[test]
fn every_cap_that_cut_lines_is_named_and_the_marker_joins_their_remedies() {
    let mut a = call_file("a.rs", FilePrior::Source, &[1]);
    a.lines = 5;
    for _ in 0..4 {
        a.roles.add(Role::Call);
    }
    let mut scan = scan_of(vec![a]);
    scan.caps = CapsHit {
        stored_lines: true,
        file_defs: true,
        all_defs: true,
        ..CapsHit::default()
    };
    let mut layout = Layout::default();
    layout.limits.max_stored_lines = 1;
    layout.limits.max_def_sites_per_file = 2;
    layout.limits.max_def_sites = 3;

    let rendered = render_with(&pattern("call"), &scan, layout, Format::Text);

    assert!(
        rendered
            .stdout
            .contains("(stored-line cap 1, per-file definition cap 2, definition cap 3)\n"),
        "{}",
        rendered.stdout
    );
    assert_eq!(
        rendered.stderr,
        [
            "[skim] lines elided beyond 1 of 5 — use -c or -l for every file, \
             read the file with skim FILE --mode=signatures, or narrow the pattern"
        ]
    );
}

#[test]
fn the_cap_note_comes_from_the_scan_record_and_not_from_the_totals() {
    // The stored records sum to the cap, but the scan recorded no cut: the
    // lines left out have another cause.
    let mut a = call_file("a.rs", FilePrior::Source, &[1, 2, 3]);
    a.lines = 5;
    a.roles.add(Role::Call);
    a.roles.add(Role::Call);
    let scan = scan_of(vec![a]);
    let mut layout = Layout::default();
    layout.limits.max_stored_lines = 3;

    let rendered = render_with(&pattern("call"), &scan, layout, Format::Text);

    assert!(
        rendered
            .stdout
            .contains("note: 2 lines in 1 file are counted, not listed\n"),
        "{}",
        rendered.stdout
    );
    assert!(rendered.stderr.is_empty(), "{:?}", rendered.stderr);
}

#[test]
fn json_names_the_caps_that_cut_lines_in_its_notices() {
    let mut a = call_file("a.rs", FilePrior::Source, &[1]);
    a.lines = 3;
    a.roles.add(Role::Call);
    a.roles.add(Role::Call);
    let mut scan = scan_of(vec![a]);
    scan.caps.file_defs = true;

    let value = json_of(&pattern("call"), &scan, Layout::default());

    assert_eq!(
        value["notices"],
        json!(["2 lines in 1 file are counted, not listed (per-file definition cap 100)"])
    );
}

#[test]
fn a_cap_that_cut_nothing_prints_no_note() {
    let a = call_file("a.rs", FilePrior::Source, &[1, 2, 3]);
    let scan = scan_of(vec![a]);
    let mut layout = Layout::default();
    layout.limits.max_stored_lines = 3;

    let rendered = render_with(&pattern("call"), &scan, layout, Format::Text);

    assert!(
        !rendered.stdout.contains("counted, not listed"),
        "{}",
        rendered.stdout
    );
    assert!(rendered.stderr.is_empty(), "{:?}", rendered.stderr);
}

#[test]
fn lines_of_a_file_that_changed_are_counted_and_the_note_names_no_cap() {
    let mut a = call_file("a.rs", FilePrior::Source, &[]);
    a.lines = 4;
    for _ in 0..4 {
        a.roles.add(Role::Unlabelled);
    }
    a.unlabelled = Some(Unlabelled::Changed);
    let mut scan = scan_of(vec![a]);
    scan.parse.unlabelled_files = 1;
    scan.parse.by_reason.insert(Unlabelled::Changed, 1);

    let rendered = render_with(&pattern("call"), &scan, Layout::default(), Format::Text);

    assert!(
        rendered.stdout.contains("unlabelled: 4 lines in 1 file\n"),
        "{}",
        rendered.stdout
    );
    assert!(
        rendered
            .stdout
            .contains("note: 4 lines in 1 file are counted, not listed\n"),
        "{}",
        rendered.stdout
    );
    assert!(rendered.stderr.is_empty());
}

#[test]
fn context_lines_the_cap_left_out_get_a_note() {
    let mut scan = scan_of(vec![call_file("a.rs", FilePrior::Source, &[5])]);
    scan.context_hidden = 7;
    let layout = Layout {
        context: 2,
        ..Layout::default()
    };

    let output = render_with(&pattern("call"), &scan, layout, Format::Text).stdout;

    assert!(
        output.contains("note: 7 context lines are not shown (context cap 100000)\n"),
        "{output}"
    );
}

#[test]
fn context_lines_the_cap_left_out_get_a_stderr_marker_with_exact_counts() {
    let mut file = call_file("a.rs", FilePrior::Source, &[5]);
    file.context = (1..=3)
        .map(|line| ContextLine {
            line,
            text: String::new(),
            truncated_bytes: 0,
        })
        .collect();
    let mut scan = scan_of(vec![file]);
    scan.context_hidden = 7;
    let layout = Layout {
        context: 2,
        ..Layout::default()
    };

    let rendered = render_with(&pattern("call"), &scan, layout, Format::Text);

    assert_eq!(
        rendered.stderr,
        ["[skim] context lines elided beyond 3 of 10 — use a smaller -C, or narrow the pattern"]
    );
}

#[test]
fn no_context_marker_when_the_cap_left_nothing_out() {
    let scan = scan_of(vec![call_file("a.rs", FilePrior::Source, &[5])]);
    let rendered = render_with(&pattern("call"), &scan, Layout::default(), Format::Text);
    assert!(rendered.stderr.is_empty(), "{:?}", rendered.stderr);
}

// ============================================================================
// Escapes
// ============================================================================

#[test]
fn a_path_with_a_control_character_prints_c_quoted() {
    assert_eq!(quote_path(Path::new("src/a.rs")), "src/a.rs");
    assert_eq!(quote_path(Path::new("a b/é.rs")), "a b/é.rs");
    assert_eq!(
        quote_path(Path::new("a\nb\u{1b}c.rs")),
        "\"a\\nb\\033c.rs\""
    );
    assert_eq!(
        quote_path(Path::new("q\"\\\t\r\u{7f}.rs")),
        "\"q\\\"\\\\\\t\\r\\177.rs\""
    );
    // A C1 control (here U+009B, a one-character escape start on some
    // terminals) is quoted with the octal escapes of its UTF-8 bytes.
    assert_eq!(
        quote_path(Path::new("a\u{9b}[31mb.rs")),
        "\"a\\302\\233[31mb.rs\""
    );
}

#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_prints_with_octal_escapes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let path = Path::new(OsStr::from_bytes(b"caf\xe9/a.rs"));

    assert_eq!(quote_path(path), "\"caf\\351/a.rs\"");
}

#[test]
fn control_characters_in_a_line_print_as_visible_escapes() {
    assert_eq!(escape_text("plain\ttext"), "plain\ttext");
    assert_eq!(
        escape_text("a\u{1b}[31mb\u{7f}\u{0}c\u{9b}d"),
        "a\\x1B[31mb\\x7F\\x00c\\u{9b}d"
    );
}

/// The embeddings, the overrides and the isolates: the nine format characters
/// that reorder the text around them on a terminal.
const BIDI_CONTROLS: [char; 9] = [
    '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}',
    '\u{2069}',
];

#[test]
fn each_bidi_control_in_a_line_prints_as_a_visible_escape() {
    for c in BIDI_CONTROLS {
        assert_eq!(
            escape_text(&format!("a{c}b")),
            format!("a\\u{{{:x}}}b", c as u32),
            "U+{:04X}",
            c as u32
        );
    }
}

#[test]
fn each_bidi_control_in_a_path_prints_with_octal_escapes() {
    for c in BIDI_CONTROLS {
        let mut buf = [0u8; 4];
        let octal: String = c
            .encode_utf8(&mut buf)
            .bytes()
            .map(|b| format!("\\{b:03o}"))
            .collect();
        assert_eq!(
            quote_path(Path::new(&format!("a{c}b.rs"))),
            format!("\"a{octal}b.rs\""),
            "U+{:04X}",
            c as u32
        );
    }
}

#[test]
fn right_to_left_letters_print_as_they_are() {
    assert_eq!(escape_text("שלום مرحبا"), "שלום مرحبا");
    assert_eq!(quote_path(Path::new("דוגמה/مثال.rs")), "דוגמה/مثال.rs");
}

#[test]
fn the_characters_next_to_the_bidi_controls_print_as_they_are() {
    // The line and paragraph separators, the no-break narrow space, the first
    // unassigned code point before the isolates and the first one after them.
    for c in ['\u{2029}', '\u{2028}', '\u{202f}', '\u{2065}', '\u{206a}'] {
        let line = format!("a{c}b");
        assert_eq!(escape_text(&line), line, "U+{:04X}", c as u32);
        assert_eq!(
            quote_path(Path::new(&format!("a{c}b.rs"))),
            format!("a{c}b.rs"),
            "U+{:04X}",
            c as u32
        );
    }
}

#[test]
fn a_path_that_starts_with_a_quote_prints_quoted() {
    assert_eq!(quote_path(Path::new("\"x.rs")), "\"\\\"x.rs\"");
    // A quote anywhere else cannot start a quoted form, so the name stays as is.
    assert_eq!(quote_path(Path::new("a\"b.rs")), "a\"b.rs");
}

#[test]
fn a_path_that_looks_quoted_differs_from_the_quoted_form_of_another_path() {
    // The first name is `"a\nb"` with a backslash and an `n`; the second name
    // holds a real newline, so it prints as `"a\nb"` too when it is quoted.
    let looks_quoted = Path::new("\"a\\nb\"");
    let holds_newline = Path::new("a\nb");

    assert_eq!(quote_path(holds_newline), "\"a\\nb\"");
    assert_ne!(quote_path(looks_quoted), quote_path(holds_newline));
}

#[test]
fn no_two_paths_print_the_same_name() {
    // Every name of up to four characters over an alphabet that holds each
    // special character of the quoting: the quote, the backslash, a letter that
    // follows a backslash in an escape, a newline and a bidi control.
    const ALPHABET: [char; 6] = ['"', '\\', 'n', '\n', 'a', '\u{202e}'];
    let mut names = vec![String::new()];
    let mut frontier = names.clone();
    for _ in 0..4 {
        frontier = frontier
            .iter()
            .flat_map(|name| ALPHABET.iter().map(move |c| format!("{name}{c}")))
            .collect();
        names.extend(frontier.iter().cloned());
    }

    let mut printed: BTreeMap<String, &str> = BTreeMap::new();
    for name in &names {
        let shown = quote_path(Path::new(name));
        if let Some(other) = printed.insert(shown.clone(), name) {
            panic!("{other:?} and {name:?} both print as {shown}");
        }
    }
}

#[test]
fn no_control_byte_of_a_path_or_a_line_reaches_the_text_output() {
    let scan = scan_of(vec![file(
        "dir/a\nb\u{1b}[2J.rs",
        FilePrior::Source,
        vec![
            definition(1, 1, 2, "f\u{1b}", "fn f\u{1b}[31m() {"),
            record(5, Role::Call, Some("g\u{7}"), "run\u{1b}[2J()"),
        ],
    )]);
    let layout = Layout {
        context: 0,
        ..Layout::default()
    };

    for format in [Format::Text, Format::FilesWithMatches, Format::Counts] {
        let rendered = render_with(&pattern("run"), &scan, layout, format);
        let all = format!("{}{}", rendered.stdout, rendered.stderr.join("\n"));
        assert!(
            !all.chars().any(|c| c.is_ascii_control() && c != '\n'),
            "{format:?}: {all:?}"
        );
        assert!(
            all.contains("\"dir/a\\nb\\033[2J.rs\""),
            "{format:?}: {all}"
        );
    }
    let output = text(&pattern("run"), &scan);
    assert!(output.contains("fn f\\x1B[31m() {"), "{output}");
    assert!(output.contains("[g\\x07] run\\x1B[2J()"), "{output}");
}

#[test]
fn no_bidi_control_of_a_path_or_a_line_reaches_the_text_output() {
    let bidi: String = BIDI_CONTROLS.iter().collect();
    let scan = scan_of(vec![file(
        format!("dir/{bidi}a.rs"),
        FilePrior::Source,
        vec![
            definition(1, 1, 2, &format!("f{bidi}"), &format!("fn f{bidi}() {{")),
            record(
                5,
                Role::Call,
                Some(&format!("g{bidi}")),
                &format!("run{bidi}()"),
            ),
        ],
    )]);
    let layout = Layout {
        context: 0,
        ..Layout::default()
    };

    for format in [Format::Text, Format::FilesWithMatches, Format::Counts] {
        let rendered = render_with(&pattern("run"), &scan, layout, format);
        let all = format!("{}{}", rendered.stdout, rendered.stderr.join("\n"));
        assert!(
            !all.chars().any(|c| BIDI_CONTROLS.contains(&c)),
            "{format:?}: {all:?}"
        );
    }
    let output = text(&pattern("run"), &scan);
    assert!(output.contains("fn f\\u{202a}"), "{output}");
    assert!(output.contains("run\\u{202a}"), "{output}");
}

// ============================================================================
// Word view
// ============================================================================

fn word_file(
    path: &str,
    prior: FilePrior,
    counts: &[u32],
    lines: u32,
    records: Vec<Record>,
) -> FileScan {
    let mut f = file(path, prior, records);
    f.lines = lines;
    f.word_lines = counts.to_vec();
    f
}

fn best(line: u32, role: Role, holder: Option<&str>, text: &str, distinct: u32) -> Record {
    Record {
        distinct_words: distinct,
        ..record(line, role, holder, text)
    }
}

#[test]
fn a_word_definition_pointer_adds_metadata_but_not_an_occurrence() {
    let mut file = word_file(
        "src/a.rs",
        FilePrior::Source,
        &[3, 2],
        3,
        vec![best(1, Role::Comment, None, "// fetch data", 2)],
    );
    file.best_declaration = Some(BestDeclaration {
        site: WordDeclaration {
            name: "FetchData".to_owned(),
            line: 5,
            first_line: 4,
            end_line: 7,
        },
        is_heading: false,
        doc_words: Vec::new(),
        doc_limited: false,
        name_column: 7,
        range: 0..0,
    });
    let scan = scan_of(vec![file]);
    let query = words(&["fetch", "data"]);

    let output = text(&query, &scan);
    assert!(
        output.contains("\ndef src/a.rs:4-7: FetchData\nsrc/a.rs:1: [top] // fetch data\n"),
        "{output}"
    );
    assert!(
        output.contains("note: 1 line in 1 file is counted, not listed"),
        "{output}"
    );
    let value = json_of(&query, &scan, Layout::default());
    assert_eq!(value["total_lines"], 3);
    let file = &value["files"][0];
    assert_eq!(
        file["definition"],
        json!({"name":"FetchData", "line":5, "first_line":4, "end_line":7})
    );
    assert_eq!(file["line_count"], 3);
    assert_eq!(file["occurrences"].as_array().unwrap().len(), 1);
    assert_eq!(file["occurrences_elided"], 2);
    assert_eq!(
        value["notices"],
        json!(["1 line in 1 file is counted, not listed"])
    );
}

#[test]
fn the_word_definition_pointer_shows_when_the_name_line_is_not_listed() {
    let reference = best(2, Role::Ref, None, "return FetchData; // fetch data", 2);
    for records in [vec![], vec![reference]] {
        let mut file = word_file("a.rs", FilePrior::Source, &[1, 1], 1, records);
        file.best_declaration = Some(BestDeclaration {
            site: WordDeclaration {
                name: "FetchData".to_owned(),
                line: 1,
                first_line: 1,
                end_line: 2,
            },
            is_heading: false,
            doc_words: Vec::new(),
            doc_limited: false,
            name_column: 7,
            range: 0..0,
        });
        let scan = scan_of(vec![file]);

        let output = text(&words(&["fetch", "data"]), &scan);

        assert!(output.contains("\ndef a.rs:1-2: FetchData\n"), "{output}");
    }
}

#[test]
fn doc_only_words_show_a_pointer_even_when_the_name_line_is_listed() {
    let (query, scan) = scan_fixture(
        "// fetch data\nfn fetch() {}\n",
        &["fetch data"],
        DefinitionMode::Ordinary,
    );

    let output = text(&query, &scan);

    assert!(
        output.contains("\ndef a.rs:2-2: fetch, doc: data\na.rs:1: [top] // fetch data\na.rs:2: [fetch] fn fetch() {}\n"),
        "{output}"
    );
}

#[test]
fn doc_only_words_keep_query_order_and_spelling_in_the_pointer_and_json() {
    let (query, scan) = scan_fixture(
        "// Phone Number fetch phone\nstruct Fetch {}\n",
        &["Number Phone fetch phone"],
        DefinitionMode::Ordinary,
    );

    let output = text(&query, &scan);
    let value = json_of(&query, &scan, Layout::default());

    assert!(
        output.contains("\ndef a.rs:2-2: Fetch, doc: Number, Phone\na.rs:1: "),
        "{output}"
    );
    assert_eq!(
        value["files"][0]["definition"],
        json!({"name":"Fetch", "line":2, "first_line":2, "end_line":2, "doc_words":["Number", "Phone"]})
    );
    let occurrences = value["files"][0]["occurrences"].as_array().unwrap();
    assert_eq!(occurrences.len(), 2);
    assert!(occurrences.iter().any(|hit| hit["line"] == 2));
}

#[test]
fn a_plain_word_definition_wins_equal_evidence_over_a_macro_block() {
    let source = "discard! { fn earlier_task_poll() {} }\nfn later_task_poll() {}\n";
    let labels =
        super::super::roles::Labels::new(source, rskim_core::Language::Rust, "rs").unwrap();
    let scored = labels.word_definitions(source, &["task", "poll"], 256);

    assert_eq!(scored.matches.len(), 2);
    assert_eq!(
        scored.best_word_declaration().unwrap().site.name,
        "later_task_poll"
    );
    assert_eq!(
        scored.best_name_declaration().unwrap().site.name,
        "later_task_poll"
    );
}

#[test]
fn the_word_view_lists_the_best_lines_of_each_file_that_holds_all_words() {
    let scan = scan_of(vec![
        word_file(
            "crates/x/src/staleness.rs",
            FilePrior::Source,
            &[12, 30, 9],
            40,
            vec![
                best(
                    321,
                    Role::Def,
                    Some("check_staleness"),
                    "pub(super) fn check_staleness(",
                    1,
                ),
                best(
                    532,
                    Role::Comment,
                    Some("auto_refresh_if_stale"),
                    "// temporal staleness check first",
                    2,
                ),
                best(700, Role::Ref, Some("other"), "check_staleness();", 1),
            ],
        ),
        word_file(
            "crates/x/src/other.rs",
            FilePrior::Source,
            &[1, 1, 1],
            1,
            vec![best(
                4,
                Role::Comment,
                None,
                "// temporal staleness check",
                3,
            )],
        ),
        word_file(
            "crates/x/tests/stale.rs",
            FilePrior::Test,
            &[2, 4, 1],
            5,
            vec![
                best(
                    10,
                    Role::Comment,
                    None,
                    "// staleness check covers the temporal rows",
                    3,
                ),
                best(11, Role::Comment, None, "// staleness rows", 2),
                best(12, Role::Ref, None, "staleness", 1),
            ],
        ),
        word_file("notes.txt", FilePrior::Docs, &[3, 0, 0], 3, Vec::new()),
    ]);

    let output = text(&words(&["temporal", "staleness", "check"]), &scan);

    assert_eq!(
        output,
        "files: 3 hold all 3 words; 3 listed\n\
         crates/x/src/staleness.rs  temporal=12 staleness=30 check=9\n\
         crates/x/src/staleness.rs:321: [check_staleness] pub(super) fn check_staleness(\n\
         crates/x/src/staleness.rs:532: [auto_refresh_if_stale] // temporal staleness check first\n\
         crates/x/src/other.rs  temporal=1 staleness=1 check=1\n\
         crates/x/src/other.rs:4: [top] // temporal staleness check\n\
         crates/x/tests/stale.rs  temporal=2 staleness=4 check=1\n\
         crates/x/tests/stale.rs:10: [top] // staleness check covers the temporal rows\n\
         crates/x/tests/stale.rs:11: [top] // staleness rows\n\
         total: 49 lines in 4 files hold a word; 364 files searched, 0 left out\n"
    );
}

#[test]
fn the_best_lines_hold_the_most_words_then_the_earliest_line_and_include_definitions() {
    let scan = scan_of(vec![word_file(
        "a.rs",
        FilePrior::Source,
        &[6, 6],
        6,
        vec![
            best(5, Role::Ref, None, "a", 1),
            best(9, Role::Ref, None, "b", 1),
            best(30, Role::Def, Some("f"), "fn f(a, b)", 2),
            best(40, Role::Comment, None, "// a b", 2),
            best(50, Role::Ref, None, "a b", 2),
        ],
    )]);

    let output = text(&words(&["a", "b"]), &scan);

    let listed: Vec<&str> = output.lines().filter(|l| l.starts_with("a.rs:")).collect();
    assert_eq!(listed, ["a.rs:30: [f] fn f(a, b)", "a.rs:40: [top] // a b"]);
}

#[test]
fn fewer_than_three_files_with_all_words_switch_to_the_fallback() {
    let scan = scan_of(vec![
        word_file(
            "a.rs",
            FilePrior::Source,
            &[2, 2, 2],
            2,
            vec![
                best(1, Role::Ref, Some("f"), "a b c", 3),
                best(2, Role::Ref, Some("f"), "a b c", 3),
            ],
        ),
        word_file(
            "b.rs",
            FilePrior::Source,
            &[5, 0, 0],
            1,
            vec![best(1, Role::Text, None, "a", 1)],
        ),
        word_file(
            "c.rs",
            FilePrior::Source,
            &[1, 1, 0],
            1,
            vec![best(1, Role::Text, None, "a b", 2)],
        ),
    ]);

    let output = text(&words(&["a", "b", "c"]), &scan);

    assert_eq!(
        output,
        "note: only 1 file holds all 3 words; files with fewer words follow (most words first)\n\
         files: 1 holds all 3 words, 2 hold some; 3 listed\n\
         a.rs  a=2 b=2 c=2\n\
         a.rs:1: [f] a b c\n\
         a.rs:2: [f] a b c\n\
         c.rs  a=1 b=1\n\
         c.rs:1: a b\n\
         b.rs  a=5\n\
         b.rs:1: a\n\
         total: 4 lines in 3 files hold a word; 364 files searched, 0 left out\n"
    );
}

#[test]
fn no_file_with_all_words_is_named_as_such() {
    let scan = scan_of(vec![word_file(
        "b.rs",
        FilePrior::Source,
        &[5, 0],
        1,
        vec![best(1, Role::Text, None, "a", 1)],
    )]);

    let output = text(&words(&["a", "b"]), &scan);

    assert_eq!(
        &lines(&output)[..2],
        [
            "note: no file holds all 2 words; files with fewer words follow (most words first)",
            "files: 0 hold all 2 words, 1 hold some; 1 listed",
        ]
    );
}

#[test]
fn the_word_view_lists_ten_files_by_default_and_counts_the_rest() {
    let files: Vec<FileScan> = (0..12)
        .map(|i| {
            word_file(
                &format!("f{i:02}.rs"),
                FilePrior::Source,
                &[1, 1],
                1,
                vec![best(1, Role::Ref, None, "a b", 2)],
            )
        })
        .collect();
    let scan = scan_of(files);

    let output = text(&words(&["a", "b"]), &scan);

    assert_eq!(
        output.lines().filter(|l| l.contains("  a=1 b=1")).count(),
        10
    );
    assert!(
        output.contains("not listed: 2 more files hold the words (--limit N lists more)\n"),
        "{output}"
    );
    assert!(
        output.contains("files: 12 hold all 2 words; 10 listed\n"),
        "{output}"
    );

    let layout = Layout {
        limit: Some(12),
        ..Layout::default()
    };
    let all = render_with(&words(&["a", "b"]), &scan, layout, Format::Text).stdout;
    assert_eq!(all.lines().filter(|l| l.contains("  a=1 b=1")).count(), 12);
    assert!(!all.contains("not listed:"), "{all}");
}

// ============================================================================
// Called definitions
// ============================================================================

fn linked_file(path: &str, called: &[(&str, u32)], defs: &[(&str, u32)]) -> FileScan {
    use crate::cmd::search::roles::{CalledName, WordDeclaration};
    let mut file = word_file(path, FilePrior::Source, &[1, 0], 1, Vec::new());
    file.links.called = called
        .iter()
        .map(|(name, line)| CalledName {
            name: (*name).to_owned(),
            line: *line,
        })
        .collect();
    file.links.defs = defs
        .iter()
        .map(|(name, line)| WordDeclaration {
            name: (*name).to_owned(),
            line: *line,
            first_line: line - 1,
            end_line: line + 2,
        })
        .collect();
    file
}

fn called_scan() -> ScanOutput {
    let mut first = linked_file("z.rs", &[("readBeta", 20), ("readAlpha", 4)], &[]);
    first.word_lines = vec![4, 4];
    let mut second = linked_file("a.rs", &[("readAlpha", 2)], &[]);
    second.word_lines = vec![1, 1];
    scan_of(vec![
        first,
        second,
        linked_file("b.rs", &[], &[("readAlpha", 10), ("readBeta", 30)]),
        linked_file("c.rs", &[], &[("readAlpha", 40)]),
    ])
}

fn called_layout() -> Layout {
    Layout {
        limit: Some(2),
        ..Layout::default()
    }
}

#[test]
fn the_word_view_lists_definitions_the_listed_source_files_call_once_each() {
    let scan = called_scan();
    let output = render_with(
        &words(&["read", "other"]),
        &scan,
        called_layout(),
        Format::Text,
    )
    .stdout;
    assert!(
        output.contains(
            "not listed: 2 more files hold the words (--limit N lists more)\n\
         called: 3 definitions that the listed files call hold a query word (by name)\n\
         def b.rs:9-12: readAlpha, called from z.rs:4\n\
         def c.rs:39-42: readAlpha, called from z.rs:4\n\
         def b.rs:29-32: readBeta, called from z.rs:20\n"
        ),
        "{output}"
    );
    assert_eq!(output.lines().filter(|l| l.starts_with("def ")).count(), 3);
}

#[test]
fn a_called_definition_in_a_listed_file_is_not_printed() {
    let mut scan = called_scan();
    let site = scan.files[1].links.defs[0].clone();
    scan.files[0].links.defs.push(site);
    let json = json_of(&words(&["read", "other"]), &scan, called_layout());
    let sites = json["called_definitions"]
        .as_array()
        .expect("called definitions array");
    assert_eq!(sites.len(), 3);
    assert!(sites.iter().all(|site| site["path"] != "a.rs"));
}

#[test]
fn called_definitions_past_the_display_cap_get_a_not_listed_line() {
    let scan = called_scan();
    let mut layout = called_layout();
    layout.limits.max_called_shown = 1;
    let query = words(&["read", "other"]);
    let output = render_with(&query, &scan, layout, Format::Text).stdout;
    assert!(
        output.contains(
            "called: 1 definitions that the listed files call hold a query word (by name)\n"
        ),
        "{output}"
    );
    assert!(output.contains("not listed: 2 more called definitions (display cap 1; narrow the pattern to see others)\n"), "{output}");
    let json = json_of(&query, &scan, layout);
    assert_eq!(json["called_definitions"].as_array().unwrap().len(), 1);
    assert!(json["notices"].as_array().unwrap().contains(&json!(
        "not listed: 2 more called definitions (display cap 1; narrow the pattern to see others)"
    )));
    layout.limits.max_called_shown = 0;
    let output = render_with(&query, &scan, layout, Format::Text).stdout;
    assert!(
        output.contains("not listed: 3 more called definitions"),
        "{output}"
    );
}

#[test]
fn the_name_link_caps_print_a_note_with_exact_counts_in_text_and_json() {
    let mut scan = called_scan();
    scan.files[0].links.called_dropped = 2;
    scan.files[1].links.called_dropped = 3;
    scan.files[1].links.defs_dropped = 4;
    scan.files[2].links.defs_dropped = 5;
    scan.files[3].links.long_names = 6;
    scan.caps = CapsHit {
        called_names: true,
        file_word_defs: true,
        all_word_defs: true,
        name_bytes: true,
        ..CapsHit::default()
    };
    let query = words(&["read", "other"]);
    let notes = [
        "5 called names are not stored (per-file called-name cap 32); narrow the pattern or read the source files with skim FILE --mode=full",
        "9 callable definitions are not stored (per-file word-definition cap 64, word-definition cap 5000); narrow the pattern or read the files with skim FILE --mode=signatures",
        "6 names exceed 256 bytes: call names with a query word, and declaration names and headings with or without one. Read the files with skim FILE --mode=full.",
    ];
    let output = render_with(&query, &scan, called_layout(), Format::Text).stdout;
    let json = json_of(&query, &scan, called_layout());
    for note in notes {
        assert!(output.contains(&format!("note: {note}\n")), "{output}");
        assert!(
            json["notices"].as_array().unwrap().contains(&json!(note)),
            "{json}"
        );
    }
    for (file_cap, all_cap, cause) in [
        (true, false, "per-file word-definition cap 64"),
        (false, true, "word-definition cap 5000"),
    ] {
        scan.caps.file_word_defs = file_cap;
        scan.caps.all_word_defs = all_cap;
        let output = render_with(&query, &scan, called_layout(), Format::Text).stdout;
        assert!(
            output.contains(&format!("9 callable definitions are not stored ({cause});")),
            "{output}"
        );
    }
}

#[test]
fn one_markdown_section_cut_has_a_singular_notice_in_text_and_json() {
    let mut scan = scan_of(vec![file(
        "guide.md",
        FilePrior::Docs,
        vec![record(3, Role::Text, None, "needle")],
    )]);
    scan.files[0].markdown_sections_not_shown = true;
    let query = pattern("needle");
    let note = "1 Markdown file has too many headings or headings that share a line; its sections are not shown";
    let layout = Layout {
        all: true,
        ..Layout::default()
    };
    let output = render_with(&query, &scan, layout, Format::Text);
    assert_eq!(output.stderr, [format!("skim search: {note}")]);
    assert!(!output.stdout.contains(note));
    assert_eq!(json_of(&query, &scan, layout)["notices"], json!([note]));
}

#[test]
fn markdown_section_notes_count_only_files_with_match_lines_on_the_page() {
    let mut scan = scan_of(
        ["a.md", "b.md", "c.md"]
            .map(|path| {
                file(
                    path,
                    FilePrior::Docs,
                    vec![record(3, Role::Text, None, "needle")],
                )
            })
            .into(),
    );
    scan.files[0].markdown_sections_not_shown = true;
    scan.files[1].markdown_sections_not_shown = true;
    let query = pattern("needle");
    for (offset, path, count) in [(0, "a.md", 1), (1, "b.md", 1), (2, "c.md", 0)] {
        let layout = Layout {
            all: true,
            limit: Some(1),
            offset,
            ..Layout::default()
        };
        let output = render_with(&query, &scan, layout, Format::Text);
        let json = json_of(&query, &scan, layout);
        assert!(output.stdout.contains(&format!("{path}:3: needle")));
        assert_eq!(json["files"][0]["path"], path);
        let text_note = output
            .stderr
            .iter()
            .find(|line| line.contains("sections are not shown"));
        let json_note = json["notices"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|value| {
                value
                    .as_str()
                    .filter(|line| line.contains("sections are not shown"))
            });
        assert_eq!(
            text_note.map(|line| line.trim_start_matches("skim search: ")),
            json_note
        );
        if count == 0 {
            assert!(json_note.is_none(), "{path}: {json}");
        } else {
            assert!(
                json_note.unwrap().starts_with("1 Markdown file has"),
                "{path}: {json}"
            );
        }
    }
}

#[test]
fn markdown_section_notes_do_not_count_text_roles_only_summarized_in_other() {
    let mut scan = scan_of(vec![file(
        "guide.md",
        FilePrior::Docs,
        vec![record(3, Role::Text, None, "needle")],
    )]);
    scan.files[0].markdown_sections_not_shown = true;
    let output = render_with(&pattern("needle"), &scan, Layout::default(), Format::Text);
    assert!(output.stdout.contains("other: 1 text"), "{}", output.stdout);
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
}

#[test]
fn markdown_section_notes_do_not_count_files_with_no_stored_match_lines() {
    let mut scan = scan_of(vec![file(
        "guide.md",
        FilePrior::Docs,
        vec![record(3, Role::Text, None, "needle")],
    )]);
    scan.files[0].markdown_sections_not_shown = true;
    scan.files[0].records.clear();
    scan.caps.stored_lines = true;
    let query = pattern("needle");
    let layout = Layout {
        all: true,
        ..Layout::default()
    };
    let output = render_with(&query, &scan, layout, Format::Text);
    let json = json_of(&query, &scan, layout);
    assert_eq!(json["files"][0]["occurrences"], json!([]));
    assert!(
        !output
            .stderr
            .iter()
            .any(|line| line.contains("sections are not shown")),
        "{:?}",
        output.stderr
    );
    assert!(
        !json["notices"]
            .to_string()
            .contains("sections are not shown"),
        "{json}"
    );
}

fn unlabel_called_file(scan: &mut ScanOutput, reason: Unlabelled) {
    let file = file_named_mut(scan, "c.rs");
    file.unlabelled = Some(reason);
    file.links = Default::default();
    scan.parse.unlabelled_files = 1;
    scan.parse.by_reason.insert(reason, 1);
}

fn call_gamma(scan: &mut ScanOutput) {
    file_named_mut(scan, "a.rs")
        .links
        .called
        .push(crate::cmd::search::roles::CalledName {
            name: "readGamma".to_owned(),
            line: 50,
        });
}

#[test]
fn called_names_with_no_definition_and_one_unlabelled_file_get_a_singular_note() {
    let mut scan = called_scan();
    file_named_mut(&mut scan, "c.rs").links.defs[0].name = "readGamma".to_owned();
    call_gamma(&mut scan);
    let query = words(&["read", "other"]);
    let parsed = json_of(&query, &scan, called_layout());
    assert!(
        parsed["called_definitions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|site| site["path"] == "c.rs" && site["name"] == "readGamma"),
        "{parsed}"
    );
    unlabel_called_file(&mut scan, Unlabelled::Budget);
    let note = "1 called name has no definition in the parsed files; 1 matched file has no labels; narrow the pattern to label more files";
    let output = render_with(&query, &scan, called_layout(), Format::Text).stdout;
    assert!(output.contains(&format!("note: {note}\n")), "{output}");
    assert!(
        json_of(&query, &scan, called_layout())["notices"]
            .as_array()
            .unwrap()
            .contains(&json!(note))
    );
}

#[test]
fn called_names_with_definitions_get_no_unlabelled_name_note() {
    let mut scan = called_scan();
    unlabel_called_file(&mut scan, Unlabelled::Budget);
    let query = words(&["read", "other"]);
    let output = render_with(&query, &scan, called_layout(), Format::Text).stdout;
    assert!(output.contains("1 matched file has no labels"), "{output}");
    assert!(!output.contains("in the parsed files"), "{output}");
    let value = json_of(&query, &scan, called_layout());
    assert!(
        value["notices"]
            .as_array()
            .unwrap()
            .iter()
            .all(|note| !note.as_str().unwrap().contains("in the parsed files")),
        "{value}"
    );
}

#[test]
fn called_names_with_a_parse_cap_get_no_budget_remedy() {
    let mut scan = called_scan();
    unlabel_called_file(&mut scan, Unlabelled::ParseCap);
    call_gamma(&mut scan);
    let query = words(&["read", "other"]);
    let output = render_with(&query, &scan, called_layout(), Format::Text).stdout;
    assert!(
        output.contains("1 called name has no definition"),
        "{output}"
    );
    assert!(
        !output.contains("narrow the pattern to label more files"),
        "{output}"
    );
    let value = json_of(&query, &scan, called_layout());
    assert!(
        value["notices"].as_array().unwrap().iter().all(|note| !note
            .as_str()
            .unwrap()
            .contains("narrow the pattern to label more files")),
        "{value}"
    );
}

#[test]
fn called_names_with_word_definition_caps_say_no_stored_definition() {
    let mut scan = called_scan();
    unlabel_called_file(&mut scan, Unlabelled::Budget);
    call_gamma(&mut scan);
    file_named_mut(&mut scan, "b.rs").links.defs_dropped = 1;
    let query = words(&["read", "other"]);
    for (file_cap, all_cap) in [(true, false), (false, true)] {
        scan.caps.file_word_defs = file_cap;
        scan.caps.all_word_defs = all_cap;
        let note = "1 called name has no stored definition in the parsed files; 1 matched file has no labels; narrow the pattern to label more files";
        let output = render_with(&query, &scan, called_layout(), Format::Text).stdout;
        assert!(output.contains(&format!("note: {note}\n")), "{output}");
        let value = json_of(&query, &scan, called_layout());
        assert!(
            value["notices"].as_array().unwrap().contains(&json!(note)),
            "{value}"
        );
    }
}

#[test]
fn called_names_and_paths_are_escaped_and_quoted() {
    let name = "read\u{202e}\u{7f}";
    let mut caller = linked_file("z\u{7f}.rs", &[(name, 4)], &[]);
    caller.word_lines = vec![1, 1];
    let scan = scan_of(vec![
        caller,
        linked_file("b\u{202e}.rs", &[], &[(name, 10)]),
    ]);
    let layout = Layout {
        limit: Some(1),
        ..Layout::default()
    };
    let output = render_with(&words(&["read", "other"]), &scan, layout, Format::Text).stdout;
    assert!(
        output.contains(
            "def \"b\\342\\200\\256.rs\":9-12: read\\u{202e}\\x7F, called from \"z\\177.rs\":4\n"
        ),
        "{output}"
    );
    assert!(!output.contains(['\u{202e}', '\u{7f}']));
}

#[test]
fn json_called_definitions_match_the_text_block_and_add_no_file_row() {
    let scan = called_scan();
    let query = words(&["read", "other"]);
    let value = json_of(&query, &scan, called_layout());
    assert_eq!(
        value["called_definitions"],
        json!([
            {"name":"readAlpha", "path":"b.rs", "line":10, "first_line":9, "end_line":12, "caller":{"path":"z.rs", "line":4}},
            {"name":"readAlpha", "path":"c.rs", "line":40, "first_line":39, "end_line":42, "caller":{"path":"z.rs", "line":4}},
            {"name":"readBeta", "path":"b.rs", "line":30, "first_line":29, "end_line":32, "caller":{"path":"z.rs", "line":20}},
        ])
    );
    let mut without = scan.clone();
    for file in &mut without.files {
        file.links = Default::default();
    }
    let original = json_of(&query, &without, called_layout());
    for key in [
        "files",
        "total_lines",
        "total_files",
        "cost",
        "parse",
        "definitions",
    ] {
        assert_eq!(value[key], original[key], "{key}");
    }
}

#[test]
fn called_definitions_use_only_source_callers_on_the_current_page_and_exact_names() {
    let mut scan = called_scan();
    let mut layout = called_layout();
    layout.offset = 1;
    layout.limit = Some(1);
    let query = words(&["read", "other"]);
    let value = json_of(&query, &scan, layout);
    assert_eq!(
        value["called_definitions"],
        json!([
            {"name":"readAlpha", "path":"b.rs", "line":10, "first_line":9, "end_line":12, "caller":{"path":"a.rs", "line":2}},
            {"name":"readAlpha", "path":"c.rs", "line":40, "first_line":39, "end_line":42, "caller":{"path":"a.rs", "line":2}},
        ]),
        "the caller on this page supplies both definitions; {value}"
    );
    file_named_mut(&mut scan, "a.rs").links.called[0].name = "READALPHA".to_owned();
    let value = json_of(&query, &scan, layout);
    assert_eq!(
        value["called_definitions"],
        json!([]),
        "exact names only; {value}"
    );
    let caller = file_named_mut(&mut scan, "a.rs");
    caller.links.called[0].name = "readAlpha".to_owned();
    caller.prior = FilePrior::Test;
    let value = json_of(&words(&["read", "other"]), &scan, layout);
    assert_eq!(
        value["called_definitions"],
        json!([]),
        "test callers excluded; {value}"
    );
}

#[test]
fn calls_on_one_line_keep_callee_order_before_definition_path_order() {
    let mut scan = called_scan();
    let caller = &mut scan.files[3];
    caller.links.called[0].line = 4;
    let value = json_of(&words(&["read", "other"]), &scan, called_layout());
    assert_eq!(value["called_definitions"][0]["name"], "readBeta");
}

#[cfg(unix)]
#[test]
fn both_called_definition_paths_mark_invalid_utf8_as_lossy() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt as _;
    let mut scan = called_scan();
    scan.files[3].path = PathBuf::from(OsString::from_vec(b"z\xff.rs".to_vec()));
    scan.files[1].path = PathBuf::from(OsString::from_vec(b"b\xfe.rs".to_vec()));
    let query = words(&["read", "other"]);
    let output = render_with(&query, &scan, called_layout(), Format::Text).stdout;
    assert!(
        output.contains("def \"b\\376.rs\":9-12: readAlpha, called from \"z\\377.rs\":4\n"),
        "{output}"
    );
    let value = json_of(&query, &scan, called_layout());
    let first = &value["called_definitions"][0];
    assert_eq!(first["path"], "b\u{fffd}.rs");
    assert_eq!(first["path_lossy"], true);
    assert_eq!(first["caller"]["path"], "z\u{fffd}.rs");
    assert_eq!(first["caller"]["path_lossy"], true);
}

// ============================================================================
// No match
// ============================================================================

#[test]
fn a_query_with_no_match_prints_nothing_on_stdout_and_one_line_on_stderr() {
    let scan = scan_of(Vec::new());

    for format in [Format::Text, Format::FilesWithMatches, Format::Counts] {
        let rendered = render_with(&pattern("zzz"), &scan, Layout::default(), format);
        assert_eq!(rendered.stdout, "", "{format:?}");
        assert_eq!(
            rendered.stderr,
            ["skim search: no match for \"zzz\" (364 files searched, 0 left out)"]
        );
    }
}

#[test]
fn a_literal_with_regex_characters_gets_the_hint_and_a_regex_does_not() {
    let scan = scan_of(Vec::new());
    let mut query = pattern("a.b");

    let line = no_match_line(&query, &scan);
    assert_eq!(
        line,
        "skim search: no match for \"a.b\" (364 files searched, 0 left out); \
         the pattern is a literal, use -E for a regex"
    );

    query.mode = MatchMode::Regex;
    assert!(!no_match_line(&query, &scan).contains("literal"));
}

#[test]
fn a_query_with_a_control_character_prints_escaped_in_the_no_match_line() {
    let line = no_match_line(&pattern("a\u{1b}b"), &scan_of(Vec::new()));

    assert!(!line.contains('\u{1b}'), "{line:?}");
}

// ============================================================================
// JSON
// ============================================================================

fn json_of(query: &QueryInfo, scan: &ScanOutput, layout: Layout) -> Value {
    let rendered = render_with(query, scan, layout, Format::Json);
    assert!(rendered.stdout.ends_with('\n'), "{}", rendered.stdout);
    assert_eq!(rendered.stdout.matches('\n').count(), 1, "one line");
    serde_json::from_str(rendered.stdout.trim_end()).unwrap()
}

#[test]
fn the_json_output_is_one_object_with_the_documented_keys() {
    let scan = scan_of(vec![
        file(
            "src/workers/launch.ts",
            FilePrior::Source,
            vec![
                definition(
                    302,
                    302,
                    361,
                    "launchWorker",
                    "export const launchWorker = async (",
                ),
                record(310, Role::Comment, Some("launchWorker"), "// launchWorker"),
            ],
        ),
        call_file("src/commands/worker.ts", FilePrior::Source, &[4]),
    ]);

    let value = json_of(&pattern("launchWorker"), &scan, Layout::default());

    let keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "query",
            "match_mode",
            "case",
            "view",
            "total_lines",
            "total_files",
            "has_more",
            "definitions",
            "called_definitions",
            "files",
            "searched_files",
            "left_out",
            "parse",
            "cost",
            "notices",
            "duration_ms",
        ]
    );
    assert_eq!(value["match_mode"], "literal");
    assert_eq!(value["case"], "sensitive");
    assert_eq!(value["view"], "labelled");
    assert_eq!(value["total_lines"], 3);
    assert_eq!(value["total_files"], 2);
    assert_eq!(value["has_more"], false);
    assert_eq!(value["duration_ms"], 21);
    assert_eq!(value["definitions"]["count"], 1);
    assert_eq!(value["definitions"]["at_least"], false);
    assert_eq!(
        value["definitions"]["sites"][0],
        json!({
            "path": "src/workers/launch.ts",
            "line": 302,
            "first_line": 302,
            "end_line": 361,
            "holder": "launchWorker",
        })
    );
    let first = &value["files"][0];
    assert_eq!(first["path"], "src/workers/launch.ts");
    assert_eq!(first["rank"], 1);
    assert_eq!(first["prior"], "source");
    assert_eq!(first["labelled"], true);
    assert_eq!(first["line_count"], 2);
    assert_eq!(first["roles"]["def"], 1);
    assert_eq!(first["roles"]["comment"], 1);
    assert_eq!(first["occurrences"][0]["role"], "def");
    assert_eq!(first["occurrences"][1]["holder_range"], json!([310, 310]));
    assert_eq!(first["occurrences_elided"], 0);
    assert_eq!(value["left_out"]["outside_root"], 0);
    assert_eq!(value["notices"], json!([]));
}

#[test]
fn the_json_score_never_increases_down_the_files_and_rank_counts_from_one() {
    let scan = scan_of(vec![
        call_file("a.rs", FilePrior::Test, &[1]),
        call_file("b.rs", FilePrior::Source, &[1, 2, 3]),
        file(
            "c.rs",
            FilePrior::Source,
            vec![definition(1, 1, 2, "x", "fn x()")],
        ),
        file(
            "d.rs",
            FilePrior::Docs,
            vec![record(1, Role::Text, None, "x")],
        ),
    ]);

    let value = json_of(&pattern("x"), &scan, Layout::default());

    let scores: Vec<f64> = value["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["score"].as_f64().unwrap())
        .collect();
    assert!(scores.windows(2).all(|w| w[0] >= w[1]), "{scores:?}");
    let ranks: Vec<u64> = value["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["rank"].as_u64().unwrap())
        .collect();
    assert_eq!(ranks, [1, 2, 3, 4]);
    assert_eq!(value["files"][0]["path"], "c.rs");
}

#[test]
fn a_json_limit_keeps_the_first_files_and_sets_has_more() {
    let scan = scan_of(vec![
        call_file("a.rs", FilePrior::Source, &[1]),
        call_file("b.rs", FilePrior::Source, &[1, 2]),
        call_file("c.rs", FilePrior::Source, &[1, 2, 3]),
    ]);
    let all = json_of(&pattern("call"), &scan, Layout::default());
    let all_paths: Vec<&str> = all["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();

    let layout = Layout {
        limit: Some(2),
        ..Layout::default()
    };
    let page = json_of(&pattern("call"), &scan, layout);
    let page_paths: Vec<&str> = page["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(page_paths, all_paths[..2]);
    assert_eq!(page["has_more"], true);
    assert_eq!(page["total_files"], 3);

    let layout = Layout {
        limit: Some(2),
        offset: 2,
        ..Layout::default()
    };
    let last = json_of(&pattern("call"), &scan, layout);
    assert_eq!(last["files"][0]["path"], all_paths[2]);
    assert_eq!(last["files"][0]["rank"], 3);
    assert_eq!(last["has_more"], false);
}

#[test]
fn word_pages_match_the_full_list_when_only_one_file_can_parse() {
    use crate::cmd::search::{args, build_query, scan, universe};

    let dir = tempfile::tempdir().unwrap();
    for (path, source) in [
        ("a.rs", "// fetch data\n// fetch data\n"),
        ("z_fetch.rs", "fn fetch_data() {}\n"),
        ("partial.rs", "// data\n"),
    ] {
        std::fs::write(dir.path().join(path), source).unwrap();
    }
    let args::SearchAction::Query(flags) = args::parse_flags(&["fetch data".to_owned()]).unwrap()
    else {
        panic!("expected query flags");
    };
    let (query, info) = build_query(&flags).unwrap();
    let config = scan::ScanConfig {
        root: dir.path(),
        query: &query,
        limits: Limits {
            parse_files: 1,
            new_places: 0,
            ..Limits::default()
        },
        context: 0,
        definition_mode: DefinitionMode::Ordinary,
    };
    let scan = scan::count(&config, universe::list_universe(dir.path()).unwrap())
        .unwrap()
        .label();
    let render_page = |limit, offset, listed| {
        let layout = Layout {
            limit,
            offset,
            limits: config.limits,
            ..Layout::default()
        };
        let note = format!(
            "2 matched files have no labels (parse budget: 1 file or 32 MiB); \
             {listed} no definition or section name"
        );
        let output = render_with(&info, &scan, layout, Format::Text).stdout;
        let json = json_of(&info, &scan, layout);
        assert!(output.contains(&format!("note: {note}\n")), "{output}");
        // Only the first page of one file has a file with all words after it.
        let mut notices = vec![note];
        if limit == Some(1) && offset == 0 {
            notices.insert(
                0,
                "not listed: 1 more file holds all 2 words (--limit 2 lists it)".to_owned(),
            );
            assert!(output.contains(&format!("\n{}\n", notices[0])), "{output}");
        }
        assert_eq!(json["notices"], json!(notices), "{json}");
        json
    };

    let full = render_page(None, 0, "2 listed files show");
    let files = full["files"].as_array().unwrap();
    assert_eq!(
        files
            .iter()
            .map(|f| f["path"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["z_fetch.rs", "a.rs", "partial.rs"]
    );
    assert_eq!(full["parse"]["budget_hit"], true);
    assert_eq!(files[0]["definition"]["name"], "fetch_data");
    assert_eq!(files[0]["score"], 3.0);
    assert_eq!(files[1]["labelled"], false);
    assert_eq!(files[2]["labelled"], false);
    render_page(Some(2), 0, "1 listed file shows");
    for (offset, (file, listed)) in files
        .iter()
        .zip([
            "0 listed files show",
            "1 listed file shows",
            "1 listed file shows",
        ])
        .enumerate()
    {
        let page = render_page(Some(1), offset, listed);
        assert_eq!(
            page["files"].as_array().unwrap(),
            std::slice::from_ref(file)
        );
        assert_eq!(page["has_more"], offset + 1 < files.len());
    }
}

#[test]
fn json_counts_the_lines_it_does_not_list() {
    let mut a = call_file("a.rs", FilePrior::Source, &[1, 2]);
    a.lines = 6;
    let scan = scan_of(vec![a]);

    let value = json_of(&pattern("call"), &scan, Layout::default());

    assert_eq!(value["files"][0]["line_count"], 6);
    assert_eq!(value["files"][0]["occurrences_elided"], 4);
}

#[test]
fn json_carries_the_notices_of_the_text_output() {
    let mut scan = scan_of(vec![call_file("a.rs", FilePrior::Source, &[1])]);
    scan.parse.unlabelled_files = 1;
    scan.parse.budget_hit = true;
    scan.parse.by_reason.insert(Unlabelled::Budget, 1);
    scan.context_hidden = 3;

    let value = json_of(&pattern("call"), &scan, Layout::default());

    assert_eq!(
        value["notices"],
        json!([
            "1 matched file has no labels (parse budget: 500 files or 32 MiB); \
             their lines are under \"unlabelled\"",
            "3 context lines are not shown (context cap 100000)",
        ])
    );
    assert_eq!(value["parse"]["budget_hit"], true);
    assert_eq!(value["parse"]["unlabelled_files"], 1);
    assert_eq!(value["definitions"]["at_least"], true);
}

#[test]
fn json_of_a_query_with_no_match_has_zero_lines_and_an_empty_list() {
    let scan = scan_of(Vec::new());

    let rendered = render_with(&pattern("zzz"), &scan, Layout::default(), Format::Json);

    let value: Value = serde_json::from_str(rendered.stdout.trim_end()).unwrap();
    assert_eq!(value["total_lines"], 0);
    assert_eq!(value["files"], json!([]));
    assert_eq!(rendered.stderr.len(), 1);
}

#[cfg(unix)]
#[test]
fn json_marks_a_path_that_is_not_utf8_as_lossy_and_still_parses() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let path = PathBuf::from(OsStr::from_bytes(b"caf\xe9.rs"));
    let scan = scan_of(vec![file(
        path,
        FilePrior::Source,
        vec![definition(1, 1, 2, "f", "fn f()")],
    )]);

    let value = json_of(&pattern("f"), &scan, Layout::default());

    assert_eq!(value["files"][0]["path_lossy"], true);
    assert_eq!(value["files"][0]["path"], "caf\u{fffd}.rs");
    assert_eq!(value["definitions"]["sites"][0]["path_lossy"], true);
}

#[test]
fn json_of_the_word_view_adds_the_words_and_their_counts() {
    let scan = scan_of(vec![word_file(
        "a.rs",
        FilePrior::Source,
        &[2, 1],
        2,
        vec![best(3, Role::Ref, Some("f"), "a b", 2)],
    )]);

    let value = json_of(&words(&["a", "b"]), &scan, Layout::default());

    assert_eq!(value["view"], "words");
    assert_eq!(value["match_mode"], "words");
    assert_eq!(value["words"], json!(["a", "b"]));
    assert_eq!(value["files_with_all_words"], 1);
    assert_eq!(value["files"][0]["words_matched"], 2);
    assert_eq!(value["files"][0]["words_total"], 2);
    assert_eq!(value["files"][0]["word_counts"], json!([2, 1]));
}

#[test]
fn an_error_is_one_json_object_with_an_error_key() {
    let line = json_error("bad \"flag\"\n");

    let value: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(value, json!({ "error": "bad \"flag\"\n" }));
    assert!(!line.contains('\n'));
}

#[test]
fn the_match_modes_have_the_json_names() {
    let names: Vec<&str> = [
        MatchMode::Literal,
        MatchMode::Word,
        MatchMode::Regex,
        MatchMode::Words,
    ]
    .iter()
    .map(|m| m.key())
    .collect();

    assert_eq!(names, ["literal", "word", "regex", "words"]);
}

fn markdown_record(source: &str, line: u32, role: Role, text: &str) -> Record {
    let labels =
        crate::cmd::search::roles::Labels::new(source, rskim_core::Language::Markdown, "md")
            .unwrap();
    Record {
        holder: labels.holder(source.find(text).unwrap()),
        ..record(line, role, None, text)
    }
}

#[test]
fn markdown_empty_headings_omit_only_the_text_prefix() {
    for heading in ["#", "#  ", "## ###"] {
        let source = format!("{heading}\n\nbody alpha\n");
        let record = markdown_record(&source, 3, Role::Text, "body alpha");
        let json = occurrence_json(&record, false);

        assert_eq!(
            match_line("a.md", &record, false),
            "a.md:3: body alpha",
            "{heading:?}"
        );
        assert_eq!(json["holder"], "");
        assert_eq!(json["holder_range"], json!([1, 3]));
    }
}

#[test]
fn markdown_setext_rows_omit_the_prefix_but_the_first_body_row_keeps_it() {
    let source = "Title alpha\nmore alpha\n==========\nbody alpha\n";
    for (line, role, text, expected) in [
        (1, Role::Text, "Title alpha", "a.md:1: Title alpha"),
        (2, Role::Partial, "more alpha", "a.md:2: more alpha"),
        (3, Role::Text, "==========", "a.md:3: =========="),
        (
            4,
            Role::Text,
            "body alpha",
            "a.md:4: [Title alpha] body alpha",
        ),
    ] {
        let record = markdown_record(source, line, role, text);
        let json = occurrence_json(&record, false);

        assert_eq!(match_line("a.md", &record, false), expected);
        assert_eq!(json["holder"], "Title alpha");
        assert_eq!(json["holder_range"], json!([1, 4]));
    }
}

#[test]
fn markdown_word_view_omits_the_prefix_on_a_later_heading_row() {
    let source = "Title\nalpha beta\n==========\nbody alpha beta\n";
    let records = [(2, "alpha beta"), (4, "body alpha beta")].map(|(line, text)| Record {
        distinct_words: 2,
        ..markdown_record(source, line, Role::Text, text)
    });
    let scan = scan_of(vec![word_file(
        "a.md",
        FilePrior::Docs,
        &[2, 2],
        2,
        records.into(),
    )]);

    let output = text(&words(&["alpha", "beta"]), &scan);

    assert!(
        output.contains("\na.md:2: alpha beta\na.md:4: [Title] body alpha beta\n"),
        "{output}"
    );
}

#[test]
fn code_call_prefixes_keep_the_holder_on_its_first_line_and_top_without_one() {
    let inside = record(1, Role::Call, Some("run"), "fn run() { call(); }");
    let top = record(2, Role::Call, None, "call();");

    assert_eq!(
        match_line("a.rs", &inside, false),
        "a.rs:1: [run] fn run() { call(); }"
    );
    assert_eq!(match_line("a.rs", &top, false), "a.rs:2: [top] call();");
}

#[test]
fn both_formats_page_the_same_exact_then_counted_list() {
    use crate::cmd::search::{args, build_query, scan, universe};

    let dir = tempfile::tempdir().unwrap();
    let example = [
        ("a.txt", "the Cache Buffer\n"),
        ("b.txt", "the Cache Buffer\n"),
        ("c.txt", "Cache\n"),
        ("d.txt", "cache buffer\n"),
        ("e.txt", "cache buffer\n"),
        ("f.txt", "cache buffer\n"),
    ];
    for (path, text) in example {
        std::fs::write(dir.path().join(path), text).unwrap();
    }
    let args::SearchAction::Query(flags) = args::parse_flags(&["the Cache Buffer".into()]).unwrap()
    else {
        panic!("expected query flags");
    };
    let (query, info) = build_query(&flags).unwrap();
    let config = scan::ScanConfig {
        root: dir.path(),
        query: &query,
        limits: Limits::default(),
        context: 0,
        definition_mode: DefinitionMode::Ordinary,
    };
    let scan = scan::count(&config, universe::list_universe(dir.path()).unwrap())
        .unwrap()
        .label();
    for (index, slice) in example.chunks(2).enumerate() {
        let layout = Layout {
            limit: Some(2),
            offset: index * 2,
            ..Layout::default()
        };
        let expected: Vec<_> = slice.iter().map(|(path, _)| *path).collect();
        let json = json_of(&info, &scan, layout);
        let paths: Vec<_> = json["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, expected);
        let text = render_with(&info, &scan, layout, Format::Text).stdout;
        let paths: Vec<_> = text
            .lines()
            .filter_map(|line| {
                let (path, _) = line.split_once("  ")?;
                example
                    .iter()
                    .any(|(file, _)| *file == path)
                    .then_some(path)
            })
            .collect();
        assert_eq!(paths, expected);
    }
}

// ============================================================================
// The word rule: ignored words, mixed pages, called pointers
// ============================================================================

fn word_scan(files: &[(&str, &str)], args: &[&str]) -> (QueryInfo, ScanOutput) {
    scan_tree(files, args, DefinitionMode::Ordinary)
}

fn limited(limit: usize, offset: usize) -> Layout {
    Layout {
        limit: Some(limit),
        offset,
        ..Layout::default()
    }
}

#[test]
fn the_header_and_json_name_the_counted_and_the_ignored_words() {
    let files = ["a.rs", "b.rs", "c.rs", "d.rs"].map(|path| (path, "// parse json\n"));
    let (query, scan) = word_scan(&files, &["the Parse of JSON The"]);

    let output = text(&query, &scan);
    assert!(
        output.starts_with("files: 4 hold all 2 words (ignored: the, of); 4 listed\n"),
        "{output}"
    );
    let json = json_of(&query, &scan, Layout::default());
    assert_eq!(json["words"], json!(["Parse", "JSON"]));
    assert_eq!(json["ignored_words"], json!(["the", "of"]));
    assert_eq!(json["case"], "insensitive");
    assert_eq!(json["files_with_all_words"], 4);
    assert_eq!(json["files"][0]["word_counts"], json!([1, 1]));
    assert_eq!(json["files"][0]["words_matched"], 2);
    assert_eq!(json["files"][0]["words_total"], 2);

    let (query, scan) = word_scan(&files, &["parse json"]);
    let output = text(&query, &scan);
    assert!(
        output.starts_with("files: 4 hold all 2 words; 4 listed\n"),
        "{output}"
    );
    let json = json_of(&query, &scan, Layout::default());
    assert_eq!(json["ignored_words"], json!([]));

    let (query, scan) = word_scan(&files, &["-S", "the parse json"]);
    let output = text(&query, &scan);
    assert!(!output.contains("ignored"), "{output}");
    let json = json_of(&query, &scan, Layout::default());
    assert_eq!(json.get("ignored_words"), None);
}

#[test]
fn a_no_match_line_and_a_path_list_name_the_ignored_words() {
    let (query, scan) = word_scan(&[("a.rs", "// the\n")], &["the zebra cache"]);
    let output = render_with(&query, &scan, Layout::default(), Format::Text);
    assert_eq!(
        output.stderr,
        [
            "skim search: no match for \"the zebra cache\" (1 files searched, 0 left out; ignored: the)"
        ]
    );

    let (query, scan) = word_scan(&[("a.rs", "// zebra cache\n")], &["the zebra cache"]);
    let output = render_with(&query, &scan, Layout::default(), Format::FilesWithMatches);
    assert_eq!(
        output.stderr,
        [
            "skim search: total: 1 file holds all 2 words; 1 files searched, 0 left out; ignored: the"
        ]
    );
}

#[test]
fn a_path_list_of_words_names_only_the_full_files_and_counts_the_others() {
    let files = [
        ("z.rs", "// zebra\nfn cache() {}\n"),
        ("a.rs", "// Zebra cache\n"),
        ("some.rs", "// zebra\n"),
        ("none.rs", "// other\n"),
    ];
    for flags in [&["zebra cache"][..], &["-i", "zebra cache"]] {
        let (query, scan) = word_scan(&files, flags);
        let output = render_with(&query, &scan, Layout::default(), Format::FilesWithMatches);
        assert_eq!(output.stdout, "a.rs\nz.rs\n", "{flags:?}");
        assert_eq!(
            output.stderr,
            [
                "skim search: total: 2 files hold all 2 words; not listed: 1 file holds only some \
                 (without -l, skim can list them too); 4 files searched, 0 left out"
            ],
            "{flags:?}"
        );
    }
}

/// `p.rs` is the one file of the exact words. The three others hold all counted
/// words with capital letters, so they come after it.
const MIXED: [(&str, &str); 4] = [
    ("f1.rs", "// Alpha Beta\n"),
    ("f2.rs", "// Alpha Beta\n"),
    ("f3.rs", "// Alpha Beta\n"),
    ("p.rs", "// alpha the\n"),
];

#[test]
fn a_page_with_a_weaker_file_says_so_and_claims_no_order_that_it_breaks() {
    let (query, scan) = word_scan(&MIXED, &["alpha the beta"]);
    let output = text(&query, &scan);
    assert!(
        output.starts_with(
            "note: 3 files hold all 2 words; files with fewer words are listed too\n\
             files: 3 hold all 2 words (ignored: the); 4 listed\n\
             p.rs  alpha=1\n"
        ),
        "{output}"
    );

    // With no weaker file on the page, there is nothing to say.
    let output = render_with(&query, &scan, limited(3, 1), Format::Text).stdout;
    assert!(
        output.starts_with("files: 3 hold all 2 words (ignored: the); 3 listed\n"),
        "{output}"
    );
}

#[test]
fn full_files_after_a_page_get_their_count_and_the_limit_that_lists_them() {
    let (query, scan) = word_scan(&MIXED, &["alpha the beta"]);

    let layout = limited(2, 0);
    let output = render_with(&query, &scan, layout, Format::Text).stdout;
    let note = "not listed: 2 more files hold all 2 words (--limit 4 lists them)";
    assert!(
        output.contains(&format!("2 listed\n{note}\np.rs  alpha=1\n")),
        "{output}"
    );
    assert_eq!(output.matches("not listed:").count(), 1, "{output}");
    let json = json_of(&query, &scan, layout);
    assert_eq!(json["notices"], json!([note]));
    assert_eq!(json["has_more"], true);

    // The stated limit lists them.
    let output = render_with(&query, &scan, limited(4, 0), Format::Text).stdout;
    assert!(output.contains("f3.rs  "), "{output}");
    assert!(!output.contains("not listed:"), "{output}");

    // Files before the offset are not missing.
    let output = render_with(&query, &scan, limited(1, 2), Format::Text).stdout;
    assert!(
        output.contains("\nnot listed: 1 more file holds all 2 words (--limit 2 lists it)\n"),
        "{output}"
    );
    let output = render_with(&query, &scan, limited(2, 2), Format::Text).stdout;
    assert!(!output.contains("not listed:"), "{output}");
}

/// The usual view of a page of `MIXED`, cut after `files` file blocks.
fn mixed_cut(limit: usize, files: usize) -> String {
    let (query, scan) = word_scan(&MIXED, &["alpha the beta"]);
    let report = Report {
        query: &query,
        scan: &scan,
        layout: limited(limit, 0),
        duration_ms: 0,
    };
    let view = usual_view(&report, &[]);
    let prefix = (0..view.len())
        .filter(|&at| view.groups.items[at].word_file)
        .nth(files - 1)
        .unwrap()
        + 1;
    let mut out = String::new();
    view.write_prefix(&mut out, prefix);
    out
}

#[test]
fn a_cut_page_counts_the_full_files_it_drops_and_names_each_limit() {
    // The page is `p.rs` (weaker), then the full files.
    for (limit, files, note) in [
        (
            4,
            3,
            Some("1 more file holds all 2 words (a larger --tokens N lists it)"),
        ),
        (
            4,
            1,
            Some("3 more files hold all 2 words (a larger --tokens N lists them)"),
        ),
        (
            3,
            2,
            Some(
                "2 more files hold all 2 words (1 needs a larger --tokens N; 1 needs --limit 4 too)",
            ),
        ),
        (
            2,
            1,
            Some(
                "3 more files hold all 2 words (1 needs a larger --tokens N; 2 need --limit 4 too)",
            ),
        ),
        (
            2,
            2,
            Some("2 more files hold all 2 words (--limit 4 lists them)"),
        ),
        (4, 4, None),
    ] {
        let cut = mixed_cut(limit, files);
        let notes: Vec<&str> = cut
            .lines()
            .filter_map(|line| line.strip_prefix("not listed: "))
            .collect();
        assert_eq!(notes, note.into_iter().collect::<Vec<_>>(), "{cut}");
        if let Some(note) = note {
            assert!(
                cut.contains(&format!("; {files} listed\nnot listed: {note}\np.rs  ")),
                "the note follows the files line: {cut}"
            );
        }
    }
}

#[test]
fn a_cut_page_offers_no_flag_that_the_token_limit_refuses() {
    let unlisted = UnlistedFull {
        words: 2,
        offset: 0,
        page: vec![true; 10],
        after: Some((MAX_LIMIT, 10, MAX_LIMIT + 9)),
    };
    let note = unlisted.note(8).unwrap();
    assert!(
        note.ends_with(&format!(
            "(2 need a larger --tokens N; {MAX_LIMIT} need --offset 10 without --tokens)"
        )),
        "{note}"
    );
}

#[test]
fn a_page_counts_the_full_and_the_weaker_files_after_it_apart() {
    let files = [
        ("f1.rs", "// Alpha Beta\n"),
        ("f2.rs", "// Beta Alpha\n"),
        ("p.rs", "// alpha the\n"),
        ("r.rs", "// Alpha\n"),
    ];
    let (query, scan) = word_scan(&files, &["alpha the beta"]);
    let output = render_with(&query, &scan, limited(2, 0), Format::Text).stdout;
    assert!(
        output.starts_with(
            "note: only 2 files hold all 2 words; files with fewer words are listed too\n\
             files: 2 hold all 2 words (ignored: the), 2 hold some; 2 listed\n\
             not listed: 1 more file holds all 2 words (--limit 3 lists it)\n\
             p.rs  alpha=1\n"
        ),
        "{output}"
    );
    assert!(
        output
            .contains("\nnot listed: 1 more file holds some of the words (--limit N lists more)\n"),
        "{output}"
    );
}

#[test]
fn only_weaker_files_after_a_page_hold_some_of_the_words() {
    let files = [
        ("f1.rs", "// alpha beta\n"),
        ("f2.rs", "// alpha beta\n"),
        ("p.rs", "// alpha\n"),
        ("r.rs", "// alpha\n"),
    ];
    for (count, note) in [
        (3, "1 more file holds some of the words"),
        (4, "2 more files hold some of the words"),
    ] {
        let (query, scan) = word_scan(&files[..count], &["alpha beta"]);
        let output = render_with(&query, &scan, limited(2, 0), Format::Text).stdout;
        assert!(
            output.contains("\nf1.rs  ") && output.contains("\nf2.rs  "),
            "both full files are on the page: {output}"
        );
        assert!(
            output.contains(&format!("\nnot listed: {note} (--limit N lists more)\n")),
            "{output}"
        );
        assert_eq!(output.matches("not listed:").count(), 1, "{output}");
    }
}

#[test]
fn a_limit_above_the_largest_one_is_not_offered() {
    assert_eq!(
        full_files_remedy(0, 3, MAX_LIMIT - 1),
        format!("--limit {MAX_LIMIT} lists them")
    );
    assert_eq!(
        full_files_remedy(2, 3, MAX_LIMIT),
        format!("--limit {} lists them", MAX_LIMIT - 1)
    );
    assert_eq!(
        full_files_remedy(0, 3, MAX_LIMIT),
        "--offset 3 starts at the first of them"
    );
    assert_eq!(
        full_files_remedy(0, MAX_LIMIT, MAX_LIMIT),
        format!("--offset {MAX_LIMIT} starts at it")
    );
}

/// Three files hold all exact words. `caller.rs` calls a name of ten added
/// definitions before the name that a partial exact file defines.
fn exact_link_files(hook: &str) -> Vec<(String, String)> {
    let mut files = vec![
        (
            "caller.rs".to_owned(),
            "// fetch the data\nfn run() {\n    FetchA();\n    data_hook();\n}\n".to_owned(),
        ),
        ("b.rs".to_owned(), "// fetch the data\n".to_owned()),
        ("c.rs".to_owned(), "// fetch the data\n".to_owned()),
        ("hook.rs".to_owned(), hook.to_owned()),
    ];
    files.push(("a.min.js".to_owned(), "function FetchA() {}\n".repeat(10)));
    files
}

fn exact_link_scan(hook: &str) -> (QueryInfo, ScanOutput) {
    let files = exact_link_files(hook);
    let files: Vec<_> = files
        .iter()
        .map(|(path, source)| (path.as_str(), source.as_str()))
        .collect();
    word_scan(&files, &["fetch the data"])
}

#[test]
fn a_called_pointer_of_the_exact_group_stays_when_its_file_is_added_and_new_sites_compete() {
    let (query, scan) =
        exact_link_scan("// the data\n// the data\n\nfn data_hook() {}\n\n// Fetch Data\n");

    // The page ends before the file of the competing sites.
    let layout = limited(4, 0);
    let output = render_with(&query, &scan, layout, Format::Text).stdout;
    assert!(
        output.contains("\nhook.rs  "),
        "hook.rs is listed: {output}"
    );
    assert!(
        output.contains("(by name)\ndef hook.rs:4-4: data_hook, called from caller.rs:4\n"),
        "{output}"
    );
    assert!(
        output.contains("not listed: 1 more called definitions"),
        "{output}"
    );
    let json = json_of(&query, &scan, layout);
    assert_eq!(json["called_definitions"][0]["name"], "data_hook");
    assert_eq!(json["called_definitions"][1]["name"], "FetchA");
}

#[test]
fn a_called_pointer_goes_when_the_page_shows_that_definition_of_an_added_file() {
    let (query, scan) = exact_link_scan("fn data_hook() {} // Fetch Data\n");

    let output = text(&query, &scan);
    assert!(
        output.contains("hook.rs:1: [data_hook] fn data_hook() {} // Fetch Data\n"),
        "{output}"
    );
    assert!(!output.contains("data_hook, called from"), "{output}");
}

// ============================================================================
// The added place of the word view
// ============================================================================

/// One winner, with `lock` from its comment, and a rival whose second word is
/// only in its body. No listed line shows the rival.
const RIVAL_SOURCE: &str = "// fetch data lock\n\
    fn fetch_data() {}\n\
    fn fetch_all() {\n    let data = 1;\n}\n";

#[test]
fn the_added_place_is_one_more_line_and_one_more_json_field() {
    let (query, mut scan) =
        scan_fixture(RIVAL_SOURCE, &["fetch data lock"], DefinitionMode::Ordinary);
    let with_text = text(&query, &scan);
    let mut with_json = json_of(&query, &scan, Layout::default());
    scan.files[0].added_place = None;
    let without_text = text(&query, &scan);
    let without_json = json_of(&query, &scan, Layout::default());

    assert!(
        with_text.contains(
            "\ndef a.rs:2-2: fetch_data, doc: lock\n\
             def a.rs:3-5: fetch_all\n\
             a.rs:2: [fetch_data] fn fetch_data() {}\n\
             a.rs:1: [top] // fetch data lock\n"
        ),
        "{with_text}"
    );
    assert_eq!(
        with_text.replacen("def a.rs:3-5: fetch_all\n", "", 1),
        without_text
    );
    let field = with_json["files"][0]
        .as_object_mut()
        .expect("a file object")
        .remove("added_definition");
    assert_eq!(
        field,
        Some(json!({"name":"fetch_all", "line":3, "first_line":3, "end_line":5}))
    );
    assert_eq!(with_json, without_json);
}

#[test]
fn a_listed_line_that_shows_the_added_place_replaces_its_text_line_only() {
    let (query, mut scan) = scan_fixture(
        "fn fetch_data() {}\nfn fetch_all() {\n    let data = 1;\n}\n",
        &["fetch data"],
        DefinitionMode::Ordinary,
    );
    let with_text = text(&query, &scan);
    let value = json_of(&query, &scan, Layout::default());
    scan.files[0].added_place = None;

    assert_eq!(with_text, text(&query, &scan));
    assert!(!with_text.contains("\ndef "), "{with_text}");
    assert_eq!(value["files"][0]["added_definition"]["name"], "fetch_all");
}

#[test]
fn an_added_place_with_comment_words_prints_them_beside_a_listed_name_line() {
    let (query, scan) = scan_fixture(
        "fn fetch_data_cache() {}\n// lock\nfn fetch_all() { let data = 1;\n}\n",
        &["fetch data cache lock"],
        DefinitionMode::Ordinary,
    );

    let output = text(&query, &scan);
    let value = json_of(&query, &scan, Layout::default());

    assert!(
        output.contains("\ndef a.rs:3-4: fetch_all, doc: lock\na.rs:1: "),
        "{output}"
    );
    assert!(output.contains("\na.rs:3: [fetch_all] "), "{output}");
    assert_eq!(
        value["files"][0]["added_definition"]["doc_words"],
        json!(["lock"])
    );
}

#[test]
fn a_called_definition_that_is_the_added_place_shows_under_its_file_only() {
    // The caller holds the typed case, so the rival's file is one that the
    // counted word rule added.
    let (query, scan) = scan_tree(
        &[
            (
                "a.rs",
                "// Fetch the Data\nfn run() {\n    fetch_all();\n}\n",
            ),
            (
                "b.rs",
                "// fetch data\nfn fetch_data() {}\nfn fetch_all() {\n    let data = 1;\n}\n",
            ),
        ],
        &["Fetch the Data"],
        DefinitionMode::Ordinary,
    );

    let output = text(&query, &scan);
    let value = json_of(&query, &scan, Layout::default());

    assert_eq!(
        output
            .lines()
            .filter(|line| line.starts_with("def b.rs:3-5: fetch_all"))
            .collect::<Vec<_>>(),
        ["def b.rs:3-5: fetch_all"],
        "{output}"
    );
    assert!(!output.contains("called: "), "{output}");
    assert!(
        value
            .get("called_definitions")
            .is_none_or(|sites| sites == &json!([]))
    );
}

// ============================================================================
// The extra place of the word view
// ============================================================================

/// `RIVAL_SOURCE`, then a definition that holds two words in its body and none
/// in its name.
const EXTRA_SOURCE: &str = "// fetch data lock\n\
    fn fetch_data() {}\n\
    fn fetch_all() {\n    let data = 1;\n}\n\
    fn run() {\n    fetch(data);\n}\n";

#[test]
fn the_extra_place_is_one_more_line_and_one_more_json_field() {
    let (query, mut scan) =
        scan_fixture(EXTRA_SOURCE, &["fetch data lock"], DefinitionMode::Ordinary);
    let with_text = text(&query, &scan);
    let mut with_json = json_of(&query, &scan, Layout::default());
    scan.files[0].extra_place = None;
    let without_text = text(&query, &scan);
    let without_json = json_of(&query, &scan, Layout::default());

    assert!(
        with_text.contains(
            "\ndef a.rs:2-2: fetch_data, doc: lock\n\
             def a.rs:3-5: fetch_all\n\
             def a.rs:6-8: run\n"
        ),
        "{with_text}"
    );
    assert_eq!(
        with_text.replacen("def a.rs:6-8: run\n", "", 1),
        without_text
    );
    let file = with_json["files"][0]
        .as_object_mut()
        .expect("a file object");
    assert_eq!(file["added_definition"]["name"], "fetch_all");
    assert_eq!(
        file.remove("extra_definition"),
        Some(json!({"name":"run", "line":6, "first_line":6, "end_line":8}))
    );
    assert_eq!(with_json, without_json);
}

#[test]
fn a_listed_line_that_shows_the_extra_place_replaces_its_text_line_only() {
    let (query, mut scan) = scan_fixture(
        "fn fetch_data() {}\nfn run() { fetch(data);\n}\n",
        &["fetch data"],
        DefinitionMode::Ordinary,
    );
    let with_text = text(&query, &scan);
    let value = json_of(&query, &scan, Layout::default());
    scan.files[0].extra_place = None;

    assert_eq!(with_text, text(&query, &scan));
    assert!(!with_text.contains("\ndef "), "{with_text}");
    assert_eq!(value["files"][0]["extra_definition"]["name"], "run");
}

#[test]
fn a_called_definition_that_is_the_extra_place_shows_under_its_file_only() {
    // The caller holds the typed case, so the other file is one that the
    // counted word rule added.
    let (query, scan) = scan_tree(
        &[
            (
                "a.rs",
                "// Fetch the Data\nfn run() {\n    fetch_more();\n}\n",
            ),
            (
                "b.rs",
                "// fetch data\nfn fetch_data() {}\nfn fetch_all() {\n    let data = 1;\n}\n\
                 fn fetch_more() {\n    go(data, 1, 2, 3);\n}\n",
            ),
        ],
        &["Fetch the Data"],
        DefinitionMode::Ordinary,
    );

    let output = text(&query, &scan);
    let value = json_of(&query, &scan, Layout::default());

    assert_eq!(
        output
            .lines()
            .filter(|line| line.starts_with("def b.rs:6-8: fetch_more"))
            .collect::<Vec<_>>(),
        ["def b.rs:6-8: fetch_more"],
        "{output}"
    );
    assert!(!output.contains("called: "), "{output}");
    assert_eq!(value["files"][1]["extra_definition"]["name"], "fetch_more");
    assert!(
        value
            .get("called_definitions")
            .is_none_or(|sites| sites == &json!([]))
    );
}

#[test]
fn a_file_past_the_parse_reserve_names_the_reserve_and_not_the_main_budget() {
    let names: Vec<String> = (0..12).map(|i| format!("new{i:02}.rs")).collect();
    let mut files = vec![("z.rs", "fn CacheBuffer() { load_cache(); }\n")];
    files.extend(
        names
            .iter()
            .map(|name| (name.as_str(), "fn cache_buffer() {}\n")),
    );
    let (query, scan) = word_scan(&files, &["Cache Buffer"]);

    let output = text(&query, &scan);
    assert!(
        output
            .contains("note: 2 matched files have no labels (parse budget: 10 files or 10 MiB); "),
        "{output}"
    );
    assert!(!output.contains("500 files"), "{output}");
    assert!(
        output.contains("2 matched files have no labels; narrow the pattern to label more files"),
        "{output}"
    );
    let json = json_of(&query, &scan, limited(20, 0));
    let reasons: Vec<&str> = json["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|file| file["unlabelled_reason"].as_str())
        .collect();
    assert_eq!(reasons, ["counted_budget", "counted_budget"]);
    assert_eq!(json["parse"]["budget_hit"], true);
}

/// The sites of a JSON answer as `path:line`, after the check that they and
/// the count of the others add up to the definition count.
fn checked_sites(json: &Value) -> Vec<String> {
    let definitions = &json["definitions"];
    let sites = definitions["sites"].as_array().unwrap();
    let not_listed = definitions["sites_not_listed"].as_u64().unwrap();
    assert_eq!(
        definitions["count"].as_u64().unwrap(),
        sites.len() as u64 + not_listed,
        "{definitions}"
    );
    sites
        .iter()
        .map(|site| format!("{}:{}", site["path"].as_str().unwrap(), site["line"]))
        .collect()
}

#[test]
fn the_json_sites_of_a_name_add_up_to_the_count() {
    let (query, scan) = word_scan(
        &[
            ("a.rs", "fn needle() {}\n"),
            ("b.rs", "fn needle() { needle(); }\n"),
        ],
        &["needle"],
    );

    let json = json_of(&query, &scan, limited(1, 0));
    assert_eq!(checked_sites(&json), ["a.rs:1", "b.rs:1"]);
    assert_eq!(json["definitions"]["sites_not_listed"], 0);
}

#[test]
fn the_json_sites_of_a_word_list_hold_the_definitions_of_files_off_the_list() {
    let both: Vec<String> = (0..12).map(|i| format!("f{i:02}.rs")).collect();
    let mut files: Vec<(&str, &str)> = both
        .iter()
        .map(|name| (name.as_str(), "// lamp north\nfn lamp() {}\n"))
        .collect();
    files.push(("only.rs", "pub fn lamp() {}\n"));
    let (query, scan) = word_scan(&files, &["lamp north"]);

    let json = json_of(&query, &scan, Layout::default());
    let sites = checked_sites(&json);
    assert_eq!(json["total_files"], 12, "only.rs is not in the list");
    assert_eq!(json["definitions"]["count"], 13);
    assert_eq!(sites.len(), 13, "{sites:?}");
    assert_eq!(sites[12], "only.rs:1", "after the listed files");
    assert_eq!(json["definitions"]["sites_not_listed"], 0);
}

/// Four lines hold a counted word. `from` and `into` hold two typed words each
/// and no counted word, so the exact rule shows their lines.
const IGNORED_NAMES: &str = "// convert\n// tail\n// tail\nfn tail() {}\n\
                             fn from() {} // into\nfn into() {} // from\n";

#[test]
fn a_definition_of_an_ignored_word_is_in_no_json_count() {
    let (query, scan) = word_scan(&[("a.rs", IGNORED_NAMES)], &["convert from into tail"]);

    let json = json_of(&query, &scan, Layout::default());
    assert_eq!(checked_sites(&json), ["a.rs:4"]);
    assert_eq!(json["definitions"]["count"], 1);
    let file = &json["files"][0];
    assert_eq!(file["roles"]["def"], 1);
    assert_eq!(file["line_count"], 4);
    let occurrences = file["occurrences"].as_array().unwrap();
    let marks: Vec<(u64, Option<bool>)> = occurrences
        .iter()
        .map(|o| (o["line"].as_u64().unwrap(), o["counted"].as_bool()))
        .collect();
    assert_eq!(marks, [(5, Some(false)), (6, Some(false))]);
    assert_eq!(file["occurrences_elided"], 4);
}

#[test]
fn a_definition_line_with_another_counted_role_is_not_a_json_site() {
    let (query, scan) = word_scan(
        &[("a.rs", "struct Tail;\nfn from(tail: Tail) {}\n")],
        &["convert from tail"],
    );

    let json = json_of(&query, &scan, Layout::default());
    let file = &json["files"][0];
    assert_eq!(file["roles"]["def"], json["definitions"]["count"]);
    assert_eq!(checked_sites(&json), ["a.rs:1"]);
    let occurrences = file["occurrences"].as_array().unwrap();
    assert!(
        occurrences.iter().all(|o| o.get("counted").is_none()),
        "{file}"
    );
    assert_eq!(file["occurrences_elided"], 0);
}

#[test]
fn a_definition_cap_leaves_the_rest_in_sites_not_listed() {
    let files = [
        ("a.rs", "fn from() {}\nfn tail() {}\n"),
        ("b.rs", "fn tail() {}\n"),
        ("c.rs", "fn tail() {}\n"),
    ];
    let limits = Limits {
        max_def_sites: 2,
        ..Limits::default()
    };
    for args in [&["tail"][..], &["convert from tail"]] {
        let (query, scan) = scan_tree_with(&files, args, DefinitionMode::Ordinary, limits);

        let json = json_of(&query, &scan, Layout::default());
        let sites = checked_sites(&json);
        assert_eq!(json["definitions"]["count"], 3, "{args:?}");
        assert!(sites.len() <= 2, "{args:?}: {sites:?}");
        assert!(
            json["definitions"]["sites_not_listed"].as_u64().unwrap() >= 1,
            "{args:?}"
        );
    }
}

/// With `--tokens` the note uses the budget of the answer, so it must not grow.
#[test]
fn files_past_the_budget_and_the_reserve_give_one_parse_budget_in_the_note() {
    let names: Vec<String> = (0..12).map(|i| format!("new{i:02}.rs")).collect();
    let mut files = vec![
        ("y.rs", "fn CacheBuffer() {}\n"),
        ("z.rs", "fn CacheBuffer() {}\n"),
    ];
    files.extend(
        names
            .iter()
            .map(|name| (name.as_str(), "fn cache_buffer() {}\n")),
    );
    let limits = Limits {
        parse_files: 1,
        ..Limits::default()
    };
    let (query, scan) = scan_tree_with(&files, &["Cache Buffer"], DefinitionMode::Ordinary, limits);

    let layout = Layout {
        limits,
        ..Layout::default()
    };
    let output = render_with(&query, &scan, layout, Format::Text).stdout;
    assert!(
        output.contains("note: 3 matched files have no labels (parse budget: 1 file or 32 MiB); "),
        "{output}"
    );
}

// ============================================================================
// The mixed list of the counted word rule
// ============================================================================

/// `full` files hold all the words only inside other words, so only the list of
/// today holds them. `partial` files hold two at their start, so only the new
/// order brings them: the two lists take turns.
fn mixed_scan(full: usize, partial: usize) -> (QueryInfo, ScanOutput) {
    let files: Vec<(String, &str)> = (0..full)
        .map(|i| (format!("full{i}.rs"), "// xfetch xdata xlock\n"))
        .chain((0..partial).map(|i| (format!("part{i}.rs"), "// fetch data\n")))
        .collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, source)| (path.as_str(), *source))
        .collect();
    word_scan(&files, &["fetch data lock"])
}

fn paths_and_scores(value: &Value) -> Vec<(String, f64)> {
    value["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap().to_owned(),
                file["score"].as_f64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn the_pages_of_a_mixed_list_join_to_the_whole_list_with_one_score_for_each_file() {
    let (query, scan) = mixed_scan(6, 5);
    let whole = paths_and_scores(&json_of(&query, &scan, limited(20, 0)));
    let names: Vec<&str> = whole.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        names,
        [
            "full0.rs", "part0.rs", "full1.rs", "part1.rs", "full2.rs", "part2.rs", "full3.rs",
            "part3.rs", "full4.rs", "part4.rs", "full5.rs"
        ]
    );
    for limit in [3, 7, 20] {
        let mut joined = Vec::new();
        for offset in (0..whole.len()).step_by(limit) {
            let page = json_of(&query, &scan, limited(limit, offset));
            assert_eq!(page["total_files"], whole.len());
            assert_eq!(page["has_more"], offset + limit < whole.len());
            joined.extend(paths_and_scores(&page));
        }
        assert_eq!(joined, whole, "--limit {limit}");
    }
}

#[test]
fn the_scores_of_a_mixed_list_are_finite_numbers_that_fall_at_each_step() {
    let (query, scan) = mixed_scan(12, 10);
    let value = json_of(&query, &scan, limited(100, 0));
    let scores: Vec<f64> = paths_and_scores(&value).iter().map(|f| f.1).collect();
    assert_eq!(scores.len(), 22);
    assert!(scores.iter().all(|score| score.is_finite()), "{scores:?}");
    assert!(scores.windows(2).all(|w| w[0] > w[1]), "{scores:?}");
}

#[test]
fn a_partial_file_before_a_full_one_keeps_the_heading_count_and_limit_true() {
    let (query, scan) = mixed_scan(4, 1);
    let head = |output: String| {
        output
            .lines()
            .take(3)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let page = |limit, offset| {
        let layout = limited(limit, offset);
        head(render_with(&query, &scan, layout, Format::Text).stdout)
    };

    assert_eq!(
        page(2, 0),
        [
            "note: 4 files hold all 3 words; files with fewer words follow (most words first)",
            "files: 4 hold all 3 words; 2 listed",
            "not listed: 3 more files hold all 3 words (--limit 5 lists them)",
        ]
    );
    assert_eq!(
        page(3, 0)[0],
        "note: 4 files hold all 3 words; files with fewer words are listed too"
    );
    assert_eq!(
        page(1, 1),
        [
            "note: 4 files hold all 3 words; files with fewer words follow (most words first)",
            "files: 4 hold all 3 words; 1 listed",
            "not listed: 3 more files hold all 3 words (--limit 4 lists them)",
        ]
    );
    // The limit of the line lists each of them.
    let output = render_with(&query, &scan, limited(5, 0), Format::Text).stdout;
    assert!(!output.contains("not listed:"), "{output}");
    assert_eq!(
        output.matches("  fetch=1 data=1 lock=1\n").count(),
        4,
        "{output}"
    );
}

/// A source file: `head`, then one function that calls `calls`.
fn calling_file(head: &str, calls: &[String]) -> String {
    let body: String = calls
        .iter()
        .map(|name| format!("    {name}();\n"))
        .collect();
    format!("{head}fn run() {{\n{body}}}\n")
}

/// `prefix0` to `prefix{count - 1}`.
fn numbered(prefix: &str, count: usize) -> Vec<String> {
    (0..count).map(|i| format!("{prefix}{i}")).collect()
}

/// A JavaScript file with one definition for each name. Under `.min.js` the new
/// order puts it behind every source file.
fn defining_file(names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("function {name}() {{}}\n"))
        .collect()
}

fn called_names(value: &Value) -> Vec<String> {
    value["called_definitions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|site| site["name"].as_str().unwrap().to_owned())
        .collect()
}

/// The page of `files` for `phrase` shows the links `expected`, in that order,
/// and counts `hidden` more.
fn assert_links(
    files: &[(&str, String)],
    phrase: &str,
    layout: Layout,
    expected: &[String],
    hidden: usize,
) {
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, source)| (*path, source.as_str()))
        .collect();
    let (query, scan) = word_scan(&files, &[phrase]);
    let value = json_of(&query, &scan, layout);
    assert_eq!(called_names(&value), expected, "{value}");
    let note = format!(
        "not listed: {hidden} more called definitions (display cap 10; narrow the pattern to \
         see others)"
    );
    assert!(
        value["notices"].as_array().unwrap().contains(&json!(note)),
        "{value}"
    );
    let output = render_with(&query, &scan, layout, Format::Text).stdout;
    assert!(output.contains(&format!("{note}\n")), "{output}");
}

// `near.rs` holds two words on many lines: the new order brings it to the second
// place of the page, before files that stand before it in the list of today.

#[test]
fn a_mixed_page_keeps_the_links_of_today_first_and_in_their_order() {
    let [a, b, c] = ["fetch_a", "fetch_b", "fetch_c"].map(|p| numbered(p, 3));
    let [added, near] = [numbered("fetch_d", 2), numbered("fetch_n", 3)];
    let all = [&a, &b, &c, &added, &near].map(Vec::as_slice).concat();
    // The list is e0, near, e1, e2, f, then the definitions.
    let files = [
        ("e0.rs", calling_file("// fetch data lock\n", &a)),
        ("e1.rs", calling_file("// fetch data lock\n", &b)),
        ("e2.rs", calling_file("// fetch data lock\n", &c)),
        ("f.rs", calling_file("// Fetch Data Lock\n", &added)),
        (
            "near.rs",
            calling_file(&"// fetch data\n".repeat(20), &near),
        ),
        ("z.min.js", defining_file(&all)),
    ];
    assert_links(&files, "fetch data lock", limited(5, 0), &all[..10], 4);
}

#[test]
fn a_mixed_page_with_two_exact_files_keeps_the_links_of_today_first() {
    let [a, b] = ["fetch_a", "fetch_b"].map(|p| numbered(p, 4));
    let [added, near] = [numbered("FETCH_D", 2), numbered("FETCH_N", 2)];
    let all = [&a, &b, &added, &near].map(Vec::as_slice).concat();
    // The list is e0, near, e1, d, then the definitions and f.
    let files = [
        ("e0.rs", calling_file("// fetch data lock\n", &a)),
        ("e1.rs", calling_file("// fetch data lock\n", &b)),
        (
            "d.rs",
            calling_file(
                &format!("// Fetch Data Lock\n{}", "// Fetch\n".repeat(8)),
                &added,
            ),
        ),
        ("f.rs", "// Fetch Data Lock\n".to_owned()),
        (
            "near.rs",
            calling_file(&"// Fetch Data\n".repeat(40), &near),
        ),
        ("z.min.js", defining_file(&all)),
    ];
    assert_links(&files, "fetch data lock", limited(4, 0), &all[..10], 2);
}

#[test]
fn a_mixed_page_of_a_query_of_17_words_keeps_the_links_of_today_first() {
    let rest: Vec<String> = (1..=14).map(|i| format!("w{i:02}")).collect();
    let phrase = format!("Fetch fetch data {}", rest.join(" "));
    assert_eq!(phrase.split(' ').count(), 17);
    let head = format!("// xfetch xdata x{}\n", rest.join(" x"));
    let [a, b, c] = ["fetch_a", "fetch_b", "fetch_c"].map(|p| numbered(p, 4));
    let near = numbered("fetch_n", 2);
    let all = [&a, &b, &c, &near].map(Vec::as_slice).concat();
    // The list is e0, near, e1, e2, then the definitions.
    let files = [
        ("e0.rs", calling_file(&head, &a)),
        ("e1.rs", calling_file(&head, &b)),
        ("e2.rs", calling_file(&head, &c)),
        ("near.rs", calling_file(&"// fetch data\n".repeat(8), &near)),
        ("z.min.js", defining_file(&all)),
    ];
    assert_links(&files, &phrase, limited(4, 0), &all[..10], 4);
}

#[test]
fn a_new_page_file_that_stands_far_down_in_the_exact_group_links_after_today() {
    // `late.rs` has the fewest lines with the words, so it is the twelfth file
    // of the exact group, and the most with a hit at the start of a word part.
    let filler = format!("// fetch data\n{}", "// xfetch xdata\n".repeat(5));
    let paths: Vec<String> = (0..11).map(|i| format!("e{i:02}.rs")).collect();
    let mut files: Vec<(&str, String)> =
        paths.iter().map(|p| (p.as_str(), filler.clone())).collect();
    files[0].1 = calling_file(&filler, &["fetch_a".to_owned(), "fetch_inlate".to_owned()]);
    files[1].1 = calling_file(&filler, &["fetch_b".to_owned()]);
    let late = calling_file(&"// fetch data\n".repeat(3), &["fetch_late".to_owned()]);
    files.push(("late.rs", format!("{late}fn fetch_inlate() {{}}\n")));
    let defined = ["fetch_a", "fetch_b", "fetch_late"].map(str::to_owned);
    files.push(("z.min.js", defining_file(&defined)));
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(path, source)| (*path, source.as_str()))
        .collect();
    let (query, scan) = word_scan(&files, &["fetch data"]);

    let value = json_of(&query, &scan, Layout::default());
    assert_eq!(value["files"][1]["path"], "late.rs", "{value}");
    assert_eq!(
        called_names(&value),
        ["fetch_a", "fetch_inlate", "fetch_b", "fetch_late"],
        "{value}"
    );
    // The page does not show the definition in `late.rs`, so it keeps its line.
    assert_eq!(value["called_definitions"][1]["path"], "late.rs");
}

#[test]
fn links_that_only_the_reserve_brings_come_after_those_of_today() {
    let full = |path: &str, called: &[(&str, u32)], defs: &[(&str, u32)]| {
        let mut file = linked_file(path, called, defs);
        file.word_lines = vec![1, 1];
        file
    };
    // `0.rs` stands first in today's list, and only the reserve parsed it.
    let mut reserve = full(
        "0.rs",
        &[("readLate", 2), ("readNowhere", 3)],
        &[("readReserved", 20)],
    );
    reserve.reserved_parse = true;
    reserve.new_place = Some(0);
    let mut scan = scan_of(vec![
        reserve,
        full("a.rs", &[("readReserved", 2), ("readToday", 3)], &[]),
        full("b.rs", &[], &[]),
        linked_file("t.rs", &[], &[("readToday", 10), ("readLate", 30)]),
    ]);
    scan.counted_words = true;
    scan.parse.unlabelled_files = 1;
    let query = words(&["read", "other"]);

    let value = json_of(&query, &scan, Layout::default());
    assert_eq!(
        called_names(&value),
        ["readToday", "readReserved", "readLate"],
        "{value}"
    );
    let note = "1 called name has no definition in the parsed files; 1 matched file has no labels";
    assert!(
        value["notices"].as_array().unwrap().contains(&json!(note)),
        "{value}"
    );
}
