//! Frozen import tables for the independent cycles oracle.

use super::*;

const PATHS: &[&str] = &[
    "pkg/main.ts",
    "pkg/main.py",
    "pkg/x.ts",
    "pkg/x.js",
    "pkg/dir.ts",
    "pkg/dir/index.ts",
    "pkg/__init__.py",
    "pkg/x.py",
    "pkg/x.pyi",
    "a.py",
    "a/b.py",
    "pkg/rel.py",
];

fn candidates<'a>(paths: &'a [&'a str]) -> BTreeMap<&'a str, usize> {
    paths
        .iter()
        .enumerate()
        .map(|(index, &path)| (path, index))
        .collect()
}

fn frozen_table(lang: OracleLang, importer: usize, table: &[(&str, &str, ImportKind, bool)]) {
    let source = table.iter().map(|row| row.0).collect::<Vec<_>>().join("\n");
    let imports = extract_specifiers(lang, &mut OracleScratch::new(), &source).unwrap();
    assert!(!imports.has_syntax_error, "{lang}: {source}");
    let map = candidates(PATHS);
    let found: Vec<_> = imports
        .resolve(importer, PATHS, &map)
        .into_iter()
        .map(|edge| {
            (
                edge.line as usize,
                PATHS[edge.to],
                edge.kind,
                edge.kind.is_load_time(),
            )
        })
        .collect();
    let expected: Vec<_> = table
        .iter()
        .enumerate()
        .map(|(i, &(_, path, kind, load_time))| (i + 1, path, kind, load_time))
        .collect();
    assert_eq!(found, expected, "{lang}");
}

#[test]
fn frozen_javascript_family_targets_and_kinds() {
    use ImportKind::*;
    let common = [
        ("import X from './x.js';", "pkg/x.js", Value, true),
        ("import './dir';", "pkg/dir.ts", Value, true),
        ("export { X } from './x';", "pkg/x.ts", Value, true),
        ("export * from './x';", "pkg/x.ts", Value, true),
        ("export * as ns from './x';", "pkg/x.ts", Value, true),
    ];
    frozen_table(OracleLang::JavaScript, 0, &common);
    let ts = [
        ("import X = require('./x');", "pkg/x.ts", Value, true),
        ("import type { X } from './x';", "pkg/x.ts", Type, false),
        ("export type { X } from './x';", "pkg/x.ts", Type, false),
        ("import { type X } from './x';", "pkg/x.ts", Value, true),
        ("export { type X } from './x';", "pkg/x.ts", Value, true),
        ("import type X = require('./x');", "pkg/x.ts", Type, false),
    ];
    for lang in [OracleLang::TypeScript, OracleLang::Tsx] {
        frozen_table(lang, 0, &[common.as_slice(), ts.as_slice()].concat());
    }
}

#[test]
fn frozen_python_targets_aliases_and_kinds() {
    use ImportKind::*;
    let table = [
        ("import a.b as c", "a/b.py", Load, true),
        ("from a import b as c", "a.py", Load, true),
        ("from . import x as y", "pkg/x.py", Load, true),
        ("from .rel import name", "pkg/rel.py", Load, true),
        ("from .rel import *", "pkg/rel.py", Load, true),
        ("from . import attr", "pkg/__init__.py", Load, true),
        ("from . import *", "pkg/__init__.py", Load, true),
        ("if TYPE_CHECKING: import a", "a.py", TypeChecking, false),
        ("elif typing.TYPE_CHECKING: import a", "a.py", Load, true),
        ("else: import a", "a.py", Load, true),
        (
            "if typing.TYPE_CHECKING: import a",
            "a.py",
            TypeChecking,
            false,
        ),
        ("def f(): import a", "a.py", Local, false),
        ("class C: import a", "a.py", Load, true),
        ("try: import a", "a.py", Load, true),
        ("except ImportError: import a", "a.py", Load, true),
        ("if not TYPE_CHECKING: import a", "a.py", Load, true),
        ("if (TYPE_CHECKING): import a", "a.py", Load, true),
    ];
    frozen_table(OracleLang::Python, 1, &table);
}

#[test]
fn python_branches_restore_the_kind_outside_their_own_if() {
    use ImportKind::*;
    let table = [
        ("if outer.TYPE_CHECKING:", "", Load, false),
        ("    if unknown: import a", "a.py", TypeChecking, false),
        (
            "    elif TYPE_CHECKING: import a",
            "a.py",
            TypeChecking,
            false,
        ),
        ("    else: import a", "a.py", TypeChecking, false),
        ("    class Inside: import a", "a.py", TypeChecking, false),
        ("    try: import a", "a.py", TypeChecking, false),
        ("    finally: import a", "a.py", TypeChecking, false),
        ("    def f():", "", Load, false),
        ("        if TYPE_CHECKING: import a", "a.py", Local, false),
        ("        class Inside: import a", "a.py", Local, false),
        ("else: import a", "a.py", Load, true),
    ];
    let source = table.iter().map(|row| row.0).collect::<Vec<_>>().join("\n");
    let imports =
        extract_specifiers(OracleLang::Python, &mut OracleScratch::new(), &source).unwrap();
    assert!(!imports.has_syntax_error);
    let found: Vec<_> = imports
        .resolve(1, PATHS, &candidates(PATHS))
        .into_iter()
        .map(|edge| {
            (
                edge.line as usize,
                PATHS[edge.to],
                edge.kind,
                edge.kind.is_load_time(),
            )
        })
        .collect();
    let expected: Vec<_> = table
        .iter()
        .enumerate()
        .filter_map(|(i, &(_, path, kind, load_time))| {
            (!path.is_empty()).then_some((i + 1, path, kind, load_time))
        })
        .collect();
    assert_eq!(found, expected);
}

#[test]
fn js_probe_order_and_relative_normalization() {
    let cases: &[(&str, &[&str])] = &[
        ("./x.ts", &["pkg/x.ts", "pkg/x.ts.ts"]),
        (
            "./x.js",
            &[
                "pkg/x.js",
                "pkg/x.ts",
                "pkg/x.tsx",
                "pkg/x.js.ts",
                "pkg/x.js/index.ts",
            ],
        ),
        ("./x.jsx", &["pkg/x.jsx", "pkg/x.tsx", "pkg/x.jsx.ts"]),
        ("./x.mjs", &["pkg/x.mjs", "pkg/x.mts", "pkg/x.mjs.ts"]),
        ("./x.cjs", &["pkg/x.cjs", "pkg/x.cts", "pkg/x.cjs.ts"]),
        (
            "./x",
            &[
                "pkg/x.ts",
                "pkg/x.tsx",
                "pkg/x.d.ts",
                "pkg/x.js",
                "pkg/x.jsx",
                "pkg/x.mts",
                "pkg/x.cts",
                "pkg/x.mjs",
                "pkg/x.cjs",
                "pkg/x/index.ts",
                "pkg/x/index.tsx",
                "pkg/x/index.d.ts",
                "pkg/x/index.js",
                "pkg/x/index.jsx",
                "pkg/x/index.mts",
                "pkg/x/index.cts",
                "pkg/x/index.mjs",
                "pkg/x/index.cjs",
            ],
        ),
        ("./foo//./../x", &["pkg/x.ts"]),
        ("../x", &["x.ts"]),
        ("../", &["index.ts"]),
        ("./x.json", &["pkg/x.json.ts", "pkg/x.json/index.ts"]),
        ("./x%2Fz", &["pkg/x%2Fz.ts"]),
    ];
    for &(text, order) in cases {
        check_probe_order(ImportText::Js(text), order);
    }
    let paths = [
        "pkg/main.ts",
        "x.ts",
        "pkg/x.ts",
        "pkg/x.json",
        "pkg/x/z.ts",
    ];
    let map = candidates(&paths);
    for text in ["x", "x.ts", "../../x", "/x.ts", "./x.json", "..", "./x%2Fz"] {
        assert_eq!(
            resolve_specifier(&ImportText::Js(text), 0, &paths, &map),
            None,
            "{text}"
        );
    }
    assert_eq!(
        resolve_specifier(&ImportText::Js("./x"), paths.len(), &paths, &map),
        None
    );
}

#[test]
fn js_resolver_refuses_text_even_when_a_target_exists() {
    let long_name = format!("{}z", "é".repeat(127));
    let cases: [(&str, &str); 6] = [
        ("./x:z", "pkg/x:z.ts"),
        ("./x\\z", "pkg/x\\z.ts"),
        ("./x\u{0085}z", "pkg/x\u{0085}z.ts"),
        ("./&amp;", "pkg/&amp;.ts"),
        ("./&#x2f;", "pkg/&#x2f;.ts"),
        (&format!("./{long_name}"), &format!("pkg/{long_name}.ts")),
    ];
    check_refusals(
        "pkg/main.ts",
        &cases.map(|(text, target)| (ImportText::Js(text), target)),
    );
}

fn check_refusals(importer: &str, cases: &[(ImportText<'_>, &str)]) {
    let accepted: Vec<_> = cases
        .iter()
        .filter_map(|(text, target)| {
            let paths = [importer, *target];
            resolve_specifier(text, 0, &paths, &candidates(&paths))
                .map(|index| (text, paths[index]))
        })
        .collect();
    assert!(
        accepted.is_empty(),
        "refused specifiers resolved: {accepted:?}"
    );
}

fn check_probe_order(text: ImportText<'_>, order: &[&str]) {
    let paths: Vec<_> = ["pkg/main.ts"]
        .into_iter()
        .chain(order.iter().rev().copied())
        .collect();
    let mut map = candidates(&paths);
    for &first in order {
        let found = resolve_specifier(&text, 0, &paths, &map).map(|index| paths[index]);
        assert_eq!(found, Some(first), "{text:?}");
        map.remove(first);
    }
    assert_eq!(resolve_specifier(&text, 0, &paths, &map), None, "{text:?}");
}

#[test]
fn python_probe_order_and_root_rules() {
    for (module, probes) in [
        (
            "a.b",
            &[
                "a/b.py",
                "a/b/__init__.py",
                "src/a/b.py",
                "src/a/b/__init__.py",
                "a/b.pyi",
                "a/b/__init__.pyi",
                "src/a/b.pyi",
                "src/a/b/__init__.pyi",
            ][..],
        ),
        (
            ".a.b",
            &[
                "pkg/a/b.py",
                "pkg/a/b/__init__.py",
                "pkg/a/b.pyi",
                "pkg/a/b/__init__.pyi",
            ][..],
        ),
        (
            "..a",
            &["a.py", "a/__init__.py", "a.pyi", "a/__init__.pyi"][..],
        ),
        (".", &["pkg/__init__.py", "pkg/__init__.pyi"][..]),
    ] {
        check_probe_order(ImportText::PythonModule(module.into()), probes);
    }
    check_probe_order(
        ImportText::PythonPackageMember {
            prefix: ".".into(),
            name: "x".into(),
        },
        &[
            "pkg/x.py",
            "pkg/x/__init__.py",
            "pkg/x.pyi",
            "pkg/x/__init__.pyi",
            "pkg/__init__.py",
            "pkg/__init__.pyi",
        ],
    );
    let paths = [
        "pkg/main.py",
        "a.py",
        "src/pkg/a.py",
        "src/a.py",
        "pkg/__init__.py",
        "pkg/a.ts",
    ];
    for module in ["...a", ".a", "a.b"] {
        assert_eq!(
            resolve_specifier(
                &ImportText::PythonModule(module.into()),
                0,
                &paths,
                &candidates(&paths)
            ),
            None,
            "{module}"
        );
    }
}

#[test]
fn python_resolver_refuses_text_even_when_a_target_exists() {
    let cases = [
        ("a/b", "a/b.py"),
        ("/a", "/a.py"),
        (".a\\b", "pkg/a\\b.py"),
        ("a//b", "a//b.py"),
        ("a..b", "a//b.py"),
        ("a:b", "a:b.py"),
        ("a b", "a b.py"),
        ("a\u{0007}b", "a\u{0007}b.py"),
    ];
    check_refusals(
        "pkg/main.py",
        &cases.map(|(text, target)| (ImportText::PythonModule(text.into()), target)),
    );
}

#[test]
fn python_multiple_names_keep_only_explicit_edges_and_one_fallback_per_statement() {
    let source = "import a, a.b as c\nfrom a import b, other\nfrom . import (\n    attr,\n    x as y,\n    other,\n)\nfrom . import other; from . import attr\n";
    let imports =
        extract_specifiers(OracleLang::Python, &mut OracleScratch::new(), source).unwrap();
    assert!(!imports.has_syntax_error);
    let found: Vec<_> = imports
        .resolve(1, PATHS, &candidates(PATHS))
        .into_iter()
        .map(|edge| (edge.line, PATHS[edge.to]))
        .collect();
    assert_eq!(
        found,
        [
            (1, "a.py"),
            (1, "a/b.py"),
            (2, "a.py"),
            (4, "pkg/__init__.py"),
            (5, "pkg/x.py"),
            (8, "pkg/__init__.py"),
            (8, "pkg/__init__.py")
        ]
    );
}

#[test]
fn python_spaces_around_dots_do_not_change_path_probes() {
    let paths = ["pkg/inner/main.py", "a/b.py", "pkg/sub/mod.py", "pkg/x.py"];
    let source = "import a . b as c\nfrom . . sub . mod import name\nfrom . . import x as y\n";
    let imports =
        extract_specifiers(OracleLang::Python, &mut OracleScratch::new(), source).unwrap();
    assert!(!imports.has_syntax_error);
    let found: Vec<_> = imports
        .resolve(0, &paths, &candidates(&paths))
        .iter()
        .map(|edge| edge.to)
        .collect();
    assert_eq!(found, [1, 2, 3]);
}

#[test]
fn an_exact_js_target_precedes_the_ts_swap() {
    let paths = ["main.ts", "x.js", "x.ts"];
    let imports = extract_specifiers(
        OracleLang::TypeScript,
        &mut OracleScratch::new(),
        "import './x.js';",
    )
    .unwrap();
    let edges = imports.resolve(0, &paths, &candidates(&paths));
    assert_eq!(edges, [edge(0, 1, ImportKind::Value)]);
}

#[test]
fn dynamic_calls_and_future_statements_are_not_specifiers() {
    for (lang, source) in [
        (
            OracleLang::JavaScript,
            "require('./x'); import('./x'); const s = './x';",
        ),
        (
            OracleLang::Python,
            "importlib.import_module('a')\n__import__('a')\nexec('import a')\n'a'\nfrom __future__ import annotations\n",
        ),
    ] {
        let imports = extract_specifiers(lang, &mut OracleScratch::new(), source).unwrap();
        assert!(!imports.has_syntax_error);
        assert!(imports.specifiers.is_empty(), "{source}");
    }
}

#[test]
fn js_text_requires_one_literal_fragment_and_counts_distinct_rejections() {
    let fits = format!("./{}", "é".repeat(127));
    let long = format!("{fits}a");
    for lang in [
        OracleLang::JavaScript,
        OracleLang::TypeScript,
        OracleLang::Tsx,
    ] {
        let source = format!(
            "import '';\nimport './x\\n';\nimport '/abs';\nimport './a:b';\nimport './a\tb';\nimport './a\0b';\nimport './a\u{0085}b';\nimport '{fits}';\nimport '{long}';\nimport './%2E';\nimport './&amp;';\nimport './&#x2f;';\nimport './x&y';\n"
        );
        let imports = extract_specifiers(lang, &mut OracleScratch::new(), &source).unwrap();
        let outcomes: Vec<_> = imports
            .specifiers
            .iter()
            .map(|spec| (spec.line, &spec.text))
            .collect();
        use SpecifierRejection::*;
        assert_eq!(
            outcomes,
            [
                (1, &Err(Shape)),
                (2, &Err(Shape)),
                (3, &Err(Refused)),
                (4, &Err(Refused)),
                (5, &Err(Refused)),
                (6, &Err(Refused)),
                (7, &Err(Refused)),
                (8, &Ok(ImportText::Js(&fits))),
                (9, &Err(Dropped)),
                (10, &Ok(ImportText::Js("./%2E"))),
                (11, &Err(Shape)),
                (12, &Err(Shape)),
                (13, &Ok(ImportText::Js("./x&y"))),
            ],
            "{lang}"
        );
    }
}

fn edge(from: usize, to: usize, kind: ImportKind) -> ImportEdge {
    ImportEdge {
        from,
        to,
        line: 1,
        kind,
    }
}

#[test]
fn group_pass_matches_mutual_reachability_on_small_graphs() {
    let mut state = 0x1234_5678u32;
    for nodes in 1..=6 {
        for _ in 0..96 {
            let mut edges = Vec::new();
            for from in 0..nodes {
                for to in 0..nodes {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    match state >> 29 {
                        0 => edges.push(edge(from, to, ImportKind::Type)),
                        1 => edges.push(edge(from, to, ImportKind::Value)),
                        2 => {
                            edges.push(edge(from, to, ImportKind::Load));
                            edges.push(edge(from, to, ImportKind::Local));
                        }
                        _ => {}
                    }
                }
            }
            let expected = reachability_groups(nodes, &edges);
            let actual = cycle_groups(nodes, &edges).unwrap();
            assert_eq!(actual, expected, "{nodes} nodes, {edges:?}");
        }
    }
}

fn reachability_groups(nodes: usize, edges: &[ImportEdge]) -> CycleReport {
    let closure = |load_time: bool| {
        let mut reach = vec![vec![false; nodes]; nodes];
        for edge in edges {
            if !load_time || matches!(edge.kind, ImportKind::Value | ImportKind::Load) {
                reach[edge.from][edge.to] = true;
            }
        }
        for mid in 0..nodes {
            for from in 0..nodes {
                for to in 0..nodes {
                    reach[from][to] |= reach[from][mid] && reach[mid][to];
                }
            }
        }
        reach
    };
    let reach = closure(false);
    let live = closure(true);
    let mut groups = Vec::new();
    for (node, neighbors) in reach.iter().enumerate() {
        let members: Vec<_> = (0..nodes)
            .filter(|&other| neighbors[other] && reach[other][node])
            .collect();
        if members.len() >= 2 && members.first() == Some(&node) {
            let load_time = members.iter().any(|&member| live[member][member]);
            groups.push(CycleGroup { members, load_time });
        }
    }
    let self_edges = edges
        .iter()
        .copied()
        .filter(|edge| edge.from == edge.to)
        .collect();
    CycleReport { groups, self_edges }
}

#[test]
fn a_load_time_self_edge_can_make_a_larger_group_load_time() {
    use ImportKind::*;
    let mut edges = vec![
        edge(0, 1, Type),
        edge(1, 0, Value),
        edge(1, 1, TypeChecking),
        edge(2, 2, Load),
    ];
    let off = cycle_groups(3, &edges).unwrap();
    assert_eq!(
        off.groups,
        [CycleGroup {
            members: vec![0, 1],
            load_time: false
        }]
    );
    assert_eq!(off.self_edges, &edges[2..]);
    edges.push(edge(0, 0, Load));
    let on = cycle_groups(3, &edges).unwrap();
    assert_eq!(
        on.groups,
        [CycleGroup {
            members: vec![0, 1],
            load_time: true
        }]
    );
    assert_eq!(on.self_edges, &edges[2..]);
}

#[test]
fn group_pass_handles_the_budget_and_rejects_out_of_range_input() {
    let nodes = 2_048;
    assert_eq!(cycle_groups(0, &[]).unwrap().groups, []);
    let edges: Vec<_> = (0..nodes)
        .map(|from| edge(from, (from + 1) % nodes, ImportKind::Value))
        .collect();
    let report = cycle_groups(nodes, &edges).unwrap();
    assert_eq!(report.groups.len(), 1);
    assert!(report.groups[0].members.iter().copied().eq(0..nodes));
    assert!(report.groups[0].load_time);
    assert!(report.self_edges.is_empty());
    assert!(cycle_groups(nodes + 1, &edges).is_err());
    for invalid in [
        edge(nodes, 0, ImportKind::Value),
        edge(0, nodes, ImportKind::Type),
    ] {
        assert!(cycle_groups(nodes, &[edges[0], invalid]).is_err());
    }
}

#[test]
fn a_pin_has_one_reusable_report_per_supported_file() {
    let mut scratch = OracleScratch::new();
    let pinned = [
        (OracleLang::JavaScript, "import 'x';"),
        (OracleLang::TypeScript, "import type X from './x';"),
        (OracleLang::Tsx, "export * from './x';"),
        (OracleLang::Python, "# no imports\n"),
    ];
    let reports: Vec<_> = pinned
        .iter()
        .map(|&(lang, source)| extract_specifiers(lang, &mut scratch, source).unwrap())
        .collect();
    let counts: Vec<_> = reports
        .iter()
        .map(|report| report.specifiers.len())
        .collect();
    assert_eq!(counts, [1, 1, 1, 0]);

    let paths = ["pkg/main.ts", "pkg/x.ts"];
    let map = candidates(&paths);
    let report = &reports[1];
    assert!(!report.has_syntax_error);
    for attempt in 1..=2 {
        assert_eq!(
            report.resolve(0, &paths, &map),
            [edge(0, 1, ImportKind::Type)],
            "resolution {attempt}"
        );
    }
    assert!(extract_specifiers(OracleLang::Rust, &mut scratch, "").is_err());
}
