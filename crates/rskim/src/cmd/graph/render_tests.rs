use super::*;
use crate::ExitCode;
use crate::cmd::graph::cycles::{CycleCounts, CycleGroup, CycleReport, Kinds, Pair};
use crate::cmd::graph::{Query, args, build, complete, run_query, seeds, walk};
use crate::cmd::search::roles::SpecifierKind;
use crate::cmd::search::scan::MAX_NAME_BYTES;
use crate::cmd::search::universe::LeftOut;

fn with_cycles<T>(
    paths: &[&Path],
    cycles: CycleReport,
    json: bool,
    use_report: impl FnOnce(&Report<'_>) -> T,
) -> T {
    let graph = Graph {
        out_of_scope: 2,
        ..Graph::default()
    };
    let check = complete::check_cycles(&graph, complete::Limits::default(), |_| unreachable!());
    let report = Report::for_cycles(json, &graph, cycles, &check, context(paths));
    use_report(&report)
}

fn ring(start: usize, size: usize) -> CycleGroup {
    let members: Vec<_> = (start..start + size).collect();
    let kinds = Kinds::from_kind(SpecifierKind::Value);
    let pairs = members
        .iter()
        .enumerate()
        .map(|(i, &from)| Pair {
            from,
            to: members[(i + 1) % size],
            kinds,
        })
        .collect();
    CycleGroup {
        example: members.clone(),
        members,
        pairs,
        kinds,
        load_time: true,
    }
}

#[test]
fn cycles_json_v1_keeps_all_pairs_and_separates_self_imports() {
    let paths = ["a.ts", "b.ts", "c.ts", "self.ts"].map(Path::new);
    let mut group = ring(0, 3);
    group.pairs.insert(
        1,
        Pair {
            from: 1,
            to: 1,
            kinds: group.kinds,
        },
    );
    let cycles = CycleReport {
        groups: vec![group],
        self_imports: vec![ring(3, 1)],
        counts: CycleCounts {
            resolved: 5,
            unresolved: 1,
            refused: 2,
            dropped: 0,
            target_not_parsed: 3,
            pairs: 5,
            vertices: 4,
        },
    };
    let (value, notices) = with_cycles(&paths, cycles, true, |report| {
        json_view(report, |_| unreachable!())
    });
    assert_eq!(
        value,
        json!({
            "version": 1, "op": "cycles", "complete": true,
            "bounds": {"class_a": {}, "class_a_stop": null, "read_failed": 0, "now_left_out": 0, "text_hidden": 0},
            "left_out": {"binary": 0, "not_utf8": 0, "too_large": 0, "unreadable": 0, "vanished": 0, "outside_root": 0, "symlink": 0},
            "parse": {"files": 0, "bytes": 0, "admitted": 0, "not_code": 1, "syntax_error": 0, "unparsed": {}},
            "notices": [], "duration_ms": 12,
            "groups": [{"members": ["a.ts", "b.ts", "c.ts"], "member_count": 3,
                        "pairs": [{"from": "a.ts", "to": "b.ts", "kinds": ["value"]},
                                  {"from": "b.ts", "to": "b.ts", "kinds": ["value"]},
                                  {"from": "b.ts", "to": "c.ts", "kinds": ["value"]},
                                  {"from": "c.ts", "to": "a.ts", "kinds": ["value"]}],
                        "example": ["a.ts", "b.ts", "c.ts"], "example_edges": 3, "edge_count": 4,
                        "kinds": ["value"], "load_time": true, "path_lossy": false}],
            "self_imports": [{"members": ["self.ts"], "member_count": 1,
                              "pairs": [{"from": "self.ts", "to": "self.ts", "kinds": ["value"]}],
                              "example": ["self.ts"], "example_edges": 1, "edge_count": 1,
                              "kinds": ["value"], "load_time": true, "path_lossy": false}],
            "counts": {"resolved": 5, "unresolved": 1, "refused": 2, "dropped": 0,
                       "target_not_parsed": 3, "pairs": 5, "vertices": 4, "out_of_scope": 2},
        })
    );
    assert!(notices.is_empty());
}

#[test]
fn cycles_empty_json_has_empty_lists_and_no_walk_fields() {
    let (value, notices) = with_cycles(&[], CycleReport::default(), true, |report| {
        assert!(!report.found());
        json_view(report, |_| unreachable!())
    });
    assert_eq!(value["groups"], json!([]));
    assert_eq!(value["self_imports"], json!([]));
    assert_eq!(value["bounds"].get("class_a_stop"), Some(&Value::Null));
    for field in ["query", "walk", "hops", "edges"] {
        assert!(value.get(field).is_none(), "unexpected {field}");
    }
    assert_eq!(notices, ["no import cycle in 0 parsed files"]);
    assert_eq!(value["notices"], json!(notices));
}

#[test]
fn cycles_text_lists_exact_omissions_without_changing_complete() {
    let self_index = 5000 + 2 * (MAX_GROUPS_LISTED + 1);
    let names: Vec<_> = (0..=self_index).map(|i| format!("{i:04}.ts")).collect();
    let paths: Vec<_> = names.iter().map(Path::new).collect();
    let cycles = || CycleReport {
        groups: std::iter::once(ring(0, 5000))
            .chain((0..=MAX_GROUPS_LISTED).map(|i| ring(5000 + 2 * i, 2)))
            .collect(),
        self_imports: vec![ring(self_index, 1)],
        counts: CycleCounts::default(),
    };
    let text = with_cycles(&paths, cycles(), false, |report| {
        let Payload::Cycles { result, .. } = &report.payload else {
            unreachable!()
        };
        let max =
            9 * MAX_MEMBERS_LISTED + 15 * MAX_EXAMPLE_EDGES_LISTED + 170 * MAX_GROUPS_LISTED + 500;
        let text = CycleRender { report, result }.text(max).unwrap();
        assert!(text.chars().count() < max);
        text
    });
    assert!(text.contains("  2 more groups\n"));
    assert!(text.contains(&format!("{} more members", 5000 - MAX_MEMBERS_LISTED)));
    assert!(text.contains(&format!("{} more edges", 5000 - MAX_EXAMPLE_EDGES_LISTED)));
    let example = text
        .lines()
        .find(|line| line.starts_with("  example: "))
        .unwrap();
    assert_eq!(example.matches(" -> ").count(), MAX_EXAMPLE_EDGES_LISTED);
    assert!(text.contains(&format!("  example: {self_index}.ts -> {self_index}.ts\n")));
    assert!(text.ends_with("specifiers: 0 resolved, 0 unresolved, 0 refused, 0 dropped, 0 targets not parsed; out_of_scope: 2\ncomplete: true\n"));
    let (value, _) = with_cycles(&paths, cycles(), true, |report| {
        json_view(report, |_| unreachable!())
    });
    assert_eq!(
        value["groups"].as_array().unwrap().len(),
        MAX_GROUPS_LISTED + 2
    );
    assert_eq!(
        value["groups"][0]["members"].as_array().unwrap().len(),
        5000
    );
    assert_eq!(
        value["groups"][0]["example"].as_array().unwrap().len(),
        5000
    );
}

#[test]
fn cycles_text_character_cut_keeps_the_footer_and_counts_whole_blocks() {
    let long = format!("{}.ts", "é".repeat(MAX_STDOUT_CHARS));
    let paths = ["a.ts", "b.ts", long.as_str(), "self.ts"].map(Path::new);
    let cycles = CycleReport {
        groups: vec![ring(0, 2), ring(1, 2)],
        self_imports: vec![ring(3, 1)],
        counts: CycleCounts::default(),
    };
    let text = with_cycles(&paths, cycles, false, |report| {
        collect(report, |_| unreachable!()).0
    });
    assert!(text.chars().count() < MAX_STDOUT_CHARS);
    assert!(text.contains("[skim] cycle blocks elided beyond 1 of 3 — use --json for all cycles (2 hidden by the text limit)\n"), "{text}");
    assert!(text.contains("groups: 2; self-imports: 1\n"));
    assert!(text.ends_with("complete: true\n"));
}

#[cfg(unix)]
#[test]
fn cycles_quotes_control_and_non_utf8_paths_without_losing_the_flag() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let paths = [
        Path::new("a\u{202e}\x1b.ts"),
        Path::new(OsStr::from_bytes(b"b\xff.ts")),
    ];
    let cycles = || CycleReport {
        groups: vec![ring(0, 2)],
        ..CycleReport::default()
    };
    let text = with_cycles(&paths, cycles(), false, |report| {
        collect(report, |_| unreachable!()).0
    });
    let visible = [r#""a\342\200\256\033.ts""#, r#""b\377.ts""#];
    for path in visible {
        assert!(text.contains(path), "{text}");
    }
    assert!(!text.contains(['\x1b', '\u{202e}']));
    let (value, _) = with_cycles(&paths, cycles(), true, |report| {
        json_view(report, |_| unreachable!())
    });
    assert_eq!(value["groups"][0]["members"], json!(visible));
    assert_eq!(value["groups"][0]["example"], json!(visible));
    assert_eq!(value["groups"][0]["pairs"][0]["from"], visible[0]);
    assert_eq!(value["groups"][0]["pairs"][0]["to"], visible[1]);
    assert_eq!(value["groups"][0]["path_lossy"], true);
}

#[test]
fn callers_returns_success_for_a_call_in_a_real_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("fixture.rs"), "fn outer() { target(); }\n").unwrap();
    let flags = args::CallerFlags {
        name: "target",
        depth: 1,
        limit: 1,
        offset: 0,
        root: Some(dir.path()),
        json: true,
    };
    assert_eq!(run_query(Query::Callers(&flags)), ExitCode::SUCCESS);
}

#[test]
fn callers_returns_one_when_a_name_has_no_calls() {
    let dir = tempfile::tempdir().unwrap();
    let flags = args::CallerFlags {
        name: "absent",
        depth: 1,
        limit: 1,
        offset: 0,
        root: Some(dir.path()),
        json: false,
    };
    assert_eq!(run_query(Query::Callers(&flags)), ExitCode::from(1));
}

fn flags(json: bool) -> CallerFlags<'static> {
    let argv = ["callers", "target"].map(str::to_owned);
    let args::Action::Callers(parsed) = args::parse_flags(&argv).unwrap() else {
        panic!("expected callers");
    };
    CallerFlags {
        name: "target",
        depth: parsed.depth,
        limit: parsed.limit,
        offset: parsed.offset,
        root: None,
        json,
    }
}

fn build_fixture(paths: &[&Path], files: &[&str], limits: build::Limits) -> Graph {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    build::build(
        paths,
        &|i| Read::Text(files[i].to_owned()),
        build::Extract::Calls(build::QueryNames::callers("target")),
        limits,
        &pool,
    )
}

fn context<'a>(paths: &'a [&'a Path]) -> Context<'a> {
    Context {
        paths,
        root_notice: None,
        listing_left_out: LeftOutCounts::default(),
        not_code: 1,
        duration_ms: 12,
    }
}

fn collect(report: &Report<'_>, read: impl FnMut(usize) -> Read) -> (String, Vec<String>) {
    let mut out = Vec::new();
    let notices = report
        .write(&mut out, &mut UsageRead::new(read), |_| {})
        .unwrap();
    (String::from_utf8(out).unwrap(), notices)
}

fn json_view(report: &Report<'_>, read: impl FnMut(usize) -> Read) -> (Value, Vec<String>) {
    let (output, notices) = collect(report, read);
    assert_eq!(output.lines().count(), 1);
    (serde_json::from_str(&output).unwrap(), notices)
}

#[test]
fn a_complete_miss_names_zero_one_or_two_parsed_files_and_definitions() {
    let paths = [Path::new("a.rs"), Path::new("b.rs")];
    let files = ["fn target() {}", "fn target() {}"];
    for (count, note) in [
        (0, "0 parsed files (0 definitions)"),
        (1, "1 parsed file (1 definition)"),
        (2, "2 parsed files (2 definitions)"),
    ] {
        let paths = &paths[..count];
        let graph = build_fixture(paths, &files[..count], build::Limits::default());
        let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
        let check = complete::check(
            &graph,
            &walk,
            complete::Limits::default(),
            None,
            |_| unreachable!(),
        );
        let flags = flags(false);
        let report = Report::for_walk(View::Callers(&flags), &graph, walk, &check, context(paths));
        let (_, notices) = collect(&report, |_| unreachable!());
        assert_eq!(notices, [format!("no call of \"target\" in {note}")]);
    }
}

#[test]
fn a_macro_miss_reports_the_count_even_when_coverage_is_incomplete() {
    let paths = [Path::new("a.rs")];
    let files = ["bad! { target => target }\n"];
    let graph = build_fixture(
        &paths,
        &files,
        build::Limits {
            calls_per_file: 0,
            ..build::Limits::default()
        },
    );
    let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
    let read = |i: usize| Read::Text(files[i].to_owned());
    let check = complete::check(&graph, &walk, complete::Limits::default(), None, read);
    let flags = flags(true);
    let report = Report::for_walk(View::Callers(&flags), &graph, walk, &check, context(&paths));

    let (page, notices) = json_view(&report, read);
    let miss =
        "no call of \"target\" in 0 parsed files (0 definitions); 1 macro block in 1 file not read";
    assert_eq!(page["complete"], false);
    assert_eq!(page["query"]["macro_blocks_not_read"], 1);
    assert_eq!(notices.last().map(String::as_str), Some(miss));
    assert_eq!(page["notices"], json!(notices));
}

#[test]
fn a_parse_count_mismatch_keeps_edges_in_an_incomplete_report() {
    assert_accounting_mismatch(
        2,
        3,
        "coverage: file counts do not balance; parsed: 1; unparsed: 0; admitted: 2; not code: 1; code left out: 0; candidates: 3",
    );
}

#[test]
fn a_candidate_count_mismatch_keeps_edges_in_an_incomplete_report() {
    assert_accounting_mismatch(
        1,
        3,
        "coverage: file counts do not balance; parsed: 1; unparsed: 0; admitted: 1; not code: 1; code left out: 0; candidates: 3",
    );
}

fn assert_accounting_mismatch(admitted: usize, candidates: usize, expected: &str) {
    let paths = [Path::new("a.rs")];
    let files = ["fn caller() { target(); }\n"];
    let mut graph = build_fixture(&paths, &files, build::Limits::default());
    graph.admitted = admitted;
    let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
    let context = context(&paths);
    let check = complete::check(
        &graph,
        &walk,
        complete::Limits::default(),
        None,
        |_| unreachable!(),
    )
    .with_accounting(&graph, context.not_code, 0, candidates);
    let flags = flags(true);
    let report = Report::for_walk(View::Callers(&flags), &graph, walk, &check, context);
    let (page, notices) = json_view(&report, |i| Read::Text(files[i].to_owned()));
    assert!(report.found());
    assert_eq!(page["edges"][0]["callee"], "target");
    assert_eq!(page["complete"], false);
    assert_eq!(page["notices"], json!([expected]));
    assert_eq!(notices, [expected]);
}

#[test]
fn compact_json_has_the_exact_scan_counters() {
    let files = ["fn target() {}\nfn caller() { target(); target(); }\n"];
    let paths = [Path::new("a.rs")];
    let graph = build_fixture(&paths, &files, build::Limits::default());
    let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
    let check = complete::check(
        &graph,
        &walk,
        complete::Limits::default(),
        None,
        |_| unreachable!(),
    );
    let flags = flags(true);
    let report = Report::for_walk(View::Callers(&flags), &graph, walk, &check, context(&paths));
    let (page, _) = json_view(&report, |i| Read::Text(files[i].to_owned()));
    assert_eq!(page["version"], 1);
    assert_eq!(page["op"], "callers");
    assert_eq!(page["complete"], true);
    assert_eq!(
        page["query"],
        json!({"name":"target", "limit":flags.limit, "offset":0, "depth":1, "definitions":1})
    );
    assert_eq!(
        page["parse"],
        json!({"files":1, "bytes":files[0].len(), "admitted":1, "not_code":1, "syntax_error":0, "unparsed":{}})
    );
    assert_eq!(
        page["cost"],
        json!({"edge_count":2, "max_call_sites_in_file":2, "max_call_sites_path":"a.rs", "nodes_visited":1, "edges_walked":2, "names_expanded_per_hop":[1], "bytes_read_1":files[0].len(), "bytes_read_2":files[0].len(), "pattern_bytes":0, "reread_bytes":0})
    );
    assert_eq!(page["duration_ms"], 12);
    assert_eq!(page["notices"], json!([]));
    assert_eq!(
        page.as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "edges",
            "nodes",
            "version",
            "op",
            "complete",
            "query",
            "hops",
            "bounds",
            "left_out",
            "parse",
            "cost",
            "notices",
            "duration_ms"
        ]
    );
    assert_eq!(
        page["bounds"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "class_a",
            "class_a_stop",
            "read_failed",
            "now_left_out",
            "names_not_expanded",
            "hidden_names",
            "hidden_nodes",
            "hidden_edges",
            "hidden_long_holders",
            "long_names",
            "long_import_names",
            "offset_hidden",
            "limit_hidden",
            "text_hidden"
        ]
    );
    assert_eq!(page["left_out"]["unreadable"], 0);
    assert_eq!(page["hops"][0]["nodes"], 1);
    assert_eq!(page["nodes"][0]["name"], "caller");
    assert_eq!(page["edges"][1]["def_line"], 1);
    assert_eq!(page["edges"][1]["kind"], "assigned");
    assert_eq!(page["bounds"]["text_hidden"], 0);
}

#[test]
fn impact_path_json_keeps_long_and_cut_seed_counts_distinct() {
    let graph = Graph::default();
    let path = Path::new("a.rs");
    let flags = ImpactFlags {
        target: args::Target::Path("a.rs"),
        depth: 1,
        limit: 100,
        offset: 0,
        root: None,
        json: true,
    };
    let seed_set = seeds::SeedSet::from_query("target").unwrap();
    let walk = walk::impact(&graph, seed_set, flags.depth, walk::Limits::default());
    let loss = seeds::SeedLoss {
        demand: 3,
        kept: 1,
        cut: 2,
        long: 3,
        ..seeds::SeedLoss::default()
    };
    let check = complete::check(
        &graph,
        &walk,
        complete::Limits::default(),
        Some(loss),
        |_| unreachable!(),
    );
    let report = Report::for_walk(
        View::Impact(
            &flags,
            ImpactTarget::Path {
                path,
                seed_bytes: 0,
                unread_macros: 0,
            },
        ),
        &graph,
        walk,
        &check,
        context(&[]),
    );

    let (page, _) = json_view(&report, |_| unreachable!());
    assert_eq!(page["query"]["seed_long"], 3);
    assert_eq!(page["query"]["seed_cut"], 2);
}

#[test]
fn a_page_orders_by_hop_assignment_path_and_line_and_reads_only_its_files() {
    let files = [
        "fn z() { target(); }\nfn earlier_path() { target(); }\n",
        "fn target() {}\nfn middle() { target(); }\nfn first() { middle(); target(); }\n",
    ];
    let paths = [Path::new("a.rs"), Path::new("z.rs")];
    let graph = build_fixture(&paths, &files, build::Limits::default());
    let query = |limit, offset| {
        let walk = walk::callers(&graph, "target", 2, walk::Limits::default()).unwrap();
        let check = complete::check(
            &graph,
            &walk,
            complete::Limits::default(),
            None,
            |_| unreachable!(),
        );
        let flags = CallerFlags {
            depth: 2,
            limit,
            offset,
            ..flags(true)
        };
        let report = Report::for_walk(View::Callers(&flags), &graph, walk, &check, context(&paths));
        let mut reads = Vec::new();
        let (page, _) = json_view(&report, |i| {
            reads.push(i);
            Read::Text(files[i].to_owned())
        });
        (page, reads)
    };
    let (full, _) = query(usize::MAX, 0);
    let order: Vec<_> = full["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["hop"].as_u64().unwrap(),
                e["kind"].as_str().unwrap(),
                e["path"].as_str().unwrap(),
                e["line"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        order,
        [
            (1, "assigned", "z.rs", 2),
            (1, "assigned", "z.rs", 3),
            (1, "name_only", "a.rs", 1),
            (1, "name_only", "a.rs", 2),
            (2, "assigned", "z.rs", 3)
        ]
    );
    let (page, reads) = query(1, 2);
    assert_eq!(reads, [0]);
    assert_eq!(page["edges"], json!([full["edges"][2]]));
    assert_eq!(page["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(page["nodes"][0]["name"], "z");
    assert_eq!(page["hops"][0]["nodes"], 4);
    assert_eq!(page["hops"][0]["listed"], 1);
    assert_eq!(page["hops"][0]["hidden"], 3);
    assert_eq!(page["hops"][1]["hidden"], 1);
    assert_eq!(page["bounds"]["offset_hidden"], 2);
    assert_eq!(page["bounds"]["limit_hidden"], 2);
    assert!(
        page["notices"][0]
            .as_str()
            .unwrap()
            .contains("--offset hides 2 edges; --limit hides 2 edges")
    );
    let (saturated, _) = query(usize::MAX, 1);
    assert_eq!(saturated["edges"].as_array().unwrap().len(), 4);
    assert_eq!(
        saturated["notices"],
        json!([
            "page: --offset hides 1 edge; --limit hides 0 edges — use --limit and --offset to page the edges"
        ])
    );
    let (empty, reads) = query(usize::MAX, u32::MAX);
    assert!(reads.is_empty());
    assert_eq!(empty["edges"], json!([]));
    assert_eq!(empty["bounds"]["offset_hidden"], 5);
}

#[test]
fn coverage_marker_reports_unmatched_class_a_and_disjoint_class_b_counts() {
    let files = ["fn f() { target(); target(); }", "fn unrelated() {}"];
    let paths = [Path::new("a.rs"), Path::new("b.rs")];
    let graph = build_fixture(
        &paths,
        &files,
        build::Limits {
            parse_files: 1,
            ..build::Limits::default()
        },
    );
    let flags = flags(true);
    for (edge_cap, complete) in [(2, true), (1, false)] {
        let walk = walk::callers(
            &graph,
            "target",
            1,
            walk::Limits {
                edges: edge_cap,
                ..walk::Limits::default()
            },
        )
        .unwrap();
        let check = complete::check(&graph, &walk, complete::Limits::default(), None, |i| {
            Read::Text(files[i].to_owned())
        });
        let mut context = context(&paths);
        context.listing_left_out.add(LeftOut::TooLarge);
        let report = Report::for_walk(View::Callers(&flags), &graph, walk, &check, context);
        let (page, notices) = json_view(&report, |i| Read::Text(files[i].to_owned()));
        assert_eq!(page["complete"], complete);
        assert_eq!(
            page["bounds"]["class_a"]["budget"],
            json!({"files":1,"matched":0})
        );
        assert_eq!(page["left_out"]["too_large"], 1);
        assert_eq!(notices, [page["notices"][0].as_str().unwrap()]);
        let cut = if complete {
            ""
        } else {
            "; hop 1: 0 names not expanded; 1 edge hidden (names 0, nodes 0, edges 1, long holders 0)"
        };
        assert_eq!(page["bounds"]["hidden_edges"], 2 - edge_cap);
        assert_eq!(
            notices,
            [format!(
                "coverage: complete {complete}; too_large: 1 file left out; budget: 1 file, 0 matched{cut} — use --root to narrow the graph"
            )]
        );
    }
}

#[test]
fn changed_usage_text_does_not_remove_an_edge_or_change_complete() {
    let original = "fn f() { target(); target(); }";
    let changed = "fn f() { target(); victim(); }";
    assert_eq!(original.len(), changed.len());
    let paths = [Path::new("x.rs")];
    let graph = build_fixture(&paths, &[original], build::Limits::default());
    let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
    let check = complete::check(
        &graph,
        &walk,
        complete::Limits::default(),
        None,
        |_| unreachable!(),
    );
    let flags = flags(true);
    let report = Report::for_walk(View::Callers(&flags), &graph, walk, &check, context(&paths));
    let (old, _) = json_view(&report, |_| Read::Text(original.to_owned()));
    assert_eq!(old["edges"][0]["text"], original);
    for read in [
        Read::Text(changed.to_owned()),
        Read::LeftOut(LeftOut::Vanished),
    ] {
        let (new, notices) = json_view(&report, |_| match &read {
            Read::Text(text) => Read::Text(text.clone()),
            Read::LeftOut(reason) => Read::LeftOut(*reason),
        });
        for (before, after) in old["edges"]
            .as_array()
            .unwrap()
            .iter()
            .zip(new["edges"].as_array().unwrap())
        {
            let mut expected = before.clone();
            expected["text"] = Value::Null;
            expected["text_reason"] = json!("changed");
            assert_eq!(*after, expected);
        }
        assert_eq!(new["hops"], old["hops"]);
        assert_eq!(new["cost"], old["cost"]);
        assert_eq!(new["complete"], true);
        assert_eq!(new["edges"].as_array().unwrap().len(), 2);
        assert_eq!(
            notices,
            ["2 edges have no text (changed); run the query again"]
        );
    }
}

fn single_line_views(line: &str) -> (String, Value) {
    let paths = [Path::new("a.rs")];
    let graph = build_fixture(&paths, &[line], build::Limits::default());
    let render = |json| {
        let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
        let check = complete::check(
            &graph,
            &walk,
            complete::Limits::default(),
            None,
            |_| unreachable!(),
        );
        let flags = flags(json);
        let report = Report::for_walk(View::Callers(&flags), &graph, walk, &check, context(&paths));
        collect(&report, |_| Read::Text(line.to_owned())).0
    };
    (render(false), serde_json::from_str(&render(true)).unwrap())
}

#[test]
fn usage_text_escapes_controls_but_json_retains_the_clipped_bytes() {
    let raw = "fn f() { target(); } // \u{1b}[2J\r\u{85}\u{202e}\u{7f}end";
    let (text, json) = single_line_views(raw);
    assert_eq!(
        text,
        "hop 1: rust fn target\na.rs:1: [f] (name_only) fn f() { target(); } // \\x1B[2J\\x0D\\u{85}\\u{202e}\\x7Fend\ncomplete: true\n"
    );
    assert_eq!(json["edges"][0]["text"], raw);
    assert_eq!(json["edges"][0]["truncated_bytes"], 0);
}

#[test]
fn usage_text_clips_before_a_multibyte_character_at_the_byte_cap() {
    let start = "fn f() { target(); } // ";
    let prefix = format!("{start}{}", "a".repeat(LINE_WIDTH_CAP - 1 - start.len()));
    let raw = format!("{prefix}🌿tail");
    let (text, json) = single_line_views(&raw);
    assert!(text.contains(&format!("{prefix}…[+8 bytes]\n")));
    assert_eq!(json["edges"][0]["text"], prefix);
    assert_eq!(json["edges"][0]["truncated_bytes"], 8);
}

#[test]
fn usage_text_names_one_clipped_byte() {
    let start = "fn f() { target(); } // ";
    let prefix = format!("{start}{}", "a".repeat(LINE_WIDTH_CAP - start.len()));
    let (text, json) = single_line_views(&format!("{prefix}b"));
    assert!(text.contains(&format!("{prefix}…[+1 byte]\n")));
    assert_eq!(json["edges"][0]["truncated_bytes"], 1);
}

#[test]
fn text_cut_keeps_whole_rows_and_does_not_read_an_unprinted_file() {
    let primary = format!(
        "fn f() {{\n{}}}",
        "target(); // filler filler filler filler\n".repeat(2_000)
    );
    let primary_path = "a".repeat(240) + ".rs";
    let paths = [Path::new(&primary_path), Path::new("z.rs")];
    let files = [primary.as_str(), "fn z() { target(); }"];
    let graph = build_fixture(&paths, &files, build::Limits::default());
    let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
    let check = complete::check(
        &graph,
        &walk,
        complete::Limits::default(),
        None,
        |_| unreachable!(),
    );
    let flags = CallerFlags {
        offset: (2_000 - flags(false).limit + 1) as u32,
        ..flags(false)
    };
    let report = Report::for_walk(View::Callers(&flags), &graph, walk, &check, context(&paths));
    let mut reads = Vec::new();
    let (text, _) = collect(&report, |i| {
        reads.push(i);
        Read::Text(files[i].to_owned())
    });
    let shown = text
        .lines()
        .filter(|line| line.starts_with(&primary_path))
        .count();
    assert_eq!(reads, [0]);
    assert!(shown > 0 && shown < flags.limit);
    assert!(text.chars().count() < MAX_STDOUT_CHARS);
    assert!(text.contains(&report.walk_render().text_cut(shown, flags.limit).unwrap()));
    assert!(text.ends_with("complete: true\n"));
}

#[test]
fn default_json_page_bounds_edge_and_node_payloads() {
    let flags = flags(true);
    let paths = [Path::new("fixture.rs")];
    let name_base = "a".repeat(MAX_NAME_BYTES - flags.limit.to_string().len());
    let line = format!(
        "target(); // {}",
        "\u{1b}".repeat(LINE_WIDTH_CAP - "target(); // ".len())
    );
    let source: String = (0..=flags.limit)
        .map(|n| {
            format!(
                "fn {name_base}{n:0width$}() {{\n{line}\n}}\n",
                width = flags.limit.to_string().len()
            )
        })
        .collect();
    let graph = build_fixture(&paths, &[&source], build::Limits::default());
    let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
    let check = complete::check(
        &graph,
        &walk,
        complete::Limits::default(),
        None,
        |_| unreachable!(),
    );
    let report = Report::for_walk(View::Callers(&flags), &graph, walk, &check, context(&paths));
    let (out, _) = collect(&report, |_| Read::Text(source.clone()));
    let page: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(page["edges"].as_array().unwrap().len(), flags.limit);
    assert_eq!(page["nodes"].as_array().unwrap().len(), flags.limit);
    assert_eq!(page["hops"][0]["nodes"], flags.limit + 1);
    // Each source byte costs at most six JSON bytes. Two holders per edge
    // (once on the edge, once in nodes) and envelope fields take fixed space.
    let payload_bound = flags.limit * (6 * LINE_WIDTH_CAP + 2 * MAX_NAME_BYTES + 512) + 4096;
    assert!(
        out.len() < payload_bound,
        "{} bytes exceeds {payload_bound}",
        out.len()
    );
    assert!(out.len() > flags.limit * (5 * LINE_WIDTH_CAP + 2 * MAX_NAME_BYTES));
}

#[cfg(unix)]
#[test]
fn edge_paths_are_quoted_in_both_views_and_json_marks_non_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let path = Path::new(OsStr::from_bytes(b"file\n\x1b\xFF.rs"));
    let paths = [path];
    let files = ["fn caller() { target(); }"];
    let graph = build_fixture(&paths, &files, build::Limits::default());
    let render = |json| {
        let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
        let check = complete::check(
            &graph,
            &walk,
            complete::Limits::default(),
            None,
            |_| unreachable!(),
        );
        let flags = flags(json);
        let report = Report::for_walk(View::Callers(&flags), &graph, walk, &check, context(&paths));
        collect(&report, |i| Read::Text(files[i].to_owned())).0
    };
    let text = render(false);
    let quote = r#""file\n\033\377.rs""#;
    assert_eq!(text.lines().count(), 3);
    assert!(text.lines().nth(1).unwrap().starts_with(quote));
    let page: Value = serde_json::from_str(&render(true)).unwrap();
    assert_eq!(page["edges"][0]["path"], quote);
    assert_eq!(page["edges"][0]["path_lossy"], true);
    assert_eq!(page["nodes"][0]["path"], quote);
}

impl<'a> Report<'a> {
    fn walk_render(&self) -> WalkRender<'_, 'a> {
        let Payload::Walk { view, walk, page } = &self.payload else {
            panic!("expected a walk report");
        };
        WalkRender {
            report: self,
            view,
            walk,
            page,
        }
    }
}

#[test]
fn the_text_character_bound_is_strict_and_does_not_change_complete() {
    let line = format!(
        "target(); // {}",
        "\u{1b}".repeat(LINE_WIDTH_CAP - "target(); // ".len())
    );
    let source = format!("fn holder() {{\n{line}\n{line}\n}}\n");
    let paths = [Path::new("a.rs")];
    let graph = build_fixture(&paths, &[&source], build::Limits::default());
    let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
    let check = complete::check(
        &graph,
        &walk,
        complete::Limits::default(),
        None,
        |_| unreachable!(),
    );
    let flags = flags(false);
    let report = Report::for_walk(View::Callers(&flags), &graph, walk, &check, context(&paths));
    let full = collect(&report, |_| Read::Text(source.clone())).0;
    let render = |max| {
        let mut reader = UsageRead::new(|_| Read::Text(source.clone()));
        let mut served = Served {
            by_hop: vec![0],
            ..Served::default()
        };
        let output = report.walk_render().text(&mut reader, &mut served, max);
        (output, served.text_hidden)
    };
    let count = full.chars().count();
    assert_eq!(render(count + 1), (full, 0));
    let (cut, hidden) = render(count);
    assert_eq!(hidden, 1);
    assert!(cut.chars().count() < count);
    assert!(cut.contains(&report.walk_render().text_cut(1, 2).unwrap()));
    assert!(cut.ends_with("complete: true\n"));
}

fn with_path_report<T>(
    graph: &Graph,
    context: Context<'_>,
    from: &str,
    json: bool,
    test: impl FnOnce(&Report<'_>) -> T,
) -> T {
    let flags = PathFlags {
        from,
        to: "target",
        root: None,
        json,
    };
    let result = walk::path(
        graph,
        context.paths,
        from,
        flags.to,
        walk::Limits::default(),
    )
    .unwrap();
    let check = complete::check(
        graph,
        &result.walk,
        complete::Limits::default(),
        None,
        |_| unreachable!("these fixtures have no skipped files"),
    );
    test(&Report::for_walk(
        View::Path(&flags, result.chain),
        graph,
        result.walk,
        &check,
        context,
    ))
}

#[test]
fn path_does_not_print_changed_usage_text_or_drop_hops() {
    let files = [
        "fn start() { bridge(); bridge(); }",
        "fn bridge() { target(); }",
    ];
    let changed = "fn start() { victim(); bridge(); }";
    assert_eq!(files[0].len(), changed.len());
    let paths = [Path::new("a.rs"), Path::new("b.rs")];
    let graph = build_fixture(&paths, &files, build::Limits::default());
    with_path_report(&graph, context(&paths), "start", true, |report| {
        let (before, _) = json_view(report, |i| Read::Text(files[i].to_owned()));
        assert_eq!(before["chain"][0]["text"], files[0]);
        assert_eq!(before["chain"][1]["text"], files[1]);
        assert_eq!(before["other_chains"], 1);
        let (mut after, notices) = json_view(report, |i| {
            Read::Text(if i == 0 { changed } else { files[i] }.into())
        });
        assert_eq!(after["chain"][0]["text"], Value::Null);
        assert_eq!(after["chain"][0]["text_reason"], "changed");
        assert_eq!(
            notices,
            ["1 chain hop has no text (changed); run the query again"]
        );
        after["chain"][0]["text"] = before["chain"][0]["text"].clone();
        after["chain"][0]["text_reason"] = Value::Null;
        after["notices"] = json!([]);
        assert_eq!(after, before);
    });
}

#[test]
fn path_escapes_names_paths_and_usage_and_clips_without_splitting_characters() {
    let controls = "\u{1b}\r\u{202e}\u{7f}";
    let path_buf = format!("a{controls}.rs");
    let paths = [Path::new(&path_buf)];
    let start = format!("fn start() {{ target(); }} // {controls}");
    let prefix = format!("{start}{}", "x".repeat(LINE_WIDTH_CAP - 1 - start.len()));
    let raw = format!("{prefix}🌿tail");
    let mut graph = build_fixture(&paths, &[&raw], build::Limits::default());
    // Supply a hostile holder directly to exercise display independent of the grammar.
    let from = format!("start{controls}");
    let edge = &mut graph.edges.values_mut().next().unwrap()[0];
    edge.holder.as_mut().unwrap().name = build::Name::new(&from, MAX_NAME_BYTES).unwrap();
    let quoted = r#""a\033\r\342\200\256\177.rs""#;
    let escaped = r"\x1B\x0D\u{202e}\x7F";
    with_path_report(&graph, context(&paths), &from, false, |report| {
        let (text, _) = collect(report, |_| Read::Text(raw.clone()));
        assert_eq!(text.lines().count(), 4);
        assert!(text.starts_with(&format!(
            "path: rust fn start{escaped} -> target (1 hop, name_only)\n"
        )));
        assert!(text.contains(&format!("{quoted}:1: [start{escaped}] (name_only)")));
        assert!(text.contains(&format!("// {escaped}")));
        assert!(text.contains("…[+8 bytes]\n"));
        assert!(!text.contains(controls));
    });
    with_path_report(&graph, context(&paths), &from, true, |report| {
        let (json, _) = json_view(report, |_| Read::Text(raw.clone()));
        let hop = &json["chain"][0];
        assert_eq!(hop["holder"]["name"], from);
        assert_eq!(hop["path"], quoted);
        assert_eq!(hop["text"], prefix);
        assert_eq!(hop["truncated_bytes"], 8);
        assert_eq!(json["chain_name_only"], true);
    });
}

#[test]
fn path_escapes_controls_in_the_local_function_notice() {
    // CLI name validation rejects DEL. Exercise the renderer below that guard.
    let from = "hel\x7Fper";
    let source = format!(
        "function outer() {{ const {from} = () => target(); }}\n\
         function other() {{ const {from} = () => target(); }}\n"
    );
    let paths = [Path::new("a.js")];
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let graph = build::build(
        &paths,
        &|_| Read::Text(source.clone()),
        build::Extract::Calls(build::QueryNames::path(from, "target")),
        build::Limits::default(),
        &pool,
    );
    let miss = r#"no chain from "hel\x7Fper" to "target" within 3 hops in 1 parsed file (2 definitions and 0 definitions)"#;
    let local = r#"2 of 2 definitions of "hel\x7Fper" are function variables inside blocks; their calls show under the function or class around them, or at file scope"#;
    with_path_report(&graph, context(&paths), from, false, |report| {
        let (text, notices) = collect(report, |_| unreachable!("no chain"));
        assert_eq!(text, "complete: true\n");
        assert_eq!(notices, [miss, local]);
    });
    with_path_report(&graph, context(&paths), from, true, |report| {
        let (json, notices) = json_view(report, |_| unreachable!("no chain"));
        assert_eq!(json["notices"], json!([miss, local]));
        assert_eq!(notices, [miss, local]);
    });
}

#[test]
fn path_discloses_a_capped_count_with_the_exact_lower_bound() {
    let cap = walk::MAX_CHAINS_COUNTED;
    let source = format!("fn start() {{\n{}}}", "    target();\n".repeat(cap + 1));
    let paths = [Path::new("a.rs")];
    let graph = build_fixture(&paths, &[&source], build::Limits::default());
    let others = cap - 1;
    let notice = format!(
        "chain count capped: at least {others} other shortest chains — run callers on each hop"
    );
    let read = |_| Read::Text(source.clone());
    with_path_report(&graph, context(&paths), "start", false, |report| {
        let (text, notices) = collect(report, read);
        assert!(text.ends_with(&format!(
            "other shortest chains: at least {others}\ncomplete: true\n"
        )));
        assert_eq!(notices, [notice.as_str()]);
    });
    with_path_report(&graph, context(&paths), "start", true, |report| {
        let (json, notices) = json_view(report, read);
        assert_eq!(json["cost"]["chains_counted"], cap);
        assert_eq!(json["other_chains"], others);
        assert_eq!(json["other_chains_capped"], true);
        assert_eq!(json["complete"], true);
        assert_eq!(json["notices"], json!([notice]));
        assert_eq!(notices, [notice]);
    });
}

fn with_impact_text(paths: &[&Path], sources: &[&str], limit: usize) -> String {
    let graph = build_fixture(paths, sources, build::Limits::default());
    let walk = walk::impact(
        &graph,
        crate::cmd::graph::seeds::SeedSet::from_query("target").unwrap(),
        1,
        walk::Limits::default(),
    );
    let check = complete::check(
        &graph,
        &walk,
        complete::Limits::default(),
        None,
        |_| unreachable!(),
    );
    let flags = ImpactFlags {
        target: super::super::args::Target::Name("target"),
        depth: 1,
        limit,
        offset: 0,
        root: None,
        json: false,
    };
    let report = Report::for_walk(
        View::Impact(&flags, ImpactTarget::Name("target")),
        &graph,
        walk,
        &check,
        context(paths),
    );
    collect(&report, |i| Read::Text(sources[i].into())).0
}

#[test]
fn impact_text_cuts_whole_rows_and_keeps_the_summary_and_footer() {
    let row = format!("    target(); // {}\n", "😀".repeat(68));
    let source = format!("fn caller() {{\n{}}}\n", row.repeat(500));
    let text = with_impact_text(&[Path::new("a.rs")], &[&source], 500);
    let kept = text
        .lines()
        .filter(|line| line.contains("[caller] (call)"))
        .count();
    assert!((1..500).contains(&kept));
    assert!(text.chars().count() < MAX_STDOUT_CHARS);
    assert!(text.contains(&format!("({} hidden by the text limit)\n", 500 - kept)));
    assert!(text.ends_with("files:\na.rs: call 500, ref 0, import 0; holders 1\ncomplete: true\n"));
}

#[test]
fn impact_text_counts_omitted_file_summaries_with_a_short_page() {
    let names: Vec<_> = (0..150)
        .map(|i| format!("{i:03}-{}.rs", "x".repeat(235)))
        .collect();
    let paths: Vec<_> = names.iter().map(Path::new).collect();
    let text = with_impact_text(&paths, &["fn caller() { target(); }"; 150], 1);
    let kept = text
        .lines()
        .filter(|line| line.ends_with("; holders 1"))
        .count();
    assert!((1..150).contains(&kept));
    assert!(text.chars().count() < MAX_STDOUT_CHARS);
    assert!(text.contains(&format!("({} hidden by the text limit)\n", 150 - kept)));
    assert!(text.ends_with("complete: true\n"));
}

#[cfg(unix)]
#[test]
fn impact_quotes_file_summary_paths_and_uses_only_the_path_for_file_kind() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let paths = [Path::new(OsStr::from_bytes(b"src/a\x1b\xff.rs"))];
    let source = "// @generated\n#[cfg(test)] mod tests { fn caller() { target(); } }";
    let graph = build_fixture(&paths, &[source], build::Limits::default());
    let render = |json| {
        let walk = walk::impact(
            &graph,
            crate::cmd::graph::seeds::SeedSet::from_query("target").unwrap(),
            1,
            walk::Limits::default(),
        );
        let check = complete::check(
            &graph,
            &walk,
            complete::Limits::default(),
            None,
            |_| unreachable!(),
        );
        let flags = ImpactFlags {
            target: super::super::args::Target::Name("target"),
            depth: 1,
            limit: 1,
            offset: 0,
            root: None,
            json,
        };
        let report = Report::for_walk(
            View::Impact(&flags, ImpactTarget::Name("target")),
            &graph,
            walk,
            &check,
            context(&paths),
        );
        collect(&report, |_| Read::Text(source.into())).0
    };
    let quoted = r#""src/a\033\377.rs""#;
    assert!(render(false).contains(&format!("\n{quoted}: call 1, ref 0, import 0; holders 1\n")));
    let text = render(true);
    assert_eq!(text.lines().count(), 1);
    let value: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        value["files"],
        json!([{"path":quoted,"path_lossy":true,"file_kind":"source","call":1,"ref":0,"import":0,"holders":1}])
    );
}
