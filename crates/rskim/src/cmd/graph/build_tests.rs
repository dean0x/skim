use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use super::*;
use crate::cmd::search::universe::LeftOut;

fn limits() -> Limits {
    Limits {
        parse_files: 32,
        parse_bytes: 4096,
        per_file_parse_cap: 1024,
        calls_per_file: 8,
        edges_total: 32,
        name_bytes: 256,
    }
}

fn pool(threads: usize) -> rayon::ThreadPool {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap()
}

fn fixture(files: &[(&str, &str)], limits: Limits) -> Graph {
    let paths: Vec<_> = files.iter().map(|(path, _)| PathBuf::from(path)).collect();
    build(
        &paths.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
        &|index| Read::Text(files[index].1.to_owned()),
        QueryNames::callers("target"),
        limits,
        &pool(2),
    )
}

fn reasons(graph: &Graph) -> Vec<(usize, &'static str)> {
    graph
        .unparsed
        .iter()
        .map(|(file, reason)| (file.index, reason.key()))
        .collect()
}

fn edges(graph: &Graph) -> Vec<&Edge> {
    graph.edges.values().flatten().collect()
}

#[test]
fn a_call_site_uses_only_a_unique_same_file_definition_that_fits() {
    let graph = fixture(
        &[
            (
                "a.rs",
                "fn target() {}\nfn caller() { target(); other.target(); }",
            ),
            ("b.rs", "fn second() { target(); }"),
            (
                "c.rs",
                "use other::target;\nfn target() {}\nfn caller() { target(); }",
            ),
            ("d.rs", "struct target;\nfn caller() { target(); }"),
            (
                "e.rs",
                "fn target() {}\nfn target() {}\nfn caller() { target(); }",
            ),
        ],
        limits(),
    );
    let verdicts: Vec<_> = edges(&graph)
        .into_iter()
        .map(|e| (e.file, e.line, e.definition))
        .collect();
    assert_eq!(
        verdicts,
        [
            (0, 2, Some(1)),
            (0, 2, None),
            (1, 1, None),
            (2, 3, None),
            (3, 2, None),
            (4, 3, None)
        ]
    );
    assert_eq!(graph.definitions, 4);
}

#[test]
fn language_families_and_call_namespaces_keep_separate_keys() {
    let graph = fixture(
        &[
            ("a.rs", "fn caller() { target(); target!(); }"),
            ("b.ts", "function caller() { target(); }"),
            ("c.tsx", "function caller() { target(); }"),
            ("d.js", "function caller() { target(); }"),
        ],
        limits(),
    );
    let groups: Vec<_> = graph
        .edges
        .iter()
        .map(|(key, edges)| ((key.family, key.namespace, key.name.as_str()), edges.len()))
        .collect();
    assert_eq!(
        groups,
        [
            ((Family::Rust, Namespace::Function, "target"), 1),
            ((Family::Rust, Namespace::Macro, "target"), 1),
            ((Family::JavaScript, Namespace::Function, "target"), 3)
        ]
    );
}

#[test]
fn names_respect_the_byte_cap_and_long_holders_count_under_the_callee() {
    let source = "fn callerx() { target(); longcall(); }\nfn inside() { target(); }";
    let graph = fixture(
        &[("a.rs", source)],
        Limits {
            name_bytes: 6,
            ..limits()
        },
    );
    assert!(Name::new("ééé", 6).is_some());
    assert!(Name::new("éééa", 6).is_none());
    assert_eq!(graph.long_names, 1);
    assert_eq!(
        graph.long_holders.values().copied().collect::<Vec<_>>(),
        [1]
    );
    assert_eq!(graph.long_holders.keys().next(), graph.edges.keys().next());
    assert_eq!(
        edges(&graph)[0].holder.as_ref().unwrap().name.as_str(),
        "inside"
    );
}

#[test]
fn file_and_byte_budgets_charge_path_order_after_the_per_file_cap() {
    let text = "fn f() { target(); }";
    let files = [
        ("d.rs", text),
        ("a.rs", "fn a() { target(); target(); }"),
        ("c.rs", text),
        ("b.rs", text),
    ];
    let at = Limits {
        parse_files: 3,
        parse_bytes: text.len() * 3,
        per_file_parse_cap: text.len(),
        ..limits()
    };
    let graph = fixture(&files, at);
    assert_eq!(reasons(&graph), [(1, "parse_cap")]);
    assert_eq!(
        edges(&graph).iter().map(|e| e.file).collect::<Vec<_>>(),
        [3, 2, 0]
    );
    for cut in [
        Limits {
            parse_files: 2,
            ..at
        },
        Limits {
            parse_bytes: at.parse_bytes - 1,
            ..at
        },
    ] {
        assert_eq!(
            reasons(&fixture(&files, cut)),
            [(1, "parse_cap"), (0, "budget")]
        );
    }
    let graph = fixture(
        &[("a.rs", text)],
        Limits {
            per_file_parse_cap: text.len() - 1,
            ..at
        },
    );
    assert_eq!(reasons(&graph), [(0, "parse_cap")]);
    assert!(edges(&graph).is_empty());
}

#[test]
fn edge_and_call_caps_never_keep_part_of_a_file() {
    let two = "fn f() { target(); target(); }";
    let inputs = [
        ("a.rs", two),
        ("b.rs", two),
        ("c.rs", "fn f() { target(); }"),
        ("d.rs", "fn f() {}"),
    ];
    let at = Limits {
        calls_per_file: 2,
        edges_total: 5,
        ..limits()
    };
    assert_eq!(edges(&fixture(&inputs, at)).len(), 5);
    assert!(reasons(&fixture(&inputs, at)).is_empty());
    let calls = fixture(
        &inputs,
        Limits {
            calls_per_file: 1,
            ..at
        },
    );
    assert_eq!(reasons(&calls), [(0, "call_cap"), (1, "call_cap")]);
    assert_eq!(edges(&calls).len(), 1);
    let total = fixture(
        &inputs,
        Limits {
            edges_total: 3,
            ..at
        },
    );
    assert_eq!(
        reasons(&total),
        [(1, "edge_cap"), (2, "edge_cap"), (3, "edge_cap")]
    );
    assert_eq!(edges(&total).len(), 2);
}

#[test]
fn phase_b_detects_equal_length_changes_by_digest_and_rejects_failed_reads() {
    let paths = [Path::new("a.rs"), Path::new("b.rs"), Path::new("c.rs")];
    let visits = Mutex::new([0; 3]);
    let graph = build(
        &paths,
        &|index| {
            let mut visits = visits.lock().unwrap();
            visits[index] += 1;
            match (visits[index], index) {
                (2, 0) => Read::Text("fn f() { change(); }".to_owned()),
                (2, 1) => Read::Text("fn f() { target(); target(); }".to_owned()),
                (2, 2) => Read::LeftOut(LeftOut::Vanished),
                _ => Read::Text("fn f() { target(); }".to_owned()),
            }
        },
        QueryNames::callers("target"),
        limits(),
        &pool(2),
    );
    assert_eq!(
        reasons(&graph),
        [(0, "changed"), (1, "changed"), (2, "changed")]
    );
    assert!(edges(&graph).is_empty());
    assert_eq!(
        graph.left_out.iter().map(|(_, count)| count).sum::<u64>(),
        0
    );
    assert_eq!(graph.admitted, 3);
}

#[test]
fn syntax_errors_keep_formed_calls_and_join_the_reread_set() {
    let python = "def caller():\n    target()\n    unfinished(\n";
    let rust = "fn caller() { target(); unfinished( }";
    let graph = fixture(
        &[("a.py", python), ("b.rs", rust), ("c.rs", "fn f() {}")],
        limits(),
    );
    assert_eq!(graph.files.len(), 3);
    assert_eq!(
        graph
            .syntax_errors
            .iter()
            .map(|f| (f.index, f.stamp.len))
            .collect::<Vec<_>>(),
        [(0, python.len()), (1, rust.len())]
    );
    assert_eq!(edges(&graph).len(), 2);
    assert!(graph.unparsed.is_empty());
}

#[test]
fn a_walk_cap_does_not_keep_a_partial_file() {
    let deep = format!(
        "fn f() {{ target(); {}0{}; }}",
        "(".repeat(1024),
        ")".repeat(1024)
    );
    let graph = fixture(
        &[("a.rs", &deep)],
        Limits {
            per_file_parse_cap: deep.len(),
            ..limits()
        },
    );
    assert_eq!(reasons(&graph), [(0, "walk_cap")]);
    assert!(edges(&graph).is_empty());
}

const TWO_CALLS: &str = "fn f() { target(); target(); }";

fn numbered_paths(count: usize) -> Vec<PathBuf> {
    (0..count)
        .rev()
        .map(|n| PathBuf::from(format!("{n:03}.rs")))
        .collect()
}

#[test]
fn in_flight_and_buffered_files_share_32_record_slots() {
    let paths = numbered_paths(64);
    let paths: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
    let limit = Limits {
        parse_files: paths.len(),
        edges_total: 2,
        calls_per_file: 2,
        ..limits()
    };
    let graph = build(
        &paths,
        &|_| Read::Text(TWO_CALLS.to_owned()),
        QueryNames::callers("target"),
        limit,
        &pool(2),
    );
    assert_eq!(graph.peak_records, limit.edges_total + 32 * 2);
}

#[test]
fn a_later_file_can_finish_first_but_edges_merge_in_path_order() {
    let paths = numbered_paths(34);
    let paths: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
    let (release, ready) = mpsc::channel();
    let ready = Mutex::new(ready);
    let limit = Limits {
        parse_files: 34,
        edges_total: 68,
        ..limits()
    };
    let mut graph = Graph::default();
    let jobs = plan(stamps(&[TWO_CALLS; 34]), &paths, limit, &mut graph);
    parse_window(
        &jobs,
        limit,
        &pool(2),
        &mut graph,
        &|job| {
            if job.file.index == 32 {
                assert_eq!(
                    ready.lock().unwrap().recv_timeout(Duration::from_secs(2)),
                    Ok(())
                );
            }
            parse_job(
                job,
                paths[job.file.index],
                &|_| Read::Text(TWO_CALLS.to_owned()),
                QueryNames::callers("target"),
                limit,
            )
        },
        &|job| {
            // The second job waits for the first replacement to finish.
            if job.file.index == 1 {
                release.send(()).unwrap();
            }
        },
    );
    assert_eq!(
        edges(&graph)
            .iter()
            .step_by(2)
            .map(|e| e.file)
            .collect::<Vec<_>>(),
        (0..34).rev().collect::<Vec<_>>()
    );
}

fn stamps(files: &[&str]) -> Vec<Result<FileStamp, LeftOut>> {
    files
        .iter()
        .enumerate()
        .map(|(index, text)| {
            Ok(FileStamp {
                index,
                stamp: Stamp::of(text),
            })
        })
        .collect()
}

fn sequential_build(
    paths: &[&Path],
    files: &[&str],
    names: QueryNames<'_>,
    limit: Limits,
) -> Graph {
    let mut graph = Graph::default();
    let mut interned = HashSet::new();
    let mut kept = 0;
    let mut account_until = usize::MAX;
    let mut cut = false;
    for (i, job) in plan(stamps(files), paths, limit, &mut graph)
        .into_iter()
        .enumerate()
    {
        if i >= account_until {
            graph.unparsed.push((job.file, Reason::EdgeCap));
            continue;
        }
        let (parsed, bytes) = parse_job(
            job,
            paths[job.file.index],
            &|n| Read::Text(files[n].to_owned()),
            names,
            limit,
        );
        graph.bytes_read_2 += bytes;
        if let Ok(task) = &parsed
            && task.calls() > graph.max_calls
        {
            graph.max_calls = task.calls();
            graph.max_calls_index = Some(job.file.index);
        }
        match parsed {
            _ if cut => graph.unparsed.push((job.file, Reason::EdgeCap)),
            Ok(task) if kept + task.calls() <= limit.edges_total => {
                kept += task.calls();
                keep(&mut graph, job, task, &mut interned);
            }
            Ok(_) => {
                cut = true;
                account_until = (i / 8 + 1) * 8;
                graph.unparsed.push((job.file, Reason::EdgeCap));
            }
            Err(reason) => graph.unparsed.push((job.file, reason)),
        }
    }
    graph
        .unparsed
        .sort_unstable_by_key(|(file, _)| paths[file.index]);
    graph
}

fn graph_bytes(graph: &Graph) -> Vec<u8> {
    // The debug-only peak estimate measures the scheduler, not the graph.
    format!(
        "{:?}",
        (
            (
                &graph.files,
                &graph.unparsed,
                &graph.syntax_errors,
                &graph.edges,
                &graph.long_holders
            ),
            (
                graph.admitted,
                graph.left_out,
                graph.long_names,
                graph.long_import_names,
                graph.edge_count,
                graph.definitions,
                graph.from_definitions,
                graph.parsed_bytes,
                graph.bytes_read_1,
                graph.bytes_read_2,
                graph.max_calls,
                graph.max_calls_index
            ),
        )
    )
    .into_bytes()
}

#[test]
fn window_graph_bytes_equal_a_sequential_path_order_build_with_and_without_cut() {
    let mut paths = numbered_paths(48);
    paths[46].set_extension("ts");
    paths[45].set_extension("py");
    let paths: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
    let mut files = [TWO_CALLS; 48];
    files[47] = "fn target() {} fn f() { target(); target!(); }";
    files[46] = "function f() { target(); }";
    files[45] = "def f():\n    target()\n    unfinished(\n";
    files[43] = "fn f() { target(); target(); target(); }";
    files[40] = "fn f() { target(); target(); target(); target(); target(); }";
    files[39] = "fn f() { target(); target(); target(); target(); }";
    let names = QueryNames::path("f", "target");
    for edges_total in [5, 128] {
        let limit = Limits {
            edges_total,
            parse_files: paths.len(),
            calls_per_file: 4,
            ..limits()
        };
        let reference = sequential_build(&paths, &files, names, limit);
        assert_eq!(reference.edge_count, if edges_total == 5 { 4 } else { 95 });
        for threads in [1, 8] {
            let graph = build(
                &paths,
                &|i| Read::Text(files[i].to_owned()),
                names,
                limit,
                &pool(threads),
            );
            assert_eq!(graph_bytes(&graph), graph_bytes(&reference));
        }
    }
}

#[test]
fn assignment_reports_the_name_line_and_rejects_a_noncallable_collision() {
    let graph = fixture(
        &[
            ("a.rs", "fn\n target() {}\nfn caller() { target(); }"),
            (
                "b.rs",
                "struct target;\nfn target() {}\nfn caller() { target(); }",
            ),
        ],
        limits(),
    );
    let edges = edges(&graph);
    assert_eq!(edges[0].definition, Some(2));
    assert_eq!(edges[0].column, 14);
    let holder = edges[0].holder.as_ref().unwrap();
    assert_eq!(holder.first_line, 3);
    assert!(holder.callable);
    assert_eq!(edges[1].definition, None);
}

#[test]
fn a_failed_parse_does_not_admit_edges() {
    let graph = fixture(&[("a.json", "fn f() { target(); }")], limits());
    assert!(graph.files.is_empty());
    assert!(edges(&graph).is_empty());
    assert_eq!(reasons(&graph), [(0, "parse_failed")]);
    let error = extract(
        "{}",
        Language::Json,
        "json",
        QueryNames::callers("target"),
        limits(),
    )
    .err();
    assert_eq!(error, Some(Reason::Search(Unlabelled::ParseFailed)));
}
