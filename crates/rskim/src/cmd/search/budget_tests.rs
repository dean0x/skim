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
        body: Ok(WholeDefText::fixture(text)),
    }
}

fn scan(lines: &[&str]) -> ScanOutput {
    let mut scan = ScanOutput {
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
        path: "src.rs".into(),
        prior: FilePrior::Source,
        lines: lines.len() as u32,
        word_lines: vec![lines.len() as u32; 2],
        name_hit: false,
        unlabelled: None,
        roles: Default::default(),
        assigned_calls: 0,
        call_shape_counts: Default::default(),
        links: Default::default(),
        best_declaration: None,
        defs: Vec::new(),
        def_declarations: 0,
        def_body: None,
        records: Vec::new(),
        context: Vec::new(),
    };
    for (index, text) in lines.iter().enumerate() {
        file.roles.add(Role::Call);
        file.records.push(Record {
            line: index as u32 + 1,
            column: 1,
            role: Role::Call,
            holder: None,
            def_lines: None,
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
            |text| {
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
            |text| {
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
        |text| {
            assert_eq!(fake.ready_calls.get(), 1);
            fake.counted.borrow_mut().push(text.to_owned());
            text.len().div_ceil(2)
        },
    );
    assert!(!fake.counted.borrow().is_empty());
    assert!(output.stdout.contains("bodies: 20 of 29; 1 line cap; 1 byte cap; 1 file cap; 2 per-file site cap; 3 global site cap; 1 body limit; 4 unparsed files"), "{}", output.stdout);
    assert_eq!(output.stdout.matches("keep this body").count(), 20);
    assert!(!output.stdout.contains("body20.rs"));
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
    scan.budget_definitions.sites = vec![site("src.rs", 1, 2, &long)];
    let fake = Fake::default();
    let output = fake.run(&report(&q, &scan, true), 185, false);
    assert!(output.stdout.len() <= 185);
    assert!(!output.stdout.contains("long body") && !output.stdout.contains("def src.rs:1-2"));
    assert!(
        output
            .stderr
            .iter()
            .any(|note| note.contains("cl100k unavailable"))
    );
    assert_eq!(fake.ready_calls.get(), 1);
    assert!(fake.counted.borrow().is_empty());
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
        |text| {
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
