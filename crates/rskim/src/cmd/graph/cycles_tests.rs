use std::path::Path;

use super::*;
use crate::cmd::graph::build::{self, Extract, ImportSite, Limits, Name};
use crate::cmd::search::universe::{LeftOut, Read};

fn graph(paths: &[&Path], read: impl Fn(usize) -> Read + Sync, limits: Limits) -> Graph {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    build::build(paths, &read, Extract::Specifiers, limits, &pool)
}

fn fixture(files: &[(&str, &str)]) -> CycleReport {
    let paths: Vec<_> = files.iter().map(|(name, _)| Path::new(name)).collect();
    let graph = graph(&paths, |i| Read::Text(files[i].1.into()), Limits::default());
    build::cycle_report(&graph, &paths)
}

fn name(text: &str) -> Name {
    Name::new(text, 256).unwrap()
}

fn probe(target: &ImportTarget, directory: &[Option<&str>], candidates: &[&str]) -> Option<usize> {
    let vertices = [Vertex {
        candidate: 0,
        family: Family::JavaScript,
        directory: directory.to_vec(),
    }];
    let keys = candidates
        .iter()
        .enumerate()
        .map(|(i, item)| (item.to_string(), i))
        .collect();
    resolve(target, 0, &vertices, &keys).0
}

fn assert_order(target: ImportTarget, directory: &[Option<&str>], candidates: &[&str]) {
    for first in 0..candidates.len() {
        assert_eq!(
            probe(&target, directory, &candidates[first..]),
            Some(0),
            "expected {}",
            candidates[first]
        );
    }
    assert_eq!(probe(&target, directory, &[]), None);
}

#[test]
fn js_probes_literal_swap_suffix_then_index() {
    let directory = [Some("pkg")];
    assert_order(
        ImportTarget::Js(name("./m.js")),
        &directory,
        &[
            "pkg/m.js",
            "pkg/m.ts",
            "pkg/m.tsx",
            "pkg/m.js.ts",
            "pkg/m.js/index.ts",
        ],
    );
    for (suffix, swap) in [("jsx", "tsx"), ("mjs", "mts"), ("cjs", "cts")] {
        let literal = format!("pkg/m.{suffix}");
        let swap = format!("pkg/m.{swap}");
        assert_order(
            ImportTarget::Js(name(&format!("./m.{suffix}"))),
            &directory,
            &[&literal, &swap],
        );
    }
    for extension in ["ts", "tsx", "d.ts", "mts", "cts", "js", "jsx", "mjs", "cjs"] {
        let text = format!("./m.{extension}");
        let literal = format!("pkg/m.{extension}");
        let appended = format!("{literal}.ts");
        assert_order(
            ImportTarget::Js(name(&text)),
            &directory,
            &[&literal, &appended],
        );
    }
    let order = ["m", "m/index"]
        .into_iter()
        .flat_map(|stem| {
            ["ts", "tsx", "d.ts", "js", "jsx", "mts", "cts", "mjs", "cjs"]
                .map(|suffix| format!("pkg/{stem}.{suffix}"))
        })
        .collect::<Vec<_>>();
    assert_order(
        ImportTarget::Js(name("./m")),
        &directory,
        &order.iter().map(String::as_str).collect::<Vec<_>>(),
    );
}

#[test]
fn js_normalizes_only_literal_relative_segments() {
    let dir = [Some("pkg")];
    let cases = [
        ("./mid//./../m", "pkg/m.ts"),
        ("../m", "m.ts"),
        ("../", "index.ts"),
        ("./x.json", "pkg/x.json.ts"),
        ("./x%2Fz", "pkg/x%2Fz.ts"),
    ];
    for (text, key) in cases {
        assert_eq!(probe(&ImportTarget::Js(name(text)), &dir, &[key]), Some(0));
    }
    assert_eq!(
        probe(&ImportTarget::Js(name("./x%2Fz")), &dir, &["pkg/x/z.ts"]),
        None
    );
    assert_eq!(
        probe(&ImportTarget::Js(name("./x.json")), &dir, &["pkg/x.json"]),
        None
    );
}

#[test]
fn js_above_root_does_not_clamp() {
    for (directory, text) in [
        (&[][..], "../target"),
        (&[Some("one"), Some("two")][..], "../../../../target"),
    ] {
        assert_eq!(
            probe(&ImportTarget::Js(name(text)), directory, &["target.ts"]),
            None
        );
    }
}

#[test]
fn bare_specifiers_ignore_project_and_package_mappings() {
    let report = fixture(&[
        (
            "main.ts",
            "import 'same'; import 'alias/same'; import 'pkg/same';",
        ),
        ("same.ts", "import './main';"),
        ("alias/same.ts", "import '../main';"),
        ("pkg/same.ts", "import '../main';"),
        (
            "tsconfig.json",
            r#"{"compilerOptions":{"paths":{"alias/*":["./*"]}}}"#,
        ),
        (
            "package.json",
            r#"{"name":"pkg","exports":{"./same":"./same.ts"}}"#,
        ),
    ]);
    assert!(report.groups.is_empty());
    assert_eq!(report.counts.unresolved, 3);
}

#[test]
fn js_static_forms_resolve_but_calls_do_not() {
    let report = fixture(&[
        (
            "main.ts",
            "import x from './a'; import './b'; export {x} from './c'; export * as d from './d'; import e = require('./e'); require('./f'); import('./g');",
        ),
        ("a.ts", "import './main';"),
        ("b.ts", "import './main';"),
        ("c.ts", "import './main';"),
        ("d.ts", "import './main';"),
        ("e.ts", "import './main';"),
        ("f.ts", "import './main';"),
        ("g.ts", "import './main';"),
    ]);
    assert_eq!(report.groups[0].members, [1, 2, 3, 4, 5, 0]);
    assert_eq!(report.counts.resolved, 12);
}

#[test]
fn js_refused_text_and_shapes_never_reach_probes() {
    let report = fixture(&[
        (
            "main.ts",
            "import ''; import './a\\x62'; import './ab&amp;'; import '/ab'; import './a:b'; import './a\\b'; import './a\u{0}b'; import './a\u{7}b';",
        ),
        ("ab.ts", "import './main';"),
        ("ab&.ts", "import './main';"),
        ("ab&amp;.ts", "import './main';"),
        ("a:b.ts", "import './main';"),
        ("a\\b.ts", "import './main';"),
        ("a\u{7}b.ts", "import './main';"),
    ]);
    assert!(report.groups.is_empty());
    assert_eq!(report.counts.unresolved, 4);
    assert_eq!(report.counts.refused, 4);
}

#[test]
fn each_refused_js_text_counts_once_without_a_probe() {
    let paths = [Path::new("main.js")];
    for (class, source) in [
        ("NUL", "import './a\0b';"),
        ("control character", "import './a\u{7}b';"),
        ("backslash", "import './a\\b';"),
        ("colon", "import './a:b';"),
        ("leading slash", "import '/ab';"),
    ] {
        let graph = if class == "backslash" {
            // Supply the raw fragment to the text refusal check. The JS
            // grammar treats the backslash as an escape in a normal parse.
            Graph::from_raw_js_specifier_for_test(source)
        } else {
            graph(&paths, |_| Read::Text(source.into()), Limits::default())
        };
        assert!(
            graph.imports.is_empty(),
            "{class}: no row can reach resolution"
        );
        assert_eq!(
            build::cycle_report(&graph, &paths).counts,
            CycleCounts {
                refused: 1,
                vertices: 1,
                ..CycleCounts::default()
            },
            "{class}"
        );
    }
}

#[test]
fn python_probes_source_files_before_stubs_and_relative_never_uses_src() {
    let module = |dots| ImportTarget::PythonModule {
        dots,
        name: name("a.b"),
    };
    let dir = [Some("pkg")];
    assert_order(
        module(0),
        &dir,
        &[
            "a/b.py",
            "a/b/__init__.py",
            "src/a/b.py",
            "src/a/b/__init__.py",
            "a/b.pyi",
            "a/b/__init__.pyi",
            "src/a/b.pyi",
            "src/a/b/__init__.pyi",
        ],
    );
    assert_order(
        module(1),
        &dir,
        &[
            "pkg/a/b.py",
            "pkg/a/b/__init__.py",
            "pkg/a/b.pyi",
            "pkg/a/b/__init__.pyi",
        ],
    );
    assert_eq!(probe(&module(1), &dir, &["src/pkg/a/b.py"]), None);
    assert_eq!(probe(&module(2), &dir, &["a/b.py"]), Some(0));
    for dots in [3, 255] {
        assert_eq!(probe(&module(dots), &dir, &["a/b.py"]), None);
    }
}

#[test]
fn python_members_probe_before_package_fallback() {
    assert_order(
        ImportTarget::PythonMember {
            dots: 1,
            name: name("x"),
        },
        &[Some("pkg")],
        &[
            "pkg/x.py",
            "pkg/x/__init__.py",
            "pkg/x.pyi",
            "pkg/x/__init__.pyi",
            "pkg/__init__.py",
            "pkg/__init__.pyi",
        ],
    );
}

#[test]
fn python_fallback_counts_once_per_statement_not_line() {
    let report = fixture(&[
        (
            "pkg/main.py",
            "from . import (\n    missing,\n    present as member,\n    other,\n)\nfrom . import *\n",
        ),
        ("pkg/__init__.py", "from . import main"),
        ("pkg/present.py", "from . import main"),
    ]);
    assert_eq!(report.counts.resolved, 5);
    assert_eq!(report.counts.pairs, 4);
    assert_eq!(report.groups[0].members, [1, 0, 2]);

    let report = fixture(&[
        ("pkg/main.py", "from . import missing; from . import other"),
        ("pkg/__init__.py", ""),
    ]);
    assert_eq!(report.counts.resolved, 2);
    assert_eq!(report.counts.pairs, 1);
}

#[test]
fn python_only_resolves_the_explicit_module() {
    let report = fixture(&[
        (
            "main.py",
            "from pkg import child as alias\nfrom pkg import *\nimport pkg.child as c\nfrom __future__ import annotations\nimportlib.import_module('dyn')\n__import__('dyn')\nexec('import dyn')\n'import dyn'\n",
        ),
        ("pkg/__init__.py", "import main"),
        ("pkg/child.py", "import main"),
        ("__future__.py", "import main"),
        ("dyn.py", "import main"),
    ]);
    assert_eq!(report.groups[0].members, [0, 1, 2]);
    assert_eq!(report.counts.resolved, 7);
    assert_eq!(report.counts.pairs, 6);
    assert_eq!(report.counts.unresolved, 0);
}

#[test]
fn python_module_does_not_add_an_implicit_parent() {
    let report = fixture(&[
        ("main.py", "import pkg.child"),
        ("pkg/__init__.py", "import main"),
        ("pkg/child.py", "import main"),
    ]);
    assert_eq!(report.groups[0].members, [0, 2]);
    assert_eq!(report.counts.pairs, 3);
}

#[test]
fn first_hit_is_not_retried_when_its_target_was_not_parsed() {
    let paths = ["a.ts", "missing.ts", "z.ts", "z.jsx", "z.js", "z.py"].map(Path::new);
    let graph = graph(
        &paths,
        |i| match i {
            0 => Read::Text("import './z.js'; import './missing'; import './z.ts';".into()),
            1 | 4 => Read::LeftOut(LeftOut::Vanished),
            _ => Read::Text(String::new()),
        },
        Limits {
            parse_files: 2,
            ..Limits::default()
        },
    );
    let report = build::cycle_report(&graph, &paths);
    assert_eq!(report.counts.target_not_parsed, 3);
    assert_eq!(report.counts.resolved, 0);
    assert_eq!(report.counts.unresolved, 0);
    assert_eq!(report.counts.vertices, 2);
}

#[test]
fn cycles_do_not_share_vertices_across_families() {
    let report = fixture(&[
        ("a.ts", "import './b'; import './a.py';"),
        ("b.js", "import './a';"),
        ("a.py", "import b"),
        ("b.py", "import a"),
        ("out.rs", ""),
    ]);
    assert_eq!(
        report
            .groups
            .iter()
            .map(|g| g.members.as_slice())
            .collect::<Vec<_>>(),
        [&[2, 3][..], &[0, 1][..]]
    );
    assert_eq!(report.counts.vertices, 4);
    // Probe forms normally keep the two families separate. Verify the endpoint rule too.
    let vertices = [
        Vertex {
            candidate: 3,
            family: Family::JavaScript,
            directory: vec![],
        },
        Vertex {
            candidate: 7,
            family: Family::Python,
            directory: vec![],
        },
    ];
    let mut graph = Graph::default();
    graph.imports.push(ImportSite {
        file: 3,
        line: 1,
        statement_byte: 0,
        kind: SpecifierKind::Value,
        target: ImportTarget::Js(name("./b.ts")),
    });
    let report = analyze(&graph, &vertices, &BTreeMap::from([("b.ts".into(), 7)]));
    assert_eq!(report.counts.target_not_parsed, 1);
    assert_eq!(report.counts.pairs, 0);
}

#[cfg(unix)]
#[test]
fn lossy_spelling_can_never_select_a_non_utf8_candidate() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let invalid = Path::new(OsStr::from_bytes(b"loss\xff/mod.ts"));
    let exact = Path::new("loss\u{fffd}/mod.ts");
    assert_eq!(invalid.to_string_lossy(), exact.to_string_lossy());
    let paths = [Path::new("main.ts"), exact, invalid];
    let graph = graph(
        &paths,
        |i| match i {
            0 => Read::Text("import './loss\u{fffd}/mod';".into()),
            1 => Read::LeftOut(LeftOut::Vanished),
            _ => Read::Text("import '../main';".into()),
        },
        Limits::default(),
    );
    let report = build::cycle_report(&graph, &paths);
    assert!(report.groups.is_empty());
    assert_eq!(report.counts.target_not_parsed, 1);
    assert_eq!(report.counts.resolved, 1);
}

#[test]
fn groups_keep_sorted_distinct_pairs_and_shortest_example() {
    use SpecifierKind::{Type, Value};
    let report = fixture(&[
        ("d.ts", "import './a'; import './outside';"),
        ("c.ts", "import './a';"),
        (
            "a.ts",
            "import './c'; import type {x} from './b'; import './b'; import './d';",
        ),
        ("b.ts", "import './a'; import './c';"),
        ("outside.ts", ""),
    ]);
    let [group] = report.groups.as_slice() else {
        panic!("expected one group")
    };
    assert_eq!(group.members, [2, 3, 1, 0]);
    assert_eq!(group.example, [2, 3]);
    assert_eq!(group.kinds.iter().collect::<Vec<_>>(), [Value, Type]);
    let pairs: Vec<_> = group
        .pairs
        .iter()
        .map(|p| (p.from, p.to, p.kinds.iter().collect::<Vec<_>>()))
        .collect();
    assert_eq!(
        pairs,
        [
            (2, 3, vec![Value, Type]),
            (2, 1, vec![Value]),
            (2, 0, vec![Value]),
            (3, 2, vec![Value]),
            (3, 1, vec![Value]),
            (1, 2, vec![Value]),
            (0, 2, vec![Value]),
        ]
    );
    assert_eq!(report.counts.resolved, 9);
    assert_eq!(report.counts.pairs, 8);
    assert!(group.load_time);
}

#[test]
fn example_prefers_shorter_route_to_first_member() {
    let report = fixture(&[
        ("a.ts", "import './b'; import './d';"),
        ("b.ts", "import './c';"),
        ("c.ts", "import './a';"),
        ("d.ts", "import './a';"),
    ]);
    assert_eq!(report.groups[0].example, [0, 3]);
    let report = fixture(&[
        ("a.ts", "import './b'; import './a';"),
        ("b.ts", "import './a';"),
    ]);
    assert_eq!(report.groups[0].example, [0]);
    assert!(report.self_imports.is_empty());
}

#[test]
fn only_a_load_time_cycle_sets_load_time() {
    let report = fixture(&[
        ("a.py", "import b"),
        ("b.py", "if TYPE_CHECKING:\n    import a"),
        ("c.py", "def f():\n    import d"),
        ("d.py", "import c\nimport d"),
        ("e.ts", "import type {x} from './e';"),
        ("f.ts", "import './f';"),
        ("g.ts", "import './f';"),
        ("h.py", "def f():\n    import i"),
        ("i.py", "import h"),
    ]);
    assert_eq!(
        report
            .groups
            .iter()
            .map(|g| g.load_time)
            .collect::<Vec<_>>(),
        [false, true, false]
    );
    assert_eq!(
        report.groups[0].kinds.iter().collect::<Vec<_>>(),
        [SpecifierKind::Load, SpecifierKind::TypeChecking]
    );
    assert_eq!(
        report.groups[1].kinds.iter().collect::<Vec<_>>(),
        [SpecifierKind::Load, SpecifierKind::Local]
    );
    assert_eq!(
        report
            .self_imports
            .iter()
            .map(|g| (&g.example[..], g.load_time))
            .collect::<Vec<_>>(),
        [(&[4][..], false), (&[5][..], true)]
    );
    assert!(
        report
            .self_imports
            .iter()
            .all(|g| g.members == g.example && g.pairs.len() == 1)
    );
}

#[test]
fn shuffled_sites_leave_the_report_unchanged() {
    let paths = ["pkg/z.py", "pkg/b.py", "pkg/__init__.py", "a.ts", "b.ts"].map(Path::new);
    let texts = [
        "from . import missing, b, other",
        "from . import z",
        "from . import z",
        "import './b'; import './b';",
        "import './a';",
    ];
    use crate::cmd::graph::{complete, read::UsageRead, render};

    let read = |i: usize| Read::Text(texts[i].into());
    let output = |graph: &Graph, json| {
        let check = complete::check_cycles(graph, complete::Limits::default(), read);
        let report = render::Report::for_cycles(
            json,
            graph,
            build::cycle_report(graph, &paths),
            &check,
            render::Context {
                paths: &paths,
                root_notice: None,
                listing_left_out: Default::default(),
                not_code: 0,
                duration_ms: 0,
            },
        );
        let mut bytes = Vec::new();
        report
            .write(&mut bytes, &mut UsageRead::new(read), |_| {})
            .unwrap();
        bytes
    };
    let mut graph = graph(&paths, read, Limits::default());
    let before = build::cycle_report(&graph, &paths);
    let text = output(&graph, false);
    let json = output(&graph, true);
    graph.imports.reverse();
    graph.files.reverse();
    assert_eq!(output(&graph, false), text, "text bytes");
    assert_eq!(output(&graph, true), json, "JSON bytes");
    assert_eq!(build::cycle_report(&graph, &paths), before);
}

#[test]
fn path_byte_order_is_not_component_order() {
    let report = fixture(&[("a/b.ts", "import '../a-';"), ("a-.ts", "import './a/b';")]);
    assert_eq!(report.groups[0].members, [1, 0]);
    assert_eq!(report.groups[0].example, [1, 0]);
}

#[test]
#[should_panic(expected = "vertices.len() <= GRAPH_PARSE_BUDGET_FILES")]
fn vertex_builder_asserts_the_parse_budget() {
    use crate::cmd::graph::build::{FileStamp, Stamp};

    let paths = (0..2049).map(|i| format!("{i}.ts")).collect::<Vec<_>>();
    let paths = paths.iter().map(Path::new).collect::<Vec<_>>();
    let graph = Graph {
        files: (0..paths.len())
            .map(|index| FileStamp {
                index,
                stamp: Stamp::of(""),
            })
            .collect(),
        ..Graph::default()
    };
    build::cycle_report(&graph, &paths);
}

#[test]
fn group_pass_has_no_call_stack_dependency() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let size = 100_000;
            let mut adjacency: Adjacency = (0..size - 1).map(|i| (i, vec![i + 1])).collect();
            assert!(strong_groups(&adjacency).is_empty());
            adjacency.insert(size - 1, vec![0]);
            let groups = strong_groups(&adjacency);
            assert_eq!(groups.len(), 1);
            let mut members = groups.into_iter().next().unwrap();
            members.sort_unstable();
            assert!(members.into_iter().eq(0..size));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn tarjan_groups_match_mutual_reachability_for_all_three_vertex_graphs() {
    for mask in 0..(1 << 9) {
        let mut adjacency = Adjacency::new();
        let mut reachable = [[false; 3]; 3];
        for (i, row) in reachable.iter_mut().enumerate() {
            for (j, cell) in row.iter_mut().enumerate() {
                if mask & (1 << (i * 3 + j)) != 0 {
                    adjacency.entry(i as u32).or_default().push(j as u32);
                    *cell = true;
                }
            }
        }
        for k in 0..3 {
            for i in 0..3 {
                for j in 0..3 {
                    reachable[i][j] |= reachable[i][k] && reachable[k][j];
                }
            }
        }
        let mut expected: Vec<_> = (0..3)
            .filter(|&i| reachable[i][i])
            .map(|i| {
                (0..3)
                    .filter(|&j| reachable[i][j] && reachable[j][i])
                    .map(|j| j as u32)
                    .collect::<Vec<_>>()
            })
            .collect();
        expected.sort_unstable();
        expected.dedup();
        let mut groups = strong_groups(&adjacency);
        for group in &mut groups {
            group.sort_unstable();
        }
        groups.sort_unstable();
        assert_eq!(groups, expected, "mask {mask:09b}");
    }
}
