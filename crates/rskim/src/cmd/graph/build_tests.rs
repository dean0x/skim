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
        uses_per_file: 0,
        uses_total: 0,
        specifiers_per_file: 0,
        import_edges_total: 0,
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
    with_extract(files, Extract::Calls(QueryNames::callers("target")), limits)
}

fn with_extract(files: &[(&str, &str)], extract: Extract<'_>, limits: Limits) -> Graph {
    let paths: Vec<_> = files.iter().map(|(path, _)| PathBuf::from(path)).collect();
    build(
        &paths.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
        &|index| Read::Text(files[index].1.to_owned()),
        extract,
        limits,
        &pool(2),
    )
}

impl Graph {
    pub(in crate::cmd::graph) fn from_raw_js_specifier_for_test(source: &str) -> Self {
        let site = Labels::raw_js_specifier_for_test(source);
        let task = pack_specifiers(source, &[site], false, MAX_NAME_BYTES).unwrap();
        let mut graph = Self::default();
        let job = Job {
            file: FileStamp {
                index: 0,
                stamp: Stamp::of(source),
            },
            lang: Language::JavaScript,
            family: Family::JavaScript,
        };
        keep(&mut graph, job, task, None, &mut HashSet::new()).unwrap();
        graph
    }
}

#[test]
fn cycles_reads_only_scoped_indices_and_keeps_the_original_indices() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut paths = numbered_paths(37);
    paths.extend(["z.tsx", "b.mjs", "a.pyi", "c.js"].map(PathBuf::from));
    let paths: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
    let reads: Vec<_> = (0..paths.len()).map(|_| AtomicUsize::new(0)).collect();
    let graph = build(
        &paths,
        &|i| {
            reads[i].fetch_add(1, Ordering::Relaxed);
            match i {
                37 => Read::Text("import './shared';".into()),
                38 => Read::Text("export * from './shared';".into()),
                39 => Read::Text("from ... import item".into()),
                _ => Read::LeftOut(LeftOut::Vanished),
            }
        },
        Extract::Specifiers,
        Limits::default(),
        &pool(2),
    );
    assert!(reads[..37].iter().all(|n| n.load(Ordering::Relaxed) == 0));
    assert_eq!(
        reads[37..]
            .iter()
            .map(|n| n.load(Ordering::Relaxed))
            .collect::<Vec<_>>(),
        [2, 2, 2, 1]
    );
    assert_eq!(graph.out_of_scope, 37);
    assert_eq!(graph.admitted, 3);
    assert_eq!(
        graph
            .files
            .iter()
            .map(|file| file.index)
            .collect::<Vec<_>>(),
        [39, 38, 37]
    );
    assert_eq!(
        graph
            .imports
            .iter()
            .map(|site| site.file)
            .collect::<Vec<_>>(),
        [39, 38, 37]
    );
    assert!(
        matches!(&graph.imports[0].target, ImportTarget::PythonMember { dots: 3, name } if name.as_str() == "item")
    );
    let shared = |site: &ImportSite| match &site.target {
        ImportTarget::Js(name) => name.0.as_ptr(),
        _ => panic!("expected a JS source"),
    };
    assert_eq!(shared(&graph.imports[1]), shared(&graph.imports[2]));
    let code_left_out: u64 = graph.left_out.iter().map(|(_, count)| count).sum();
    assert_eq!(
        graph.out_of_scope + code_left_out as usize + graph.admitted,
        paths.len()
    );
    assert_eq!(graph.files.len() + graph.unparsed.len(), graph.admitted);
    assert!(graph.edges.is_empty());
    assert!(graph.uses.is_empty());
}

#[test]
fn cycles_candidate_counts_include_non_code_and_admitted_cuts() {
    use super::super::read::GraphSource;

    let root = tempfile::tempdir().unwrap();
    for (name, text) in [
        ("a.md", "text"),
        ("b.rs", "fn f() {}"),
        ("c.py", "import d"),
        ("d.py", "import c"),
    ] {
        std::fs::write(root.path().join(name), text).unwrap();
    }
    let pool = pool(2);
    let source = GraphSource::open(Some(root.path()), &pool).unwrap();
    let graph = build(
        &source.paths(),
        &|i| source.read(i),
        Extract::Specifiers,
        Limits {
            parse_files: 1,
            ..Limits::default()
        },
        &pool,
    );
    assert_eq!(
        (source.not_code, graph.out_of_scope, graph.admitted),
        (1, 1, 2)
    );
    let code_left_out: u64 = graph.left_out.iter().map(|(_, count)| count).sum();
    assert_eq!(
        source.not_code + graph.out_of_scope + code_left_out as usize + graph.admitted,
        source.candidates
    );
    assert_eq!(graph.files.len() + graph.unparsed.len(), graph.admitted);
    assert_eq!(reasons(&graph), [(2, "budget")]);
}

#[test]
fn cycles_specifier_cap_marks_only_the_cut_file_as_class_a() {
    let files = [
        ("a.ts", "import './target';"),
        ("b.ts", "import './target'; import './a';"),
        ("c.ts", "import './target';"),
    ];
    let graph = with_extract(
        &files,
        Extract::Specifiers,
        Limits {
            specifiers_per_file: 1,
            ..Limits::default()
        },
    );
    assert_eq!(reasons(&graph), [(1, "specifier_cap")]);
    assert_eq!(
        graph
            .imports
            .iter()
            .map(|site| site.file)
            .collect::<Vec<_>>(),
        [0, 2]
    );
    assert_class_a_cut(&graph, &files, "specifier_cap", 1);
}

#[test]
fn cycles_total_cap_charges_raw_rows_and_marks_the_cut_and_tail_as_class_a() {
    let paths: Vec<_> = (0..PARSE_WINDOW + 3)
        .map(|i| format!("{i:03}.ts"))
        .collect();
    let files: Vec<_> = paths
        .iter()
        .enumerate()
        .map(|(i, path)| {
            (
                path.as_str(),
                match i {
                    0 => "import './target'; import './target';",
                    1 => "import './target'; import '';",
                    _ => "import './target';",
                },
            )
        })
        .collect();
    let graph = with_extract(
        &files,
        Extract::Specifiers,
        Limits {
            import_edges_total: 3,
            parse_files: files.len(),
            ..Limits::default()
        },
    );
    assert_eq!(
        reasons(&graph),
        (1..files.len())
            .map(|i| (i, "import_edge_cap"))
            .collect::<Vec<_>>()
    );
    assert!(graph.peak_records <= 3 + PARSE_WINDOW * MAX_SPECIFIERS_PER_FILE);
    assert_eq!(
        graph
            .imports
            .iter()
            .map(|site| site.file)
            .collect::<Vec<_>>(),
        [0, 0]
    );
    assert_eq!(graph.files.len() + graph.unparsed.len(), graph.admitted);
    assert_eq!(
        (
            graph.specifier_rows_extracted_max_file,
            graph.specifier_rows_extracted_max_index,
            graph.specifier_rows_extracted_total
        ),
        (2, Some(0), CUT_ACCOUNTING_GROUP + 2)
    );
    let [first, second] = graph.imports.as_slice() else {
        panic!("expected both raw rows from the kept file");
    };
    assert_eq!(
        (first.kind, first.line, first.statement_byte),
        (SpecifierKind::Value, 1, 0)
    );
    assert_eq!(
        (second.kind, second.line, second.statement_byte),
        (SpecifierKind::Value, 1, 19)
    );
    assert_class_a_cut(&graph, &files, "import_edge_cap", files.len() - 1);
}

#[test]
fn cycles_drops_overlong_specifiers_and_retains_exact_byte_limit() {
    let fit = format!("./{}", "é".repeat(127));
    let js = format!("import '{fit}a'; import '{fit}'; import ''; import '/abs';");
    let python = format!("from {} import x, yy", ".".repeat(255));
    let graph = with_extract(
        &[("a.ts", &js), ("b.py", &python)],
        Extract::Specifiers,
        Limits::default(),
    );
    assert!(graph.unparsed.is_empty());
    assert_eq!(graph.long_specifiers, 2);
    assert_eq!(graph.unresolved_specifier_shapes, 1);
    assert_eq!(graph.refused_specifiers, 1);
    assert_eq!(graph.specifier_rows_extracted_total, 6);
    assert_eq!(graph.imports.len(), 2);
    assert!(matches!(&graph.imports[0].target, ImportTarget::Js(name) if name.as_str() == fit));
    assert!(
        matches!(&graph.imports[1].target, ImportTarget::PythonMember { dots: 255, name } if name.as_str() == "x")
    );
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
fn only_an_impact_seed_gets_use_edges_and_no_use_gets_an_assignment() {
    let files = [
        (
            "a.rs",
            "use pkg::target;\nfn target() {}\nfn run() { target; other; target(); }",
        ),
        ("b.rs", "struct target;\nfn run() { target; }"),
        ("c.rs", "fn target() {}\nfn run() { target; target(); }"),
    ];
    let seeds = SeedSet::name(Name::new("target", MAX_NAME_BYTES).unwrap());
    let graph = with_extract(
        &files,
        Extract::CallsAndUses(UseQuery {
            seeds: &seeds,
            mode: ImpactMode::Name,
        }),
        Limits {
            uses_per_file: 8,
            uses_total: 32,
            ..limits()
        },
    );
    assert_eq!(graph.definitions, 3);
    assert_eq!(graph.edge_count, 2);
    assert!(edges(&graph).iter().all(|edge| edge.role == EdgeRole::Call));
    assert_eq!(edges(&graph)[1].definition, Some(1));
    let (key, uses) = graph.uses.iter().next().unwrap();
    assert_eq!(graph.uses.len(), 1);
    assert_eq!(
        (key.family, key.namespace, key.name.as_str()),
        (Family::Rust, Namespace::Function, "target")
    );
    let rows: Vec<_> = uses
        .iter()
        .map(|edge| (edge.file, edge.line, edge.role, edge.definition))
        .collect();
    assert_eq!(
        rows,
        [
            (0, 1, EdgeRole::Import, None),
            (0, 3, EdgeRole::Ref, None),
            (1, 2, EdgeRole::Ref, None),
            (2, 2, EdgeRole::Ref, None)
        ]
    );
    for names in [
        QueryNames::callers("target"),
        QueryNames::path("run", "target"),
    ] {
        let calls = with_extract(&files, Extract::Calls(names), limits());
        assert_eq!(calls.definitions, 2);
        assert_eq!(calls.edge_count, graph.edge_count);
        assert!(calls.uses.is_empty());
    }
}

#[test]
fn row_constructors_round_trip_and_unknown_tags_are_refused() {
    let at = RowAt {
        name: 7,
        holder: RowHolder::Named {
            name: 4,
            first_line: 2,
            callable: true,
        },
        line: 3,
        column: 5,
    };
    let call = Row::call(at, Some(6), Namespace::Macro);
    assert_eq!(
        Row::decode(&call.0),
        Some(RowView::Call {
            at,
            definition: Some(6),
            namespace: Namespace::Macro
        })
    );
    for role in [UseRole::Ref, UseRole::Import] {
        let row = Row::use_site(role, at);
        assert_eq!(Row::decode(&row.0), Some(RowView::Use { at, role }));
    }
    assert_eq!(Row::decode(&[u32::MAX; ROW_WIDTH]), None);
}

#[test]
fn specifier_row_round_trip_rejects_invalid_form_and_kind_codes() {
    for (form, kind) in [
        (ImportForm::Js, SpecifierKind::Value),
        (ImportForm::Js, SpecifierKind::Type),
        (ImportForm::PythonModule(0), SpecifierKind::Load),
        (ImportForm::PythonModule(3), SpecifierKind::TypeChecking),
        (ImportForm::PythonMember(255), SpecifierKind::Local),
    ] {
        let site = ImportRow {
            name: 1,
            form,
            kind,
            line: 4,
            statement_byte: 87,
        };
        let row = Row::specifier(ImportRow { ..site });
        assert_eq!(Row::decode(&row.0), Some(RowView::Specifier(site)));
        let mut invalid_form = row.0;
        invalid_form[2] = 3;
        assert_eq!(Row::decode(&invalid_form), None);
        let mut invalid_kind = row.0;
        invalid_kind[4] = 5;
        assert_eq!(Row::decode(&invalid_kind), None);
    }
}

#[test]
fn a_specifier_without_a_name_refuses_the_whole_task() {
    let source = "import './a'; import './b';";
    let limits = Limits::default();
    let mut task = extract(
        source,
        Language::TypeScript,
        "ts",
        Extract::Specifiers,
        None,
        limits,
        &mut MacroHits::default(),
    )
    .unwrap();
    task.rows[ROW_WIDTH + 1] = 2;
    let job = Job {
        file: FileStamp {
            index: 0,
            stamp: Stamp::of(source),
        },
        lang: Language::TypeScript,
        family: Family::JavaScript,
    };
    let mut graph = Graph::default();
    Merge::new(&mut graph, limits).record(job, (Ok(task), source.len(), MacroHits::default()));
    assert_eq!(reasons(&graph), [(0, "parse_failed")]);
    assert!(graph.files.is_empty());
    assert!(graph.imports.is_empty());
}

#[test]
fn a_bad_row_tag_refuses_the_whole_task() {
    let source = "fn run() { target(); }";
    let spec = Extract::Calls(QueryNames::callers("target"));
    let mut task = extract(
        source,
        Language::Rust,
        "rs",
        spec,
        None,
        limits(),
        &mut MacroHits::default(),
    )
    .unwrap();
    task.rows.extend_from_slice(&[u32::MAX; ROW_WIDTH]);
    let job = Job {
        file: FileStamp {
            index: 0,
            stamp: Stamp::of(source),
        },
        lang: Language::Rust,
        family: Family::Rust,
    };
    let mut graph = Graph::default();
    Merge::new(&mut graph, limits()).record(job, (Ok(task), source.len(), MacroHits::default()));
    assert_eq!(reasons(&graph), [(0, "parse_failed")]);
    assert!(graph.files.is_empty() && graph.edges.is_empty());
}

#[test]
fn per_file_use_cap_preserves_calls_and_joins_class_a() {
    let files = [
        (
            "a.rs",
            "fn target() {}\nfn run() { target; target; target(); }\nfn broken(",
        ),
        ("b.rs", "fn outer() { run(); target; }"),
    ];
    let limit = Limits {
        uses_per_file: 1,
        uses_total: 1,
        ..limits()
    };
    let seeds = SeedSet::name(Name::new("target", MAX_NAME_BYTES).unwrap());
    let spec = Extract::CallsAndUses(UseQuery {
        seeds: &seeds,
        mode: ImpactMode::Name,
    });
    let graph = with_extract(&files, spec, limit);
    assert_eq!(graph.files.len(), 2);
    assert!(graph.unparsed.is_empty());
    let calls = edges(&graph);
    assert_eq!(calls.len(), 2);
    assert_eq!((calls[1].file, calls[1].definition), (0, Some(1)));
    assert_eq!(graph.uses.values().next().unwrap()[0].file, 1);
    assert_eq!(graph.use_rows_retained, 1);
    assert_class_a_cut(&graph, &files, "use_cap", 1);
    use super::super::{complete, walk};
    let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
    let mut reads = Vec::new();
    let check = complete::check(&graph, &walk, complete::Limits::default(), None, |i| {
        reads.push(i);
        Read::Text("fn replacement() {}".to_owned())
    });
    assert_eq!(reads, [0]);
    assert_eq!(check.rows["use_cap"].matched, 0);
    assert_eq!(check.rows["syntax_error"].files, 1);
    assert!(!check.complete);
    assert_eq!(
        reasons(&with_extract(
            &files,
            spec,
            Limits {
                calls_per_file: 0,
                ..limit
            }
        )),
        [(0, "call_cap"), (1, "call_cap")]
    );
}

#[test]
fn total_use_cap_preserves_calls_and_lets_later_uses_fit() {
    let files = [
        ("a.rs", "fn long_holder() { target; }"),
        ("b.rs", "fn run() { target; target; target(); }"),
        ("c.rs", "fn next() { target(); target; }"),
        ("d.rs", "fn run() { target(); }"),
        ("e.rs", "fn run() { target(); }"),
        ("f.rs", "fn run() { target(); }"),
        ("g.rs", "fn run() { target(); }"),
        ("h.rs", "fn run() { target(); }"),
        ("i.rs", "fn run() { target!(); }"),
    ];
    let limit = Limits {
        name_bytes: 6,
        uses_per_file: 2,
        uses_total: 2,
        ..limits()
    };
    let seeds = SeedSet::name(Name::new("target", MAX_NAME_BYTES).unwrap());
    let graph = with_extract(
        &files,
        Extract::CallsAndUses(UseQuery {
            seeds: &seeds,
            mode: ImpactMode::Name,
        }),
        limit,
    );
    assert!(graph.unparsed.is_empty());
    assert_eq!(graph.files.len(), files.len());
    assert_eq!(
        edges(&graph)
            .iter()
            .map(|edge| edge.file)
            .collect::<Vec<_>>(),
        (1..files.len()).collect::<Vec<_>>()
    );
    assert_eq!(graph.uses.values().next().unwrap()[0].file, 2);
    assert_eq!(graph.long_use_holders.values().sum::<usize>(), 1);
    assert!(graph.long_holders.is_empty());
    assert_eq!(
        (
            graph.use_rows_extracted_max_file,
            graph.use_rows_extracted_total,
            graph.use_rows_retained
        ),
        (2, 4, 1)
    );
    assert_class_a_cut(&graph, &files, "use_edge_cap", 1);

    use super::super::walk;
    let walk_limit = walk::Limits {
        edges: files.len() - 1,
        ..walk::Limits::default()
    };
    let impact = walk::impact(&graph, seeds, 1, walk_limit);
    let called: Vec<_> = impact.hops[0]
        .edges
        .iter()
        .filter(|site| site.edge.role == EdgeRole::Call)
        .map(|site| site.edge.file)
        .collect();
    assert_eq!(called, (1..files.len()).collect::<Vec<_>>());
}

fn assert_class_a_cut(graph: &Graph, files: &[(&str, &str)], reason: &str, expected: usize) {
    use super::super::{complete, walk};
    let walk = walk::callers(graph, "target", 1, walk::Limits::default()).unwrap();
    let check = complete::check(graph, &walk, complete::Limits::default(), None, |i| {
        Read::Text(files[i].1.to_owned())
    });
    assert!(!check.complete);
    let row = &check.rows[reason];
    assert_eq!((row.files, row.matched), (expected, expected));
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
fn impact_path_keeps_target_calls_without_charging_target_or_other_family_uses() {
    let files = [
        (
            "a.rs",
            "use pkg::target;\nfn target() { target; target; target(); }",
        ),
        ("b.rs", "use pkg::target;"),
        ("c.py", "from pkg import target\ntarget()"),
    ];
    let graph = with_extract(
        &files,
        path_query(&SeedSet::from_query("target").unwrap(), 0, files[0].1),
        Limits {
            uses_per_file: 1,
            uses_total: 1,
            ..limits()
        },
    );
    assert_eq!(
        (
            graph.use_rows_extracted_max_file,
            graph.use_rows_extracted_total
        ),
        (1, 1)
    );
    assert!(graph.use_cuts.is_empty());
    assert_eq!(
        edges(&graph)
            .iter()
            .map(|edge| edge.file)
            .collect::<Vec<_>>(),
        [0, 2]
    );
    let uses: Vec<_> = graph.uses.values().flatten().collect();
    assert_eq!(uses.len(), 1);
    assert_eq!((uses[0].file, uses[0].role), (1, EdgeRole::Import));
}

fn path_query<'a>(seeds: &'a SeedSet, index: usize, text: &str) -> Extract<'a> {
    Extract::CallsAndUses(UseQuery {
        seeds,
        mode: ImpactMode::Path(TargetFile {
            index,
            stamp: Stamp::of(text),
            family: Family::Rust,
        }),
    })
}

#[test]
fn impact_path_preserves_first_read_loss_before_planner_cuts() {
    let seeds = SeedSet::from_query("target").unwrap();
    let spec = path_query(&seeds, 0, "fn target() {}");
    for (read, changed) in [
        (Read::Text("fn target() {}".into()), false),
        (Read::Text("fn differ() {}".into()), true),
        (Read::LeftOut(LeftOut::Vanished), true),
    ] {
        let graph = build(
            &[Path::new("a.rs")],
            &|_| match &read {
                Read::Text(text) => Read::Text(text.clone()),
                Read::LeftOut(reason) => Read::LeftOut(*reason),
            },
            spec,
            Limits {
                parse_files: 0,
                ..limits()
            },
            &pool(1),
        );
        assert_eq!(graph.target.unwrap().changed, changed);
    }
}

#[test]
fn impact_path_keeps_parse_read_loss_before_an_edge_cut_discards_it() {
    for index in [0, 1, CUT_ACCOUNTING_GROUP] {
        for vanished in [false, true] {
            let target = "fn target() {}";
            let paths: Vec<_> = numbered_paths(index + 1).into_iter().rev().collect();
            let visits = std::sync::atomic::AtomicUsize::new(0);
            let graph = build(
                &paths.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
                &|i| {
                    if i != index {
                        return Read::Text(TWO_CALLS.into());
                    }
                    match (
                        visits.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                        vanished,
                    ) {
                        (0, _) => Read::Text(target.into()),
                        (_, true) => Read::LeftOut(LeftOut::Vanished),
                        (_, false) => Read::Text("fn differ() {}".into()),
                    }
                },
                path_query(&SeedSet::from_query("target").unwrap(), index, target),
                Limits {
                    edges_total: 0,
                    ..limits()
                },
                &pool(2),
            );
            assert_eq!(
                reasons(&graph)[index].1,
                if index == 0 { "changed" } else { "edge_cap" }
            );
            assert!(
                graph.target.unwrap().changed,
                "target index {index}, vanished {vanished}"
            );
        }
    }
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
        Extract::Calls(QueryNames::callers("target")),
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
        Extract::Calls(QueryNames::callers("target")),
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
                Extract::Calls(QueryNames::callers("target")),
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
        let (parsed, bytes, _) = parse_job(
            job,
            paths[job.file.index],
            &|n| Read::Text(files[n].to_owned()),
            Extract::Calls(names),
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
                keep(&mut graph, job, task, None, &mut interned).unwrap();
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
                (graph.from_definitions, graph.from_local_definitions),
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
                Extract::Calls(names),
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
fn a_macro_call_survives_nested_items_and_the_macro_depth_cap() {
    let graph = with_extract(
        &[(
            "a.rs",
            "cfg_rt! {\n    crate::m::cfg_rt! {\n        crate::m::cfg_rt! { fn hidden() {} }\n        fn target() {}\n    }\n    fn outer_item() {}\n}\nfn caller() { target(); }\n",
        )],
        Extract::Calls(QueryNames::callers("target")),
        Limits {
            calls_per_file: 4,
            ..limits()
        },
    );
    let key = |name, namespace| Key {
        name: Name::new(name, MAX_NAME_BYTES).unwrap(),
        family: Family::Rust,
        namespace,
    };

    assert_eq!(graph.definitions, 1);
    assert_eq!(
        graph.edges[&key("target", Namespace::Function)][0].definition,
        Some(4)
    );
    let sites = &graph.edges[&key("cfg_rt", Namespace::Macro)];
    assert_eq!(
        sites.iter().map(|site| site.line).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert!(sites.iter().all(|site| site.definition.is_none()));
}

#[test]
fn an_edge_cut_keeps_the_unread_macro_counts_of_the_parses_that_ran() {
    // The first file makes the cut. The last files are past its accounting group.
    let mut files = vec![("a.rs", "fn run() { target(); }")];
    files.extend([("b.rs", "bad! { target => x }\nbad! { target => y }"); 11]);
    assert!(files.len() > CUT_ACCOUNTING_GROUP);
    let graph = fixture(
        &files,
        Limits {
            edges_total: 0,
            ..limits()
        },
    );

    assert_eq!(graph.unparsed.len(), files.len());
    assert!(edges(&graph).is_empty());
    let count = graph.target_unread_macros;
    assert_eq!((count.blocks, count.files), (22, 11));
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
        Extract::Calls(QueryNames::callers("target")),
        None,
        limits(),
        &mut MacroHits::default(),
    )
    .err();
    assert_eq!(error, Some(Reason::Search(Unlabelled::ParseFailed)));
}

/// The CLI ring tests in `tests/cli_graph.rs` use files above and at this size.
#[test]
fn the_parse_file_budget_is_the_size_the_cli_ring_tests_assume() {
    assert_eq!(GRAPH_PARSE_BUDGET_FILES, 2_048);
    assert_eq!(Limits::default().parse_files, 2_048);
}
