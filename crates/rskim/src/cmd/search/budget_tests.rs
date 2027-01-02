//! Budget tests with a counter at the same boundary as the cl100k counter.

use std::cell::{Cell, RefCell};

use super::*;
use crate::cmd::search::rank::FilePrior;
use crate::cmd::search::render::{Format, Layout, MatchMode, QueryInfo};
use crate::cmd::search::roles::{Role, Unlabelled};
use crate::cmd::search::scan::{FileScan, Record, WholeDefText};

fn site(path: &str, first: u32, last: u32, text: &str) -> DefinitionSite {
    DefinitionSite {
        path: path.into(),
        name: "north_lamp".into(),
        first_line: first,
        last_line: last,
        word_count: 2,
        name_words: 2,
        name_count: 2,
        comment_answer: false,
        doc_words: Vec::new(),
        doc_limited: false,
        body: Ok(WholeDefText::fixture(text)),
        match_lines: Vec::new(),
    }
}

fn scan(lines: &[&str]) -> ScanOutput {
    let mut scan = ScanOutput {
        link_only: Vec::new(),
        counted_words: false,
        counted_unread_blocks: false,
        budget_definitions: Default::default(),
        files: Vec::new(),
        searched_files: 1,
        left_out: Default::default(),
        cost: Default::default(),
        parse: Default::default(),
        caps: Default::default(),
        context_hidden: 0,
    };
    let mut file = FileScan {
        lines: lines.len() as u32,
        word_lines: vec![lines.len() as u32; 2],
        ..FileScan::fixture("src.rs", FilePrior::Source)
    };
    for (index, text) in lines.iter().enumerate() {
        file.roles.add(Role::Call);
        file.records.push(Record {
            line: index as u32 + 1,
            column: 1,
            role: Role::Call,
            holder: None,
            def_lines: None,
            def_macro: None,
            call_def: None,
            call_shapes: Default::default(),
            text: (*text).into(),
            truncated_bytes: 0,
            distinct_words: 2,
        });
    }
    scan.files.push(file);
    scan
}

fn query(words: bool) -> QueryInfo {
    QueryInfo {
        text: if words { "north lamp" } else { "north_lamp" }.into(),
        words: if words {
            vec!["north".into(), "lamp".into()]
        } else {
            Vec::new()
        },
        mode: if words {
            MatchMode::Words
        } else {
            MatchMode::Literal
        },
        ignore_case: false,
    }
}

fn report<'a>(query: &'a QueryInfo, scan: &'a ScanOutput, def: bool) -> Report<'a> {
    Report {
        query,
        scan,
        layout: Layout {
            def,
            ..Layout::default()
        },
        duration_ms: 0,
    }
}

#[derive(Default)]
struct Fake {
    ready_calls: Cell<usize>,
    counted: RefCell<Vec<String>>,
}

impl Fake {
    fn run(&self, report: &Report<'_>, limit: usize, ready: bool) -> Rendered {
        render(
            report,
            limit,
            || {
                self.ready_calls.set(self.ready_calls.get() + 1);
                ready
            },
            |text: &str| {
                assert_eq!(self.ready_calls.get(), 1, "ready before count");
                self.counted.borrow_mut().push(text.to_owned());
                text.len()
            },
        )
    }
}

#[test]
fn usual_groups_keep_a_prefix_with_exact_counts() {
    let q = query(false);
    let big = "x".repeat(600);
    let scan = scan(&["first north_lamp", &big, "third north_lamp"]);
    let limit = 275;
    let fake = Fake::default();
    let output = fake.run(&report(&q, &scan, false), limit, true);
    let counted = fake.counted.borrow();
    assert!(counted.iter().any(|text| text.starts_with("src.rs:2:")));
    assert!(!counted.iter().any(|text| text.starts_with("src.rs:3:")));
    assert!(output.stdout.len() <= limit);
    assert!(output.stdout.contains("src.rs:1: [top] first"));
    assert!(!output.stdout.contains("src.rs:2:") && !output.stdout.contains("src.rs:3:"));
    assert!(
        output.stdout.contains("match lines elided beyond 1 of 3"),
        "{}",
        output.stdout
    );
    assert_eq!(output.stdout.matches("[skim]").count(), 1);
    assert!(
        output
            .stdout
            .lines()
            .last()
            .unwrap()
            .starts_with("total: 3 lines")
    );
    assert_eq!(output.stderr.len(), 1);
}

#[test]
fn cut_line_notice_counts_only_cut_rows_in_the_served_prefix() {
    let q = query(false);
    let long = format!("north_lamp {}", "x".repeat(240));
    let mut scan = scan(&["first north_lamp", &long, &long]);
    for record in &mut scan.files[0].records[1..] {
        record.truncated_bytes = 20;
    }
    let report = report(&q, &scan, false);
    let notice = "skim search: cut lines: skim FILE --mode full";

    let prefix = Fake::default().run(&report, 275, true);
    assert!(prefix.stdout.contains("src.rs:1:"));
    assert!(!prefix.stdout.contains("src.rs:2:") && !prefix.stdout.contains("src.rs:3:"));
    assert!(!prefix.stderr.iter().any(|line| line == notice));

    let full = Fake::default().run(&report, 2000, true);
    assert!(full.stdout.contains("src.rs:2:") && full.stdout.contains("src.rs:3:"));
    assert_eq!(full.stdout.matches("…[+").count(), 2);
    assert_eq!(full.stderr.iter().filter(|line| *line == notice).count(), 1);
}

#[test]
fn a_cut_word_view_keeps_each_file_block_whole() {
    const PATHS: [&str; 3] = ["a.rs", "b.rs", "c.rs"];
    let q = query(true);
    let mut scan = scan(&[]);
    scan.files = PATHS
        .map(|path| {
            let lines = ["// north lamp one", "// north lamp two"];
            let mut file = self::scan(&lines).files.remove(0);
            file.path = path.into();
            file
        })
        .into();
    let report = report(&q, &scan, false);
    let block = |text: &str, path: &str| -> Vec<String> {
        text.lines()
            .filter(|line| line.starts_with(path))
            .map(str::to_owned)
            .collect()
    };
    let whole = Fake::default().run(&report, usize::MAX, true).stdout;
    let blocks = PATHS.map(|path| block(&whole, path));
    assert!(blocks.iter().all(|block| block.len() == 3), "{whole}");

    let mut kept_counts = std::collections::BTreeSet::new();
    for limit in 1..whole.len() {
        let cut = Fake::default().run(&report, limit, true).stdout;
        let shown = PATHS.map(|path| block(&cut, path));
        let kept = shown.iter().take_while(|block| !block.is_empty()).count();
        assert_eq!(shown[..kept], blocks[..kept], "limit {limit}:\n{cut}");
        assert!(
            shown[kept..].iter().all(Vec::is_empty),
            "limit {limit}:\n{cut}"
        );
        if kept > 0 {
            assert!(cut.contains(&format!("; {kept} listed\n")), "{cut}");
        }
        kept_counts.insert(kept);
    }
    assert!(
        kept_counts.is_superset(&[0, 1, 2].into()),
        "{kept_counts:?}"
    );
}

#[test]
fn the_longer_note_of_a_cut_page_stays_in_the_limit_and_loses_no_answer() {
    const FULL: usize = 12;
    let q = query(true);
    let mut scan = scan(&[]);
    scan.counted_words = true;
    scan.files = (0..FULL)
        .map(|index| {
            let mut file = self::scan(&["// north lamp"]).files.remove(0);
            file.path = format!("{index:02}.rs").into();
            file
        })
        .collect();
    for page in [8, FULL] {
        let mut report = report(&q, &scan, false);
        report.layout.limit = Some(page);
        let whole = Fake::default().run(&report, usize::MAX, true).stdout;
        let smallest = Fake::default().run(&report, 1, true).stdout.len();
        let mut most = 0;
        for limit in smallest..=whole.len() {
            let cut = Fake::default().run(&report, limit, true).stdout;
            assert!(cut.len() <= limit, "limit {limit}:\n{cut}");
            let listed = cut.lines().filter(|l| l.contains(".rs  north=")).count();
            assert!(
                listed >= most,
                "limit {limit}: {listed} files after {most}:\n{cut}"
            );
            most = most.max(listed);
            if listed > 0 && listed < FULL {
                let note = format!("\nnot listed: {} more file", FULL - listed);
                assert!(cut.contains(&note), "limit {limit}:\n{cut}");
            }
        }
        assert_eq!(most, page);
    }
}

#[test]
fn markdown_section_notes_follow_the_kept_word_file_blocks() {
    let q = query(true);
    let mut scan = scan(&["north lamp"]);
    let big = format!("north lamp {}", "x".repeat(600));
    let mut markdown = self::scan(&[&big]).files.remove(0);
    markdown.path = "guide.md".into();
    markdown.prior = FilePrior::Docs;
    markdown.markdown_sections_not_shown = true;
    scan.files.insert(0, markdown);
    let report = report(&q, &scan, false);
    let note = "skim search: 1 Markdown file has too many headings or headings that share a line; its sections are not shown";
    let full = Fake::default().run(&report, usize::MAX, true);
    assert!(full.stdout.contains("guide.md:1:"), "{}", full.stdout);
    assert_eq!(full.stderr, [note]);
    for ready in [true, false] {
        let kept = Fake::default().run(&report, 400, ready);
        assert!(kept.stdout.contains("src.rs:1:"), "{}", kept.stdout);
        assert!(!kept.stdout.contains("guide.md:1:"), "{}", kept.stdout);
        assert!(
            !kept.stderr.iter().any(|line| line == note),
            "{:?}",
            kept.stderr
        );
        let marker = Fake::default().run(&report, 1, ready);
        assert!(!marker.stdout.contains("guide.md:1:"), "{}", marker.stdout);
        assert!(
            !marker.stderr.iter().any(|line| line == note),
            "{:?}",
            marker.stderr
        );
    }
}

#[test]
fn a_tiny_limit_prints_the_trailer_or_the_shorter_full_view() {
    let q = query(false);
    let short = scan(&["z"]);
    let long = scan(&["z"; 35]);
    for (scan, cut) in [(&short, false), (&long, true)] {
        let r = report(&q, scan, false);
        let output = render(
            &r,
            1,
            || true,
            |text: &str| {
                if !cut && text.contains("[skim]") {
                    150
                } else {
                    text.len()
                }
            },
        );
        if cut {
            assert!(
                output
                    .stdout
                    .starts_with("[skim] match lines elided beyond 0 of 35")
            );
            assert_eq!(output.stdout.lines().count(), 2);
        } else {
            assert_eq!(output, render::render(&r, Format::Text));
        }
    }
}

#[test]
fn bodies_keep_store_order_and_try_the_next_after_a_miss() {
    let q = query(true);
    let mut scan = scan(&["north lamp"]);
    let long = format!("{}\n", "x".repeat(750));
    scan.budget_definitions.sites = vec![
        site("z.rs", 7, 8, "best one\n"),
        site("a.rs", 2, 3, &long),
        site("a.rs", 4, 4, "next one\n"),
    ];
    scan.budget_definitions.weaker_sites = 9;
    let r = report(&q, &scan, true);
    let output = Fake::default().run(&r, 450, true);
    let (list, bodies) = output.stdout.split_once("def z.rs:7-8:\n").unwrap();
    assert!(
        list.contains("bodies: 2 of 3; 1 budget; 9 weaker"),
        "{list}"
    );
    assert!(
        list.contains("a.rs:2-3 north_lamp: budget; use skim FILE --symbol NAME"),
        "{list}"
    );
    assert!(bodies.contains("best one\ndef a.rs:4-4:\nnext one"));
    assert!(output.stderr[0].contains("first body left out: a.rs:2-3 north_lamp"));
    assert!(output.stdout.len() <= 450);
}

#[test]
fn the_body_reason_counts_against_the_exact_token_limit() {
    let q = query(true);
    let mut scan = scan(&["// lamp"]);
    let text = format!("fn north() {{\n    //{}\n}}\n", " lamp".repeat(160));
    let mut body = site("src.rs", 2, 4, &text);
    body.name = "north".into();
    scan.budget_definitions.sites = vec![body];
    let count = |text: &str| crate::tokens::count_tokens(text).unwrap();
    let run = |scan: &ScanOutput, limit| {
        let counter = super::super::token_parts::PartCounter::new(body_texts(scan, limit), count);
        render(&report(&q, scan, true), limit, || true, counter)
    };

    let plain = run(&scan, usize::MAX);
    assert!(plain.stdout.starts_with("def src.rs:2-4:\nfn north() {\n"));
    let limit = count(&plain.stdout);
    assert_eq!(run(&scan, limit), plain);

    scan.budget_definitions.sites[0].doc_words = vec!["lamp".into()];
    let whole = run(&scan, usize::MAX);
    assert!(
        whole
            .stdout
            .starts_with("def src.rs:2-4: doc: lamp\nfn north() {\n"),
        "{}",
        whole.stdout
    );
    let cut = run(&scan, limit);
    assert!(!cut.stdout.contains("fn north()"), "{}", cut.stdout);
    assert!(count(&cut.stdout) <= limit, "{}", cut.stdout);
    assert!(cut.stdout.contains("bodies: 0 of 1; 1 budget\n"));
    assert!(
        cut.stdout
            .contains("  src.rs:2-4 north, doc: lamp: budget; use skim FILE --symbol NAME\n")
    );
    assert!(cut.stderr[0].ends_with("; first body left out: src.rs:2-4 north, doc: lamp"));
}

#[test]
fn weaker_sites_alone_do_not_start_the_body_list() {
    let q = query(true);
    let mut scan = scan(&["north lamp"]);
    scan.budget_definitions.sites = vec![site("src.rs", 1, 1, "strong body\n")];
    scan.budget_definitions.weaker_sites = 4;
    let output = Fake::default().run(&report(&q, &scan, true), 800, true);
    assert!(output.stdout.starts_with("def src.rs:1-1:\nstrong body\n"));
    assert!(!output.stdout.contains("weaker") && !output.stdout.contains("[skim]"));
    assert!(output.stderr.is_empty());
}

#[test]
fn a_nested_body_can_print_only_if_its_outer_body_does_not() {
    let q = query(true);
    let mut scan = scan(&["north lamp"]);
    let outer = format!("outer body\n{}\ninner body\n", "p".repeat(600));
    scan.budget_definitions.sites = vec![
        site("src.rs", 1, 10, &outer),
        site("src.rs", 3, 5, "inner body\n"),
    ];
    let r = report(&q, &scan, true);
    let full = Fake::default().run(&r, 1000, true);
    assert!(full.stdout.contains("1 inside a printed body"));
    assert_eq!(full.stdout.matches("inner body\n").count(), 1);
    assert!(!full.stdout.contains("def src.rs:3-5:"));
    let cut = Fake::default().run(&r, 300, true);
    assert!(
        cut.stdout.contains("def src.rs:3-5:\ninner body"),
        "{}",
        cut.stdout
    );
    assert!(cut.stdout.contains("1 budget"));
    assert!(!cut.stdout.contains("outer body"));
}

#[test]
fn the_list_counts_caps_unparsed_files_and_only_twenty_joined_bodies() {
    let q = query(true);
    let mut scan = scan(&["north lamp"]);
    let store = &mut scan.budget_definitions;
    store.sites = (0..21)
        .map(|i| {
            site(
                &format!("body{i}.rs"),
                1,
                1,
                if i == 20 {
                    "body number twenty-one\n"
                } else {
                    "keep this body\n"
                },
            )
        })
        .collect();
    for reason in [
        BodyOmission::TooManyLines,
        BodyOmission::TooManyBytes,
        BodyOmission::FileCap,
    ] {
        let mut item = site("omitted.rs", 1, 1, "count me never\n");
        item.body = Err(reason);
        store.sites.push(item);
    }
    store.file_site_cap = 2;
    store.global_site_cap = 3;
    scan.parse.unlabelled_files = 4;
    scan.parse.by_reason.insert(Unlabelled::Budget, 4);
    let fake = Fake::default();
    let r = report(&q, &scan, true);
    let output = render(
        &r,
        1200,
        || {
            fake.ready_calls.set(fake.ready_calls.get() + 1);
            true
        },
        |text: &str| {
            assert_eq!(fake.ready_calls.get(), 1);
            fake.counted.borrow_mut().push(text.to_owned());
            text.len().div_ceil(2)
        },
    );
    assert!(!fake.counted.borrow().is_empty());
    assert!(output.stdout.contains("bodies: 20 of 29; 1 line cap; 1 byte cap; 1 file cap; 2 per-file site cap; 3 global site cap; 1 body limit; 4 unparsed files"), "{}", output.stdout);
    assert_eq!(output.stdout.matches("keep this body").count(), 20);
    assert!(!output.stdout.contains("def body20.rs"));
    assert!(
        output
            .stdout
            .contains("\n  body20.rs:1-1 north_lamp: body limit; use skim FILE --symbol NAME\n")
    );
    assert!(
        fake.counted.borrow().iter().all(
            |text| !text.contains("body number twenty-one") && !text.contains("count me never")
        )
    );
}

#[test]
fn the_byte_shortcut_starts_no_counter() {
    let q = query(true);
    let mut scan = scan(&["north lamp"]);
    scan.budget_definitions.sites = vec![site("src.rs", 1, 1, "real body\n")];
    let fake = Fake::default();
    let output = fake.run(&report(&q, &scan, true), 200, false);
    assert!(output.stdout.contains("real body"));
    assert!(!output.stdout.contains("files:"));
    assert_eq!(fake.ready_calls.get(), 0);
    assert!(fake.counted.borrow().is_empty());
}

#[test]
fn an_unavailable_tokenizer_uses_bytes_and_no_body() {
    let q = query(false);
    let mut scan = scan(&["north_lamp"; 35]);
    let long = format!("{}\n", "long body".repeat(100));
    let mut capped = site("capped.rs", 1, 1, "unused\n");
    capped.body = Err(BodyOmission::FileCap);
    scan.budget_definitions.sites = vec![site("src.rs", 1, 2, &long), capped];
    scan.budget_definitions.global_site_cap = 2;
    scan.budget_definitions.weaker_sites = 3;
    let fake = Fake::default();
    let output = fake.run(&report(&q, &scan, true), 185, false);
    assert!(output.stdout.len() <= 185);
    assert!(!output.stdout.contains("long body") && !output.stdout.contains("def src.rs:1-2"));
    assert_eq!(
        output.stderr.last().unwrap(),
        "skim search: cl100k unavailable; limit is in bytes; 4 qualifying definitions not shown"
    );
    assert_eq!(fake.ready_calls.get(), 1);
    assert!(fake.counted.borrow().is_empty());
}

#[test]
fn a_missing_tokenizer_prints_the_whole_answer_when_the_cut_one_is_not_smaller() {
    let q = query(false);
    let mut scan = scan(&["north_lamp"]);
    scan.budget_definitions.sites = vec![site("src.rs", 1, 1, "real body\n")];
    let output = Fake::default().run(&report(&q, &scan, true), 1, false);
    assert!(output.stdout.starts_with("def src.rs:1-1:\nreal body\n"));
    assert!(!output.stdout.contains("[skim]"), "{}", output.stdout);
    assert_eq!(
        output.stderr,
        ["skim search: cl100k unavailable; limit is in bytes"]
    );
}

#[test]
fn an_answer_that_fits_wins_over_a_whole_answer_that_does_not() {
    let q = query(false);
    let long = "x".repeat(200);
    let mut scan = scan(&["north_lamp", &long]);
    scan.budget_definitions.sites = vec![site("z.rs", 1, 1, "real body\n")];
    let r = report(&q, &scan, true);
    let limit = 340;
    let output = render(
        &r,
        limit,
        || true,
        // Make the marker and total alone cost more than the whole answer.
        |text: &str| {
            if text.starts_with("[skim]") {
                5000
            } else {
                text.len()
            }
        },
    );
    assert!(output.stdout.len() <= limit, "{}", output.stdout);
    assert!(output.stdout.contains("real body\n") && output.stdout.contains("[skim]"));
}

#[test]
fn cut_match_lines_count_printed_bodies_but_not_bodies_left_out() {
    let q = query(false);
    let mut scan = scan(&["north_lamp", &"x".repeat(600), "north_lamp"]);
    let huge = "y".repeat(900);
    scan.budget_definitions.sites = vec![site("z.rs", 1, 1, &huge)];
    let none = Fake::default().run(&report(&q, &scan, true), 420, true);
    assert!(
        none.stdout.contains(
            "[skim] match lines elided beyond 1 of 3 — \
             use a larger --tokens N or skim FILE --symbol NAME\n"
        ),
        "{}",
        none.stdout
    );
    scan.budget_definitions
        .sites
        .push(site("y.rs", 1, 1, "real body\n"));
    let one = Fake::default().run(&report(&q, &scan, true), 520, true);
    assert!(
        one.stdout.contains(
            "[skim] results elided beyond 2 of 4 — \
             use a larger --tokens N or skim FILE --symbol NAME\n"
        ),
        "{}",
        one.stdout
    );
}

#[test]
fn bodies_left_out_by_site_caps_alone_need_a_narrower_query() {
    for words in [false, true] {
        let q = query(words);
        let mut scan = scan(&["north lamp"]);
        scan.budget_definitions.sites = vec![site("z.rs", 1, 1, "real body\n")];
        scan.budget_definitions.file_site_cap = 2;
        scan.budget_definitions.global_site_cap = 1;
        let output = Fake::default().run(&report(&q, &scan, true), 5000, true);
        let marker = "[skim] bodies elided beyond 1 of 4 — narrow the query or use -g GLOB";
        assert!(
            output.stdout.contains(&format!("{marker}\n")),
            "{}",
            output.stdout
        );
        assert_eq!(output.stderr, [format!("skim search: {marker}")]);
    }
}

#[test]
fn a_cut_of_summary_lines_alone_counts_output_groups() {
    let q = query(false);
    let mut scan = scan(&["north_lamp"]);
    scan.files[0].roles.add(Role::Comment);
    scan.files[0].lines += 1;
    let r = report(&q, &scan, false);
    let output = render(
        &r,
        150,
        || true,
        |text: &str| {
            if text.contains("other:") {
                151
            } else {
                text.len() / 4
            }
        },
    );
    let groups = render::usual_view(&r, &[]).len();
    assert!(
        output.stdout.contains(&format!(
            "[skim] output groups elided beyond {} of {groups} — use a larger --tokens N\n\
             total: 2 lines in 1 file, not all listed or counted (1 summary line cut); ",
            groups - 1
        )),
        "{}",
        output.stdout
    );
}

#[test]
fn a_word_body_omits_usual_scan_markers() {
    let q = query(true);
    let mut scan = scan(&["north lamp"]);
    scan.files[0].lines = 2;
    scan.caps.stored_lines = true;
    scan.budget_definitions.sites = vec![site("src.rs", 1, 2, "body text\n")];
    let plain = Fake::default().run(&report(&q, &scan, false), 600, true);
    let body = Fake::default().run(&report(&q, &scan, true), 600, true);
    assert!(plain.stderr[0].contains("elided beyond 1 of 2"));
    assert!(body.stdout.contains("def src.rs:1-2:\nbody text"));
    assert!(body.stderr.is_empty(), "{:?}", body.stderr);
}

#[test]
fn a_cut_uses_a_fixed_token_remedy() {
    let q = query(false);
    let scan = scan(&["north_lamp"; 35]);
    let output = Fake::default().run(&report(&q, &scan, false), 1, true);
    assert!(output.stdout.starts_with("[skim]"));
    for text in [&output.stdout, &output.stderr[0]] {
        assert!(text.contains("use a larger --tokens N"), "{text}");
        assert!(!text.contains("--tokens 2"), "{text}");
    }
}

#[test]
fn a_missing_tokenizer_does_not_mention_bodies_in_the_usual_view() {
    let q = query(false);
    let scan = scan(&["north_lamp"; 35]);
    let output = Fake::default().run(&report(&q, &scan, false), 100, false);
    assert_eq!(
        output.stderr.last().unwrap(),
        "skim search: cl100k unavailable; limit is in bytes"
    );
}

#[test]
fn a_definition_miss_with_unparsed_files_states_what_was_parsed() {
    let q = query(true);
    let mut scan = scan(&["north lamp"]);
    scan.parse.unlabelled_files = 3;
    scan.parse.by_reason.insert(Unlabelled::Budget, 3);
    let output = Fake::default().run(&report(&q, &scan, true), 1000, true);
    assert_eq!(
        output.stderr.last().unwrap(),
        "skim search: no qualifying definition in parsed files; 3 unparsed files"
    );
}

#[test]
fn covered_capped_sites_do_not_count_as_losses() {
    let q = query(true);
    let mut scan = scan(&["north lamp"]);
    let sites = &mut scan.budget_definitions.sites;
    sites.push(site("src.rs", 1, 30, "outer text\n"));
    sites.extend((2..=21).map(|line| site("src.rs", line, line, "inner text\n")));
    for (line, reason) in [
        BodyOmission::TooManyLines,
        BodyOmission::TooManyBytes,
        BodyOmission::FileCap,
    ]
    .into_iter()
    .enumerate()
    {
        let mut inner = site("src.rs", line as u32 + 22, 30, "unused\n");
        inner.body = Err(reason);
        sites.push(inner);
    }
    let output = Fake::default().run(&report(&q, &scan, true), 800, true);
    assert!(
        output
            .stdout
            .starts_with("bodies: 1 of 24; 23 inside a printed body\n"),
        "{}",
        output.stdout
    );
    assert!(!output.stdout.contains("[skim]"));
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
}

#[test]
fn only_twenty_names_print_and_keep_the_final_site_order() {
    let q = query(true);
    let mut scan = scan(&["north lamp"]);
    scan.budget_definitions.sites = (1..=22)
        .map(|line| {
            let mut capped = site("src.rs", line, line, "unused\n");
            capped.body = Err(BodyOmission::TooManyLines);
            capped
        })
        .collect();
    let output = Fake::default().run(&report(&q, &scan, true), 3000, true);
    let names: Vec<_> = output
        .stdout
        .lines()
        .filter(|line| line.starts_with("  src.rs:"))
        .collect();
    assert_eq!(names.len(), 20);
    for (index, name) in names.iter().enumerate() {
        let line = index + 1;
        assert_eq!(
            *name,
            format!("  src.rs:{line}-{line} north_lamp: line cap; use skim FILE --symbol NAME")
        );
    }
    assert!(output.stdout.starts_with("bodies: 0 of 22; 22 line cap\n"));
    assert!(output.stderr[0].contains("bodies left out: src.rs:1-1 north_lamp"));
}

#[test]
fn a_retry_reclassifies_a_capped_site_after_its_outer_body_is_dropped() {
    let q = query(true);
    let mut scan = scan(&["north lamp"]);
    let mut inner = site("src.rs", 2, 2, "unused\n");
    inner.body = Err(BodyOmission::FileCap);
    let mut last = site("z.rs", 1, 1, "unused\n");
    last.body = Err(BodyOmission::TooManyBytes);
    scan.budget_definitions.sites = vec![site("src.rs", 1, 3, "outer text\n"), inner, last];
    let output = render(
        &report(&q, &scan, true),
        200,
        || true,
        |text: &str| {
            if text.contains("outer text") && text.contains("use skim FILE --symbol NAME\n") {
                201
            } else {
                text.len().div_ceil(2)
            }
        },
    );
    assert!(
        output
            .stdout
            .starts_with("bodies: 0 of 3; 1 byte cap; 1 file cap; 1 budget\n"),
        "{}",
        output.stdout
    );
    assert!(
        output
            .stdout
            .contains("  src.rs:2-2 north_lamp: file cap; use skim FILE --symbol NAME\n")
    );
    assert!(!output.stdout.contains("inside a printed body"));
    assert!(output.stderr[0].contains("bodies left out: src.rs:1-3 north_lamp"));
}

#[test]
fn a_large_view_does_not_reach_the_counter() {
    let q = query(false);
    let long = "X".repeat(20_000);
    let scan = scan(&[long.as_str(); 20]);
    let fake = Fake::default();
    let output = fake.run(&report(&q, &scan, false), 100, true);
    assert!(output.stdout.contains("beyond 0 of 20"));
    assert!(!fake.counted.borrow().is_empty());
    assert!(fake.counted.borrow().iter().all(|text| text.len() < 1024));
}

#[test]
fn joined_retries_stop_at_three_with_exact_counts() {
    let q = query(true);
    let scan = scan(&["north lamp"]);
    let mut scan = scan;
    let template = scan.files[0].clone();
    for index in 1..6 {
        let mut file = template.clone();
        file.path = format!("{index}.rs").into();
        scan.files.push(file);
    }
    let r = report(&q, &scan, false);
    let seen = RefCell::new(Vec::new());
    let output = render(
        &r,
        6,
        || true,
        |text: &str| {
            if text.contains("total:") && text.contains("files:") && text.contains("[skim]") {
                let counts = text
                    .lines()
                    .filter(|line| line.contains(" listed") || line.contains("elided beyond"))
                    .collect::<Vec<_>>()
                    .join(" | ");
                seen.borrow_mut().push(counts);
                return 11;
            }
            if text.contains("total:") && !text.contains("[skim]") {
                return 11;
            }
            1
        },
    );
    let seen = seen.into_inner();
    assert_eq!(seen.len(), 4, "{seen:?}");
    assert!(
        seen[0].contains("4 listed") && seen[0].contains("4 of 6"),
        "{seen:?}"
    );
    assert!(
        seen[3].contains("1 listed") && seen[3].contains("1 of 6"),
        "{seen:?}"
    );
    assert_eq!(output.stdout.lines().count(), 2);
    assert!(output.stdout.contains("beyond 0 of 6"));
    assert!(output.stdout.contains("total: 6 lines"));
}
