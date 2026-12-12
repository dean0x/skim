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
    check(graph, &walk, limits, None, read)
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

/// Use the actual scope and parse rules before injecting a completeness read.
fn cycle_graph(
    paths: &[&str],
    read: impl Fn(usize) -> Read + Sync,
    limits: build::Limits,
) -> Graph {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let paths: Vec<_> = paths.iter().map(Path::new).collect();
    build::build(&paths, &read, build::Extract::Specifiers, limits, &pool)
}

#[test]
fn cycles_checks_import_and_export_as_whole_words_in_unparsed_files() {
    let paths = ["a.ts", "b.js", "c.py", "d.py"];
    let files = [
        "import './b'",
        "export * from './a'",
        "from a import b",
        "_import exporté IMPORT",
    ];
    let read = |i: usize| Read::Text(files[i].into());
    let graph = cycle_graph(
        &paths,
        read,
        build::Limits {
            parse_files: 0,
            ..build::Limits::default()
        },
    );
    let result = check_cycles(&graph, Limits::default(), read);
    assert!(!result.complete);
    assert_eq!(
        result.rows["budget"],
        Counts {
            files: 4,
            matched: 3
        }
    );
    assert_eq!(result.pattern_bytes, 13);
    let miss = check_cycles(&graph, Limits::default(), |_| read(3));
    assert!(miss.complete);
    assert_eq!(miss.rows["budget"].matched, 0);
}

#[test]
fn cycles_keeps_import_rows_in_a_recovered_tree_and_checks_the_file() {
    let source = "import x\nx = (\n";
    let graph = cycle_graph(
        &["a.py"],
        |_| Read::Text(source.into()),
        build::Limits::default(),
    );
    assert_eq!(
        (
            graph.files.len(),
            graph.syntax_errors.len(),
            graph.imports.len()
        ),
        (1, 1, 1)
    );
    let hit = check_cycles(&graph, Limits::default(), |_| Read::Text(source.into()));
    assert!(!hit.complete);
    assert_eq!(
        hit.rows["syntax_error"],
        Counts {
            files: 1,
            matched: 1
        }
    );

    let source = "x = (\n";
    let graph = cycle_graph(
        &["a.py"],
        |_| Read::Text(source.into()),
        build::Limits::default(),
    );
    let miss = check_cycles(&graph, Limits::default(), |_| Read::Text(source.into()));
    assert!(miss.complete);
    assert_eq!(
        miss.rows["syntax_error"],
        Counts {
            files: 1,
            matched: 0
        }
    );
}

#[test]
fn cycles_checks_import_and_export_in_ts_and_js_syntax_errors() {
    for (path, source, matched) in [
        ("a.ts", "import './b';\nfunction broken() {\n", 1),
        ("a.ts", "const _import = 0;\nfunction broken() {\n", 0),
        ("b.js", "export * from './a';\nfunction broken() {\n", 1),
        ("b.js", "const exported = 0;\nfunction broken() {\n", 0),
    ] {
        let read = |_| Read::Text(source.into());
        let graph = cycle_graph(&[path], read, build::Limits::default());
        assert_eq!(graph.syntax_errors.len(), 1, "{path}: {source}");
        let result = check_cycles(&graph, Limits::default(), read);
        assert_eq!(result.complete, matched == 0, "{path}: {source}");
        assert_eq!(
            result.rows["syntax_error"],
            Counts { files: 1, matched },
            "{path}: {source}"
        );
    }
}

#[test]
fn cycles_counts_a_failed_reread_as_a_match() {
    let result = check_cycles(&omitted(&[1]), Limits::default(), |_| {
        Read::LeftOut(LeftOut::Unreadable)
    });
    assert!(!result.complete);
    assert_eq!(result.rows["budget"].matched, 1);
    assert_eq!(result.read_failed, 1);
}

#[test]
fn cycles_counts_a_now_left_out_file_as_a_match() {
    let result = check_cycles(&omitted(&[1]), Limits::default(), |_| {
        Read::LeftOut(LeftOut::Vanished)
    });
    assert!(!result.complete);
    assert_eq!(result.rows["budget"].matched, 1);
    assert_eq!(result.now_left_out, 1);
}

#[test]
fn cycles_counts_a_reread_above_the_byte_cap_as_a_match() {
    let limits = Limits {
        reread_bytes: 1,
        ..Limits::default()
    };
    let result = check_cycles(&omitted(&[1]), limits, |_| Read::Text("xx".into()));
    assert!(!result.complete);
    assert_eq!(result.rows["budget"].matched, 1);
    assert_eq!(
        result.class_a_notice().as_deref(),
        Some("class A byte cap (actual): 1 file counts as a match")
    );
}

#[test]
fn cycles_counts_an_overlap_candidate_cap_as_a_match() {
    let limits = Limits {
        candidates_per_file: 1,
        ..Limits::default()
    };
    let result = check_cycles(&omitted(&[1, 1]), limits, |i| {
        Read::Text(["_import _export", "_import"][i].into())
    });
    assert!(!result.complete);
    assert_eq!(
        result.rows["budget"],
        Counts {
            files: 2,
            matched: 1
        }
    );
    assert_eq!(
        result.class_a_notice().as_deref(),
        Some("class A overlap candidate cap: 1 file counts as a match")
    );
}

#[test]
fn cycles_counts_matcher_failure_as_a_match_for_each_class_a_file() {
    let result = check_cycles_with(
        &omitted(&[1, 1]),
        Limits {
            pattern_bytes: 13,
            ..Limits::default()
        },
        |_| panic!("must not read"),
        |_| Err("do not expose this error"),
    );
    assert!(!result.complete);
    assert_eq!(
        result.rows["budget"],
        Counts {
            files: 2,
            matched: 2
        }
    );
    assert_eq!(
        result.class_a_notice().as_deref(),
        Some("class A matcher did not compile: 2 files count as matches")
    );
}

#[test]
fn cycles_specifier_cap_is_incomplete_without_a_word_match() {
    let limits = build::Limits {
        specifiers_per_file: 0,
        ..build::Limits::default()
    };
    let graph = cycle_graph(&["a.ts"], |_| Read::Text("import './b'".into()), limits);
    let result = check_cycles(&graph, Limits::default(), |_| Read::Text("x".into()));
    assert!(!result.complete);
    assert_eq!(
        result.rows["specifier_cap"],
        Counts {
            files: 1,
            matched: 0
        }
    );
}

#[test]
fn cycles_import_edge_cap_is_incomplete_without_a_word_match() {
    let limits = build::Limits {
        import_edges_total: 0,
        ..build::Limits::default()
    };
    let graph = cycle_graph(&["a.ts"], |_| Read::Text("import './b'".into()), limits);
    let result = check_cycles(&graph, Limits::default(), |_| Read::Text("x".into()));
    assert!(!result.complete);
    assert_eq!(
        result.rows["import_edge_cap"],
        Counts {
            files: 1,
            matched: 0
        }
    );
}

#[test]
fn cycles_long_specifier_is_incomplete_without_a_reread() {
    let source = format!("import './{}'", "x".repeat(255));
    let graph = cycle_graph(
        &["a.ts"],
        |_| Read::Text(source.clone()),
        build::Limits::default(),
    );
    assert_eq!(graph.long_specifiers, 1);
    let result = check_cycles(&graph, Limits::default(), |_| panic!("no class A file"));
    assert!(!result.complete);
}

#[test]
fn cycles_ignores_unresolved_specifiers_left_out_files_and_other_languages() {
    let paths = ["a.ts", "b.py", "c.rs"];
    let read = |i| match i {
        0 => Read::Text("import './missing'".into()),
        1 => Read::LeftOut(LeftOut::Binary),
        _ => panic!("outside cycles scope"),
    };
    let graph = cycle_graph(&paths, read, build::Limits::default());
    let paths = paths.map(Path::new);
    assert_eq!(build::cycle_report(&graph, &paths).counts.unresolved, 1);
    let result = check_cycles(&graph, Limits::default(), |_| panic!("no class A file"))
        .with_accounting(&graph, 1, 1, 4);
    assert!(result.complete);
    assert!(result.rows.is_empty());
    let mismatch = result.with_accounting(&graph, 1, 1, 5);
    assert!(!mismatch.complete);
    assert!(
        mismatch
            .accounting_notice
            .unwrap()
            .contains("out of scope: 1")
    );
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
        let verdict = check(&graph, &result, Limits::default(), None, get);
        assert_eq!(
            (verdict.complete, verdict.pattern_bytes),
            (expected, pattern_bytes)
        );
    }
    let result = walk::callers(&graph, "target", 2, walk::Limits::default()).unwrap();
    assert!(
        check(&graph, &result, Limits::default(), None, |_| Read::Text(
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
fn a_class_a_stop_keeps_its_notice_and_reports_all_seed_losses() {
    let mut result = run(
        &omitted(&[1]),
        Limits {
            reread_bytes: 0,
            ..Limits::default()
        },
        |_| panic!("must not read"),
    );
    result.seed_loss = SeedLoss {
        cut: 2,
        long: 3,
        truncated: true,
        ..SeedLoss::default()
    };

    assert_eq!(
        result.class_a_notice().as_deref(),
        Some("class A byte cap (planned): 1 file counts as a match")
    );
    assert_eq!(
        result.notice().as_deref(),
        Some(concat!(
            "class A byte cap (planned): 1 file counts as a match; ",
            "seed loss: 2 seeds cut; 3 long seed names dropped; declaration scan truncated"
        ))
    );
}

#[test]
fn the_planned_cap_counts_matches_only_with_a_nonempty_name_set() {
    let graph = omitted(&[3, 3]);
    let limits = Limits {
        reread_bytes: 5,
        ..Limits::default()
    };
    let (_, scan) = path_scan("empty.rs", "// no seeds");
    let (seeds, loss) = scan.select();
    let empty = walk::impact(&graph, seeds, 1, walk::Limits::default());
    let read = |_| panic!("must not read");

    let result = check(&graph, &empty, limits, Some(loss), read);
    assert!(result.complete, "{:?}", result.notice());
    assert!(result.notice().is_none());

    let seeds = super::super::seeds::SeedSet::from_query("target").unwrap();
    let named = walk::impact(&graph, seeds, 1, walk::Limits::default());
    let result = check(&graph, &named, limits, None, read);
    assert!(!result.complete);
    assert_eq!(result.rows["budget"].matched, 2);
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
        None,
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
    let result = check(&graph, &walk, Limits::default(), None, |i| {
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
        let result = check(&graph, &walk, Limits::default(), None, |_| {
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
        check(&graph, &walk, Limits::default(), None, |i| {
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
        None,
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
            !check(&graph, &walk, Limits::default(), None, |_| panic!(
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
    let result = check(&graph, &walk, Limits::default(), None, |_| {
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
    let result = check(&graph, &walk, Limits::default(), None, |_| {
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
        build::Extract::CallsAndUses(build::UseQuery {
            seeds: &seeds,
            mode: build::ImpactMode::Name,
        }),
        build::Limits::default(),
        &pool,
    );
    let walk = walk::impact(&graph, seeds, 1, walk::Limits::default());
    assert_eq!(walk.hops[0].hidden_long_holders, 1);
    assert!(walk.hops[0].edges.is_empty());
    assert!(
        !check(&graph, &walk, Limits::default(), None, |_| panic!(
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
    let cut = check(&graph, &walk, limits, None, |_| Read::Text(text.into()));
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
        None,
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

fn path_scan(path: &str, text: &str) -> (build::TargetFile, super::super::seeds::SeedScan) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(path), text).unwrap();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let source = super::super::read::GraphSource::open(Some(dir.path()), &pool).unwrap();
    let index = source.target(path).unwrap();
    let scan = super::super::seeds::seeds(&source, index).unwrap();
    let family =
        build::Family::of(rskim_core::Language::from_path(Path::new(path)).unwrap()).unwrap();
    (
        build::TargetFile {
            index,
            stamp: scan.stamp,
            family,
        },
        scan,
    )
}

fn path_build(
    paths: &[&Path],
    read: &(impl Fn(usize) -> Read + Sync),
    target: build::TargetFile,
    seeds: &super::super::seeds::SeedSet,
    limits: build::Limits,
) -> Graph {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    build::build(
        paths,
        read,
        build::Extract::CallsAndUses(build::UseQuery {
            seeds,
            mode: build::ImpactMode::Path(target),
        }),
        limits,
        &pool,
    )
}

#[test]
fn impact_path_reports_each_partial_empty_scan_without_a_word_match() {
    let nested = format!(
        "export default function () {{ {}work();{} }}",
        "{".repeat(510),
        "}".repeat(510)
    );
    let long = format!("fn {}() {{}}", "h".repeat(257));
    for (path, text, notice) in [
        (
            "a.ts",
            nested.as_str(),
            "seed loss: declaration scan truncated",
        ),
        (
            "a.rs",
            "fn (",
            "seed loss: declaration scan has a syntax error",
        ),
        ("a.rs", long.as_str(), "seed loss: 1 long seed name dropped"),
    ] {
        let (target, scan) = path_scan(path, text);
        let (seeds, loss) = scan.select();
        assert_eq!(seeds.iter().count(), 0);
        let graph = path_build(
            &[Path::new(path)],
            &|_| Read::Text(text.into()),
            target,
            &seeds,
            build::Limits::default(),
        );
        let walk = walk::impact(&graph, seeds, 1, walk::Limits::default());
        assert!(!walk.cut());
        let result = check(&graph, &walk, Limits::default(), Some(loss), |_| {
            Read::Text(text.into())
        });
        assert!(!result.complete, "{notice}");
        assert_eq!(
            result.rows.values().map(|row| row.matched).sum::<usize>(),
            0
        );
        assert_eq!(result.notice().as_deref(), Some(notice));
    }
}

#[test]
fn impact_path_does_not_serve_a_cut_seed_and_keeps_seed_loss_in_the_verdict() {
    use super::super::seeds::MAX_SEEDS;
    let text = (0..=MAX_SEEDS)
        .rev()
        .map(|n| format!("fn seed{n:04}() {{}}\n"))
        .collect::<String>();
    let uses = format!("fn external() {{ seed0000; seed{MAX_SEEDS:04}; }}");
    let (target, scan) = path_scan("a.rs", &text);
    let (seeds, loss) = scan.select();
    let graph = path_build(
        &[Path::new("a.rs"), Path::new("b.rs")],
        &|i| Read::Text([&text, &uses][i].to_string()),
        target,
        &seeds,
        build::Limits::default(),
    );
    assert_eq!(graph.use_rows_extracted_total, 1);
    let walk = walk::impact(&graph, seeds, 2, walk::Limits::default());
    let seen: Vec<_> = walk
        .hops
        .iter()
        .flat_map(|hop| &hop.edges)
        .map(|edge| edge.key.name.as_str())
        .collect();
    assert_eq!(seen, ["seed0000"]);
    assert_eq!(walk.seeds.iter().count(), MAX_SEEDS);
    assert_eq!(
        walk.seeds.iter().last(),
        Some(format!("seed{:04}", MAX_SEEDS - 1).as_str())
    );
    assert!(!walk.cut());
    let result = check(&graph, &walk, Limits::default(), Some(loss), |_| {
        panic!("no class A files")
    });
    assert!(!result.complete);
    assert_eq!(result.notice().as_deref(), Some("seed loss: 1 seed cut"));
}

#[test]
fn impact_path_keeps_seed_names_first_in_the_class_a_pattern() {
    let text = "fn zest() {}";
    let (target, scan) = path_scan("a.rs", text);
    let (seeds, loss) = scan.select();
    let files = [
        text,
        "fn alpha() { let _ = zest; }",
        "fn outer() { alpha(); }",
        "zest",
    ];
    let graph = path_build(
        &["a.rs", "b.rs", "c.rs", "d.rs"].map(Path::new),
        &|i| Read::Text(files[i].into()),
        target,
        &seeds,
        build::Limits {
            parse_files: 3,
            ..build::Limits::default()
        },
    );
    let walk = walk::impact(&graph, seeds, 2, walk::Limits::default());
    let result = check_with(
        &graph,
        &walk,
        Limits::default(),
        Some(loss),
        |i| Read::Text(files[i].into()),
        |names| {
            assert_eq!(names, ["zest", "alpha"]);
            AhoCorasick::new(names)
        },
    );
    assert!(!result.complete);
    assert_eq!(result.rows["budget"].matched, 1);
}

#[test]
fn impact_path_reports_target_changes_on_each_read_even_without_seeds() {
    for text in ["fn target() {}", "// no seeds"] {
        let (target, _) = path_scan("a.rs", text);
        for stage in [1, 2, 3] {
            for vanished in [false, true] {
                let (_, scan) = path_scan("a.rs", text);
                let (seeds, loss) = scan.select();
                let read = |visit| match (visit >= stage, vanished) {
                    (false, _) => Read::Text(text.into()),
                    (true, true) => Read::LeftOut(LeftOut::Vanished),
                    (true, false) => Read::Text("fn differ() {}".into()),
                };
                let visits = std::sync::atomic::AtomicUsize::new(1);
                let graph = path_build(
                    &[Path::new("a.rs")],
                    &|_| read(visits.fetch_add(1, std::sync::atomic::Ordering::Relaxed)),
                    target,
                    &seeds,
                    build::Limits {
                        parse_files: if stage == 3 { 0 } else { 1 },
                        ..build::Limits::default()
                    },
                );
                let walk = walk::impact(&graph, seeds, 1, walk::Limits::default());
                assert!(!walk.cut());
                let result = check(&graph, &walk, Limits::default(), Some(loss), |_| read(3));
                assert!(
                    !result.complete,
                    "{text}, stage {stage}, vanished {vanished}"
                );
                assert_eq!(
                    result.notice().as_deref(),
                    Some("seed loss: target changed or left the universe")
                );
            }
        }
    }
}

#[test]
fn impact_path_keeps_a_verified_empty_scan_complete_when_the_target_is_unchanged() {
    let text = "// no seeds";
    let path = Path::new("a.rs");
    let (target, scan) = path_scan("a.rs", text);
    let (seeds, loss) = scan.select();
    let graph = path_build(
        &[path],
        &|_| Read::Text(text.into()),
        target,
        &seeds,
        build::Limits {
            parse_files: 0,
            ..build::Limits::default()
        },
    );
    let walk = walk::impact(&graph, seeds, 1, walk::Limits::default());
    let result = check(&graph, &walk, Limits::default(), Some(loss), |_| {
        Read::Text(text.into())
    });
    assert!(result.complete);
    assert_eq!(result.reread_bytes, text.len());
    assert!(result.notice().is_none());
}
