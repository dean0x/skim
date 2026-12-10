use std::cell::Cell;
use std::path::Path;

use super::*;
use crate::cmd::graph::{
    build::{self, Reason},
    walk,
};
use crate::cmd::search::matcher::{CaseMode, Matcher, MatcherSpec, PatternKind};
use crate::cmd::search::roles::Unlabelled;

fn file(index: usize, len: usize) -> FileStamp {
    FileStamp {
        index,
        stamp: build::Stamp { len, digest: 0 },
    }
}

fn omitted(lengths: &[usize]) -> Graph {
    Graph {
        unparsed: lengths
            .iter()
            .enumerate()
            .map(|(i, len)| (file(i, *len), Unlabelled::Budget.into()))
            .collect(),
        ..Graph::default()
    }
}

fn run(graph: &Graph, limits: Limits, read: impl FnMut(usize) -> Read) -> Check {
    let walk = walk::callers(graph, "target", 1, walk::Limits::default()).unwrap();
    check(graph, &walk, limits, read)
}

fn graph(files: &[(&str, &str)], limits: build::Limits) -> Graph {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let paths: Vec<_> = files.iter().map(|(path, _)| Path::new(path)).collect();
    build::build(
        &paths,
        &|i| Read::Text(files[i].1.to_owned()),
        build::Extract::Calls(build::QueryNames::callers("target")),
        limits,
        &pool,
    )
}

#[test]
fn every_unparsed_reason_counts_matches_but_not_substrings_or_case_variants() {
    let reasons = [
        Unlabelled::Budget.into(),
        Unlabelled::ParseCap.into(),
        Unlabelled::ParseFailed.into(),
        Unlabelled::WalkCap.into(),
        Reason::CallCap,
        Unlabelled::Changed.into(),
        Reason::EdgeCap,
    ];
    for reason in reasons {
        let graph = Graph {
            unparsed: vec![(file(0, 16), reason)],
            ..Graph::default()
        };
        let miss = run(&graph, Limits::default(), |_| {
            Read::Text("_target targeté TARGET".into())
        });
        assert!(miss.complete, "{reason:?}");
        assert_eq!(
            miss.rows[reason.key()],
            Counts {
                files: 1,
                matched: 0
            }
        );
        let hit = run(&graph, Limits::default(), |_| {
            Read::Text("_target (target)\n".into())
        });
        assert!(!hit.complete, "{reason:?}");
        assert_eq!(
            hit.rows[reason.key()],
            Counts {
                files: 1,
                matched: 1
            }
        );
    }
}

#[test]
fn the_pattern_uses_only_expanded_names_and_escapes_regex_characters() {
    let files = [
        (
            "a.ts",
            "function ob$ject() { target(); }\nfunction outer() { ob$ject(); }",
        ),
        ("b.ts", "// outer ob$ject"),
    ];
    let graph = graph(
        &files,
        build::Limits {
            parse_files: 1,
            ..build::Limits::default()
        },
    );
    let get = |i: usize| Read::Text(files[i].1.into());
    for (depth, expected, pattern_bytes) in [(1, true, 6), (2, false, 15)] {
        let result = walk::callers(&graph, "target", depth, walk::Limits::default()).unwrap();
        let verdict = check(&graph, &result, Limits::default(), get);
        assert_eq!(
            (verdict.complete, verdict.pattern_bytes),
            (expected, pattern_bytes)
        );
    }
    let result = walk::callers(&graph, "target", 2, walk::Limits::default()).unwrap();
    assert!(
        check(&graph, &result, Limits::default(), |_| Read::Text(
            "outer object".into()
        ))
        .complete
    );
}

#[test]
fn a_failed_reread_counts_as_a_match() {
    let result = run(&omitted(&[0]), Limits::default(), |_| {
        Read::LeftOut(LeftOut::Unreadable)
    });
    assert!(!result.complete);
    assert_eq!(result.rows["budget"].matched, 1);
}

#[test]
fn a_now_left_out_file_counts_as_a_match() {
    let result = run(&omitted(&[0]), Limits::default(), |_| {
        Read::LeftOut(LeftOut::Vanished)
    });
    assert!(!result.complete);
    assert_eq!(result.rows["budget"].matched, 1);
}

#[test]
fn a_planned_reread_above_the_cap_counts_every_file_without_a_read() {
    let graph = omitted(&[3, 3]);
    let at = Limits {
        reread_bytes: 6,
        ..Limits::default()
    };
    let read = |_: usize| Read::Text("abc".into());
    let result = run(&graph, at, read);
    assert!(result.complete);
    assert_eq!(result.reread_bytes, 6);
    let result = run(
        &graph,
        Limits {
            reread_bytes: 5,
            ..at
        },
        |_| panic!("must not read"),
    );
    assert!(!result.complete);
    assert_eq!(result.rows["budget"].matched, 2);
    assert_eq!(result.reread_bytes, 0);
    assert_eq!(
        result.notice(),
        Some("class A byte cap (planned): 2 files count as matches".into())
    );
}

#[test]
fn the_planned_cap_notice_names_one_file_and_is_absent_for_zero() {
    let limit = Limits {
        reread_bytes: 0,
        ..Limits::default()
    };
    for (lengths, notice) in [
        (&[][..], None),
        (
            &[1][..],
            Some("class A byte cap (planned): 1 file counts as a match"),
        ),
    ] {
        let result = run(&omitted(lengths), limit, |_| panic!("must not read"));
        assert_eq!(result.notice().as_deref(), notice);
    }
}

#[test]
fn file_growth_counts_the_crossing_file_and_all_unchecked_files_as_matches() {
    let graph = omitted(&[1, 1, 1]);
    let actual = ["x", "123456", "target"];
    let reads = Cell::new(0);
    let result = run(
        &graph,
        Limits {
            reread_bytes: 6,
            ..Limits::default()
        },
        |i| {
            reads.set(reads.get() + 1);
            Read::Text(actual[i].into())
        },
    );
    assert!(!result.complete);
    assert_eq!(reads.get(), 2);
    assert_eq!(result.rows["budget"].matched, 2);
    assert_eq!(result.reread_bytes, 7);
    assert_eq!(
        result.notice(),
        Some("class A byte cap (actual): 2 files count as matches".into())
    );
}

#[test]
fn a_pattern_above_the_cap_counts_every_file_without_a_compile_or_read() {
    let graph = omitted(&[0, 0]);
    let at = Limits {
        pattern_bytes: 6,
        ..Limits::default()
    };
    let result = run(&graph, at, |_| Read::Text("nothing".into()));
    assert!(result.complete);
    let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
    let result = check_with(
        &graph,
        &walk,
        Limits {
            pattern_bytes: 5,
            ..at
        },
        |_| panic!("must not read"),
        |_| -> Result<_, ()> { panic!("must not compile") },
    );
    assert!(!result.complete);
    assert_eq!(result.rows["budget"].matched, 2);
    assert_eq!(result.pattern_bytes, 6);
    assert_eq!(
        result.notice(),
        Some("class A pattern cap: 2 files count as matches".into())
    );
}

#[test]
fn a_pattern_at_the_cap_matches_whole_words_but_not_substrings() {
    let planted = format!("n{:04x}_{:057x}", 1, 1);
    let walk = Walk {
        seeds: crate::cmd::graph::seeds::SeedSet::from_query(&"s".repeat(64)).unwrap(),
        expanded_names: (1..MAX_PATTERN_BYTES / 64)
            .map(|i| build::Name::new(&format!("n{i:04x}_{i:057x}"), 63).unwrap())
            .collect(),
        hops: Vec::new(),
        nodes_visited: 0,
        edges_walked: 0,
    };
    let files = [format!("({planted})"), format!("_{planted} {planted}é")];
    let graph = omitted(&files.each_ref().map(String::len));
    let result = check(&graph, &walk, Limits::default(), |i| {
        Read::Text(files[i].clone())
    });
    assert_eq!(result.pattern_bytes, MAX_PATTERN_BYTES);
    assert_eq!(result.notice(), None);
    assert_eq!(
        result.rows["budget"],
        Counts {
            files: 2,
            matched: 1
        }
    );
    assert!(!result.complete);
}

const OVERLAP_ROWS: [(&str, bool); 7] = [
    ("éTarget étarget targeté", false),
    ("_target target0 target\u{301}", false),
    ("\u{200c}target target\u{203f}", false),
    ("target_suffix0", false),
    ("target_suffix", true),
    ("target_suffix$tail", true),
    ("💡target$", true),
];

#[test]
fn whole_word_agrees_with_search_word_boundaries() {
    let names = [
        "target",
        "target_suffix",
        "target_suffix$tail",
        "$t",
        "t$",
        "café",
    ];
    let neighbours = [
        "", " ", "_", "a", "0", "\u{663}", "é", "\u{301}", "\u{200c}", "\u{200d}", "\u{203f}", "$",
        ".", "💡", "\t",
    ];
    let rows: Vec<_> = names
        .iter()
        .flat_map(|name| {
            neighbours.iter().flat_map(move |before| {
                neighbours
                    .into_iter()
                    .map(move |after| format!("{before}{name}{after}"))
            })
        })
        .chain(OVERLAP_ROWS.map(|(line, _)| line.to_owned()))
        .collect();
    let search = names.map(|pattern| {
        Matcher::new(MatcherSpec {
            pattern,
            kind: PatternKind::Literal,
            case: CaseMode::Sensitive,
            word: true,
        })
        .unwrap()
    });
    for (patterns, reference) in std::iter::once((names.as_slice(), search.as_slice())).chain(
        names
            .iter()
            .map(std::slice::from_ref)
            .zip(search.iter().map(std::slice::from_ref)),
    ) {
        let graph = AhoCorasick::new(patterns).unwrap();
        let mut seen = [false; 2];
        for line in &rows {
            let expected = reference.iter().any(|matcher| matcher.is_match(line));
            let mut remaining = MAX_REREAD_CANDIDATES_PER_FILE;
            assert_eq!(
                whole_word(&graph, line, &mut remaining).unwrap(),
                expected,
                "{patterns:?}: {line:?}"
            );
            seen[usize::from(expected)] = true;
        }
        assert_eq!(seen, [true, true], "{patterns:?}");
    }
}

#[test]
fn whole_word_matching_checks_unicode_neighbours_and_overlapping_names() {
    let graph = omitted(&[0]);
    let mut walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
    walk.expanded_names
        .insert(build::Name::new("target_suffix", 13).unwrap());
    walk.expanded_names
        .insert(build::Name::new("target_suffix$tail", 18).unwrap());
    for (text, matched) in OVERLAP_ROWS {
        let result = check(&graph, &walk, Limits::default(), |_| {
            Read::Text(text.into())
        });
        assert_eq!(result.complete, !matched, "{text:?}");
    }
}

#[test]
fn the_overlap_cap_counts_only_files_over_budget() {
    // Each line gives two candidates and rejects both at the word boundary.
    let at_cap = "_target_suffix0\n".repeat(MAX_REREAD_CANDIDATES_PER_FILE / 2);
    let over_cap = format!("{at_cap}_target\n");
    let run = |files: [&str; 3]| {
        let graph = omitted(&files.map(str::len));
        let mut walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
        walk.expanded_names
            .insert(build::Name::new("target_suffix", 13).unwrap());
        check(&graph, &walk, Limits::default(), |i| {
            Read::Text(files[i].into())
        })
    };
    let at = run([&at_cap, &at_cap, &at_cap]);
    assert!(at.complete);
    assert_eq!(at.rows["budget"].matched, 0);
    assert_eq!(at.notice(), None);

    let over = run([&over_cap, &at_cap, &over_cap]);
    assert!(!over.complete);
    assert_eq!(over.rows["budget"].matched, 2);
    assert_eq!(
        over.notice().as_deref(),
        Some("class A overlap candidate cap: 2 files count as matches")
    );
}

#[test]
fn the_overlap_cap_and_the_actual_byte_cap_each_report_their_file_count() {
    let over = "_target\n".repeat(MAX_REREAD_CANDIDATES_PER_FILE + 1);
    let graph = omitted(&[1, 1, 1]);
    let limits = Limits {
        reread_bytes: over.len() + 1,
        ..Limits::default()
    };
    let result = run(&graph, limits, |i| Read::Text([&over, "ab"][i].into()));
    assert!(!result.complete);
    assert_eq!(result.rows["budget"].matched, 3);
    assert_eq!(
        result.notice().as_deref(),
        Some(
            "class A byte cap (actual): 2 files count as matches; class A overlap candidate cap: 1 file counts as a match"
        )
    );
}

#[test]
fn a_matcher_compile_error_counts_every_file_and_only_reports_fixed_text() {
    let graph = omitted(&[1, 1]);
    let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
    let result = check_with(
        &graph,
        &walk,
        Limits::default(),
        |_| panic!("must not read"),
        |_| Err("never print this error"),
    );
    assert!(!result.complete);
    assert_eq!(result.rows["budget"].matched, 2);
    assert_eq!(
        result.notice(),
        Some("class A matcher did not compile: 2 files count as matches".into())
    );
}

#[test]
fn a_first_matching_file_does_not_hide_the_counts_of_other_files() {
    let graph = Graph {
        unparsed: vec![
            (file(0, 6), Unlabelled::Budget.into()),
            (file(1, 6), Reason::CallCap),
        ],
        ..Graph::default()
    };
    let result = run(&graph, Limits::default(), |_| Read::Text("target".into()));
    assert_eq!(result.rows["budget"].matched, 1);
    assert_eq!(result.rows["call_cap"].matched, 1);
}

#[test]
fn each_class_b_cut_is_incomplete_without_a_class_a_read() {
    let graph = graph(
        &[(
            "a.rs",
            &format!(
                "fn a() {{ target(); }}\nfn {}() {{ long_target(); }}",
                "x".repeat(257)
            ),
        )],
        build::Limits::default(),
    );
    let default = walk::Limits::default();
    for (name, limits) in [
        (
            "target",
            walk::Limits {
                names_per_hop: 0,
                ..default
            },
        ),
        (
            "target",
            walk::Limits {
                nodes: 0,
                ..default
            },
        ),
        (
            "target",
            walk::Limits {
                edges: 0,
                ..default
            },
        ),
        ("long_target", default),
    ] {
        let walk = walk::callers(&graph, name, 1, limits).unwrap();
        assert!(
            !check(&graph, &walk, Limits::default(), |_| panic!(
                "no class A files"
            ))
            .complete
        );
    }
}

#[test]
fn left_out_and_long_callees_do_not_affect_the_verdict() {
    let paths = [Path::new("a.rs"), Path::new("b.rs")];
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let graph = build::build(
        &paths,
        &|i| {
            if i == 0 {
                Read::LeftOut(LeftOut::TooLarge)
            } else {
                Read::Text(format!("fn f() {{ {}(); }}", "x".repeat(257)))
            }
        },
        build::Extract::Calls(build::QueryNames::callers("target")),
        build::Limits::default(),
        &pool,
    );
    let result = run(&graph, Limits::default(), |_| panic!("outside class A"));
    assert!(result.complete);
    assert_eq!(
        graph.left_out.iter().find(|(_, n)| *n == 1),
        Some((LeftOut::TooLarge, 1))
    );
    assert_eq!(graph.long_names, 1);
}

fn syntax_fixture(path: &str, source: &str, matches: bool) {
    let graph = graph(&[(path, source)], build::Limits::default());
    let walk = walk::callers(&graph, "target", 2, walk::Limits::default()).unwrap();
    let result = check(&graph, &walk, Limits::default(), |_| {
        Read::Text(source.into())
    });
    assert_eq!(result.complete, !matches);
    assert_eq!(
        result.rows["syntax_error"],
        Counts {
            files: 1,
            matched: usize::from(matches)
        }
    );
    assert_eq!(graph.syntax_errors.len(), 1);
    assert!(!graph.edges.is_empty());
    assert!(graph.edges.keys().any(|key| key.name.as_str() == "formed"));
}

#[test]
fn python_syntax_error_keeps_edges_and_matches() {
    syntax_fixture("a.py", "def holder():\n    formed()\n    target(\n", true);
}

#[test]
fn python_syntax_error_keeps_edges_without_a_match() {
    syntax_fixture("a.py", "def holder():\n    formed()\n    other(\n", false);
}

#[test]
fn rust_syntax_error_keeps_edges_and_matches() {
    syntax_fixture("a.rs", "fn holder() { formed(); target( }", true);
}

#[test]
fn rust_syntax_error_keeps_edges_without_a_match() {
    syntax_fixture("a.rs", "fn holder() { formed(); other( }", false);
}

#[test]
fn impact_includes_the_seed_first_even_without_a_matching_key() {
    let graph = omitted(&[4]);
    let mut walk = walk::impact(
        &graph,
        super::super::seeds::SeedSet::from_query("zest").unwrap(),
        1,
        walk::Limits::default(),
    );
    for name in ["a$b", "zest"] {
        walk.expanded_names
            .insert(build::Name::new(name, 4).unwrap());
    }
    assert_eq!(pattern(&walk, 9), (vec!["zest", "a$b"], 9));
    assert_eq!(pattern(&walk, 4), (vec!["zest"], 9));
    let result = check(&graph, &walk, Limits::default(), |_| {
        Read::Text("zest".into())
    });
    assert!(!result.complete);
    assert_eq!(result.rows["budget"].matched, 1);
}

#[test]
fn impact_counts_hidden_use_holders_without_a_reread() {
    let seeds = super::super::seeds::SeedSet::from_query("target").unwrap();
    let path = Path::new("a.rs");
    let source = format!("fn {}() {{ let _ = target; }}", "h".repeat(257));
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let graph = build::build(
        &[path],
        &|_| Read::Text(source.clone()),
        build::Extract::CallsAndUses(build::UseQuery { seeds: &seeds }),
        build::Limits::default(),
        &pool,
    );
    let walk = walk::impact(&graph, seeds, 1, walk::Limits::default());
    assert_eq!(walk.hops[0].hidden_long_holders, 1);
    assert!(walk.hops[0].edges.is_empty());
    assert!(
        !check(&graph, &walk, Limits::default(), |_| panic!(
            "no class A files"
        ))
        .complete
    );
}

#[test]
fn impact_counts_matcher_failure_and_overlap_cut_as_matches() {
    let text = "_target _target _target";
    let graph = omitted(&[text.len()]);
    let walk = walk::impact(
        &graph,
        super::super::seeds::SeedSet::from_query("target").unwrap(),
        1,
        walk::Limits::default(),
    );
    let limits = Limits {
        candidates_per_file: 2,
        ..Limits::default()
    };
    let cut = check(&graph, &walk, limits, |_| Read::Text(text.into()));
    assert!(!cut.complete);
    assert_eq!(cut.max_candidates_per_file(), 3);
    assert_eq!(cut.rows["budget"].matched, 1);
    assert_eq!(
        cut.notice().as_deref(),
        Some("class A overlap candidate cap: 1 file counts as a match")
    );
    let failed = check_with(
        &graph,
        &walk,
        limits,
        |_| panic!("must not read"),
        |_| Err(()),
    );
    assert!(!failed.complete);
    assert_eq!(failed.rows["budget"].matched, 1);
    assert_eq!(
        failed.notice().as_deref(),
        Some("class A matcher did not compile: 1 file counts as a match")
    );
}
