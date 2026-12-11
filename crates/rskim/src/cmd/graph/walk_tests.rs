use std::path::Path;

use super::*;
use crate::cmd::graph::build::{self, EdgeRole, Family, Limits as BuildLimits, UseQuery};
use crate::cmd::graph::seeds::SeedSet;
use crate::cmd::search::universe::Read;

fn graph(files: &[(&str, &str)]) -> Graph {
    build_graph(
        files,
        build::Extract::Calls(build::QueryNames::callers("target")),
    )
}

fn build_graph(files: &[(&str, &str)], extract: build::Extract<'_>) -> Graph {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let paths: Vec<_> = files.iter().map(|(path, _)| Path::new(path)).collect();
    build::build(
        &paths,
        &|i| Read::Text(files[i].1.to_owned()),
        extract,
        BuildLimits::default(),
        &pool,
    )
}

const IMPACT_FILES: &[(&str, &str)] = &[
    (
        "a.rs",
        "fn call() { target(); }\nfn refer() { let _ = target; }\nfn outer() { call(); refer(); }\nfn start() { outer(); }\nfn target() {}",
    ),
    (
        "b.ts",
        "import { target } from './pkg';\nconst value = target;\nclass C { field = target; }\nfunction refer() {}\nfunction outer() { refer(); }",
    ),
    ("c.py", "def use():\n    target()\n"),
];

#[test]
fn impact_keeps_callers_sites_at_each_depth_and_adds_seed_uses() {
    let calls = graph(IMPACT_FILES);
    let seeds = SeedSet::name(Name::new("target", 6).unwrap());
    let uses = build_graph(
        IMPACT_FILES,
        build::Extract::CallsAndUses(UseQuery {
            seeds: &seeds,
            mode: build::ImpactMode::Name,
        }),
    );
    for depth in 1..=3 {
        let legacy = callers(&calls, "target", depth, Limits::default()).unwrap();
        let result = impact(
            &uses,
            SeedSet::name(Name::new("target", 6).unwrap()),
            depth,
            Limits::default(),
        );
        assert!(!legacy.cut() && !result.cut());
        let site = |row: &WalkedEdge<'_>| (row.edge.file, row.edge.line, row.edge.column);
        let call_sites = |walk: &Walk<'_>| {
            walk.hops[0]
                .edges
                .iter()
                .filter(|row| row.edge.role == EdgeRole::Call)
                .map(site)
                .collect::<Vec<_>>()
        };
        assert_eq!(call_sites(&result), call_sites(&legacy));
        let all_sites: BTreeSet<_> = result
            .hops
            .iter()
            .flat_map(|hop| hop.edges.iter().map(site))
            .collect();
        assert!(
            legacy
                .hops
                .iter()
                .flat_map(|hop| hop.edges.iter().map(site))
                .all(|row| all_sites.contains(&row))
        );
        assert_eq!(
            result.hops[0]
                .edges
                .iter()
                .filter(|row| row.edge.role != EdgeRole::Call)
                .count(),
            4
        );
    }
}

#[test]
fn impact_follows_only_callable_holders_in_the_same_family() {
    let seeds = SeedSet::name(Name::new("target", 6).unwrap());
    let graph = build_graph(
        IMPACT_FILES,
        build::Extract::CallsAndUses(UseQuery {
            seeds: &seeds,
            mode: build::ImpactMode::Name,
        }),
    );
    let result = impact(&graph, seeds, 2, Limits::default());
    let first: BTreeSet<_> = result.hops[0]
        .edges
        .iter()
        .map(|site| site.key.family)
        .collect();
    assert_eq!(
        first,
        BTreeSet::from([Family::Rust, Family::JavaScript, Family::Python])
    );
    let second: Vec<_> = result.hops[1]
        .edges
        .iter()
        .map(|site| {
            (
                site.edge.role,
                site.key.family,
                site.key.namespace,
                site.key.name.as_str(),
            )
        })
        .collect();
    assert_eq!(
        second,
        [
            (EdgeRole::Call, Family::Rust, Namespace::Function, "call"),
            (EdgeRole::Call, Family::Rust, Namespace::Function, "refer"),
        ]
    );
}

fn summary(hop: &Hop<'_>) -> (usize, usize, usize, usize) {
    (
        hop.edges.len(),
        hop.hidden(),
        hop.names_expanded,
        hop.names_not_expanded,
    )
}

#[test]
fn holders_in_different_files_or_at_different_lines_are_distinct_nodes() {
    let graph = graph(&[
        (
            "a.rs",
            "fn same() { target(); target(); }\nfn same() { target(); }",
        ),
        ("b.rs", "fn same() { target(); }"),
    ]);
    let result = callers(&graph, "target", 2, Limits::default()).unwrap();
    assert_eq!(result.nodes_visited, 3);
    assert_eq!(summary(&result.hops[0]), (4, 0, 1, 0));
    assert_eq!(summary(&result.hops[1]), (0, 0, 1, 0));
    assert!(result.hops[0].edges.iter().all(|site| !site.back_edge));
}

#[test]
fn a_later_hop_assigns_only_to_a_holder_in_its_own_file() {
    let graph = graph(&[
        ("a.rs", "fn bridge() {}\nfn start() { bridge(); }"),
        (
            "b.rs",
            "fn bridge() { target(); }\nfn other() { bridge(); }",
        ),
    ]);
    let result = callers(&graph, "target", 2, Limits::default()).unwrap();
    let assignments: Vec<_> = result.hops[1]
        .edges
        .iter()
        .map(|site| (site.edge.file, site.definition))
        .collect();
    assert_eq!(assignments, [(0, None), (1, Some(1))]);
}

#[test]
fn container_and_file_scope_callers_are_listed_but_terminal() {
    let graph = graph(&[
        (
            "a.py",
            "class Box:\n    target()\ntarget()\ndef wrong():\n    Box()\ndef right():\n    target()\ndef outer():\n    right()\n",
        ),
        (
            "a.rs",
            "impl Box { const ITEM: u8 = target(); }\nfn wrong() { Box(); }",
        ),
    ]);
    let result = callers(&graph, "target", 2, Limits::default()).unwrap();
    let holders: Vec<_> = result.hops[0]
        .edges
        .iter()
        .map(|site| site.edge.holder.as_ref().map(|holder| holder.callable))
        .collect();
    // The shared declaration extractor has no holder for this Rust impl body.
    assert_eq!(holders, [None, Some(false), None, Some(true)]);
    assert_eq!(summary(&result.hops[1]), (1, 0, 1, 0));
    assert_eq!(result.hops[1].edges[0].key.name.as_str(), "right");
}

#[test]
fn self_calls_and_two_step_cycles_list_each_back_edge_once() {
    let graph = graph(&[(
        "a.rs",
        "fn target() { target(); next(); }\nfn next() { target(); }",
    )]);
    let result = callers(&graph, "target", 3, Limits::default()).unwrap();
    assert_eq!(result.hops.len(), 2);
    assert_eq!(
        result
            .hops
            .iter()
            .map(|hop| hop.back_edges)
            .collect::<Vec<_>>(),
        [1, 1]
    );
    assert_eq!(
        result
            .hops
            .iter()
            .flat_map(|hop| &hop.edges)
            .filter(|edge| edge.back_edge)
            .count(),
        2
    );
    assert_eq!(result.edges_walked, 3);
}

#[test]
fn hop_one_separates_families_and_namespaces_and_later_hops_keep_the_family() {
    let graph = graph(&[
        (
            "a.rs",
            "fn target() { target!(); }\nfn bridge() { target(); }\nfn rust() { bridge(); bridge!(); }",
        ),
        ("a.ts", "function bridge() { target(); }"),
        ("b.tsx", "function view() { bridge(); }"),
        ("c.js", "function script() { bridge(); }"),
        ("d.py", "def wrong():\n    bridge()\n"),
    ]);
    let result = callers(&graph, "target", 2, Limits::default()).unwrap();
    let keys = |hop: usize| {
        result.hops[hop]
            .edges
            .iter()
            .map(|site| (site.key.family, site.key.namespace, site.key.name.as_str()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        keys(0),
        [
            (Family::Rust, Namespace::Function, "target"),
            (Family::Rust, Namespace::Macro, "target"),
            (Family::JavaScript, Namespace::Function, "target"),
        ]
    );
    assert_eq!(
        keys(1),
        [
            (Family::Rust, Namespace::Function, "bridge"),
            (Family::JavaScript, Namespace::Function, "bridge"),
            (Family::JavaScript, Namespace::Function, "bridge"),
        ]
    );
}

#[test]
fn walk_caps_at_the_boundary_cut_only_the_edges_they_hide() {
    let graph = graph(&[(
        "a.rs",
        "fn a() { target(); target(); }\nfn b() { target(); }\nfn both() { a(); b(); }",
    )]);
    let at = Limits {
        names_per_hop: 2,
        nodes: 3,
        edges: 5,
    };
    let whole = callers(&graph, "target", 2, at).unwrap();
    assert!(!whole.cut());
    assert_eq!((whole.nodes_visited, whole.edges_walked), (3, 5));
    assert_eq!(summary(&whole.hops[0]), (3, 0, 1, 0));
    assert_eq!(summary(&whole.hops[1]), (2, 0, 2, 0));

    let names = callers(
        &graph,
        "target",
        2,
        Limits {
            names_per_hop: 1,
            ..at
        },
    )
    .unwrap();
    assert!(names.cut());
    assert_eq!(summary(&names.hops[1]), (1, 1, 1, 1));
    assert_eq!(names.hops[1].hidden_names, 1);

    let nodes = callers(&graph, "target", 2, Limits { nodes: 2, ..at }).unwrap();
    assert!(nodes.cut());
    assert_eq!(summary(&nodes.hops[1]), (0, 2, 2, 0));
    assert_eq!(nodes.hops[1].hidden_nodes, 2);

    let edges = callers(&graph, "target", 2, Limits { edges: 4, ..at }).unwrap();
    assert!(edges.cut());
    assert_eq!(summary(&edges.hops[1]), (1, 1, 2, 0));
    assert_eq!(edges.hops[1].hidden_edges, 1);
}

#[test]
fn a_key_cut_from_one_hop_does_not_return_in_the_next_hop() {
    let graph = graph(&[
        ("a.rs", "fn a() { target(); }\nfn b() { target(); }"),
        ("b.rs", "fn b() { a(); }\nfn outer() { b(); }"),
    ]);
    let result = callers(
        &graph,
        "target",
        3,
        Limits {
            names_per_hop: 1,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(result.hops.len(), 2);
    assert_eq!(summary(&result.hops[1]), (1, 1, 1, 1));
}

#[test]
fn a_container_cannot_prevent_expansion_of_a_callable_at_the_same_node() {
    let graph = graph(&[(
        "a.ts",
        "class Box { static value = target(); } function Box() { target(); }\nfunction outer() { Box(); }",
    )]);
    let result = callers(&graph, "target", 2, Limits::default()).unwrap();
    assert_eq!(result.nodes_visited, 2);
    assert_eq!(result.hops[1].edges[0].key.name.as_str(), "Box");
}

#[test]
fn a_long_holder_is_a_hidden_edge_even_when_its_key_has_no_other_edges() {
    let graph = graph(&[("a.rs", &format!("fn {}() {{ target(); }}", "x".repeat(257)))]);
    let result = callers(&graph, "target", 2, Limits::default()).unwrap();
    assert!(result.cut());
    assert_eq!(summary(&result.hops[0]), (0, 1, 1, 0));
    assert_eq!(result.hops[0].hidden_long_holders, 1);
}

fn deep_graph(nodes: usize) -> Graph {
    let mut graph = Graph::default();
    for i in 0..nodes {
        let name = |n| Name::new(&format!("n{n}"), 256).unwrap();
        graph.edges.insert(
            Key {
                family: Family::Rust,
                namespace: Namespace::Function,
                name: name(i),
            },
            vec![Edge {
                role: build::EdgeRole::Call,
                file: 0,
                line: i as u32 + 1,
                column: 1,
                definition: None,
                holder: Some(build::Holder {
                    name: name(i + 1),
                    first_line: i as u32 + 1,
                    callable: true,
                }),
            }],
        );
    }
    graph
}

#[test]
fn impact_excludes_uses_of_a_key_first_reached_at_hop_two() {
    let mut graph = deep_graph(2);
    let key = Key {
        family: Family::Rust,
        namespace: Namespace::Function,
        name: Name::new("n1", 2).unwrap(),
    };
    graph.uses.insert(
        key.clone(),
        vec![Edge {
            role: EdgeRole::Ref,
            file: 0,
            line: 3,
            column: 1,
            definition: None,
            holder: None,
        }],
    );
    graph.long_use_holders.insert(key, 1);
    let seeds = SeedSet::name(Name::new("n0", 2).unwrap());
    let result = impact(&graph, seeds, 2, Limits::default());
    let hop = &result.hops[1];
    let rows: Vec<_> = hop
        .edges
        .iter()
        .map(|site| (site.key.name.as_str(), site.edge.role, site.edge.line))
        .collect();
    assert_eq!(rows, [("n1", EdgeRole::Call, 2)]);
    assert_eq!(hop.hidden_long_holders, 0);
}

#[test]
fn a_deep_chain_walks_on_a_small_stack() {
    const NODES: usize = 100_001;
    let graph = deep_graph(NODES);
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let result = callers(
                &graph,
                "n0",
                NODES,
                Limits {
                    names_per_hop: 1,
                    edges: NODES,
                    nodes: NODES,
                },
            )
            .unwrap();
            assert!(!result.cut());
            assert_eq!(
                (result.hops.len(), result.nodes_visited, result.edges_walked),
                (NODES, NODES, NODES)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

fn query<'a>(graph: &'a Graph, from: &str, limits: Limits) -> PathWalk<'a> {
    path(graph, &[Path::new("a.rs")], from, "target", limits).unwrap()
}

#[test]
fn path_ties_use_path_then_line_from_the_caller_end() {
    // File indices and callee key order both differ from the required order.
    let files = [
        ("z.rs", "fn start() { leaf_a(); }\nfn start() { leaf_z(); }"),
        (
            "a.rs",
            "fn start() { leaf_z(); }\nfn start() { leaf_a(); }\nfn leaf_a() { target(); }",
        ),
        (
            "b.rs",
            "fn leaf_z() { target(); }\nfn leaf_z() { target(); }",
        ),
    ];
    let graph = graph(&files);
    let paths = files.map(|(p, _)| Path::new(p));
    let chain = path(&graph, &paths, "start", "target", Limits::default())
        .unwrap()
        .chain
        .unwrap();
    let sites: Vec<_> = chain
        .edges
        .iter()
        .map(|site| {
            (
                paths[site.edge.file],
                site.edge.line,
                site.key.name.as_str(),
            )
        })
        .collect();
    assert_eq!(
        sites,
        [
            (Path::new("a.rs"), 1, "leaf_z"),
            (Path::new("b.rs"), 1, "target")
        ]
    );
    assert_eq!(chain.other_chains, 5);
    assert!(!chain.other_chains_capped);
    assert!(chain.name_only);
}

#[test]
fn path_breaks_same_line_ties_by_the_rest_of_the_chain() {
    let graph = graph(&[(
        "a.rs",
        "fn start() { late(); early(); }\nfn early() { target(); }\nfn late() { target(); }",
    )]);
    let chain = query(&graph, "start", Limits::default()).chain.unwrap();
    assert_eq!(chain.edges[0].key.name.as_str(), "early");
    assert_eq!(chain.edges[1].edge.line, 2);
    assert_eq!(chain.other_chains, 1);
}

#[test]
fn path_stops_at_the_first_matching_layer_and_marks_assigned_chains() {
    let graph = graph(&[(
        "a.rs",
        "fn target() {}\nfn start() { bridge(); target(); }\nfn bridge() { target(); }",
    )]);
    let result = query(&graph, "start", Limits::default());
    let chain = result.chain.unwrap();
    assert_eq!(result.walk.hops.len(), 1);
    assert_eq!(chain.edges.len(), 1);
    assert_eq!(chain.edges[0].edge.definition, Some(1));
    assert!(!chain.name_only);
    assert_eq!(chain.other_chains, 0);
}

#[test]
fn path_uses_all_target_namespaces_and_does_not_cross_families() {
    let graph = graph(&[
        (
            "a.rs",
            "fn bridge() { target!(); }\nfn rust() { bridge!(); bridge(); }",
        ),
        ("b.py", "def wrong():\n    bridge()\n"),
        ("c.ts", "function js() { target(); }"),
    ]);
    let paths = ["a.rs", "b.py", "c.ts"].map(Path::new);
    let run = |from| path(&graph, &paths, from, "target", Limits::default()).unwrap();
    let rust = run("rust").chain.unwrap();
    assert_eq!(rust.edges.len(), 2);
    assert_eq!(rust.edges[0].key.family, Family::Rust);
    assert_eq!(rust.edges[0].key.namespace, Namespace::Function);
    assert_eq!(rust.edges[1].key.namespace, Namespace::Macro);
    assert_eq!(rust.other_chains, 0);
    assert_eq!(
        run("js").chain.unwrap().edges[0].key.family,
        Family::JavaScript
    );
    assert!(run("wrong").chain.is_none());
}

#[test]
fn path_ends_at_a_named_container_but_does_not_walk_through_it() {
    let graph = graph(&[(
        "a.py",
        "target()\nclass Box:\n    target()\ndef outer():\n    Box()\n",
    )]);
    let chain = query(&graph, "Box", Limits::default()).chain.unwrap();
    assert_eq!(chain.edges[0].edge.line, 3);
    assert_eq!(chain.other_chains, 0);
    assert!(query(&graph, "outer", Limits::default()).chain.is_none());
}

#[test]
fn path_finds_three_hops_but_does_not_expand_the_fourth() {
    let graph = graph(&[(
        "a.rs",
        "fn a() { target(); }\nfn b() { a(); }\nfn c() { b(); }\nfn d() { c(); }",
    )]);
    let at = query(&graph, "c", Limits::default());
    assert_eq!(at.chain.unwrap().edges.len(), MAX_DEPTH);
    let beyond = query(&graph, "d", Limits::default());
    assert_eq!(beyond.walk.hops.len(), MAX_DEPTH);
    assert!(beyond.chain.is_none());
    assert!(!beyond.walk.cut());
}

#[test]
fn path_keeps_class_b_cuts_with_or_without_a_chain() {
    let graph = graph(&[(
        "a.rs",
        "fn a() { target(); }\nfn b() { target(); }\nfn start() { a(); b(); }",
    )]);
    let no_cut = Limits {
        names_per_hop: 2,
        nodes: 3,
        edges: 4,
    };
    for limits in [
        Limits {
            names_per_hop: 1,
            ..no_cut
        },
        Limits { nodes: 2, ..no_cut },
        Limits { edges: 3, ..no_cut },
    ] {
        let result = query(&graph, "start", limits);
        assert_eq!(result.chain.is_some(), limits.nodes == no_cut.nodes);
        assert!(result.walk.cut());
        let check =
            super::super::complete::check(&graph, &result.walk, Default::default(), None, |_| {
                panic!("no class A reads")
            });
        assert!(!check.complete);
    }
}

#[test]
fn path_passes_only_expanded_names_to_the_completeness_check() {
    use super::super::complete;
    use crate::cmd::search::roles::Unlabelled;

    let mut graph = graph(&[(
        "a.rs",
        "fn bridge() { target(); }\nfn start() { bridge(); }",
    )]);
    graph.unparsed.push((
        build::FileStamp {
            index: 1,
            stamp: build::Stamp { len: 12, digest: 0 },
        },
        Unlabelled::Budget.into(),
    ));
    let result = query(&graph, "start", Limits::default());
    assert!(result.chain.is_some());
    for (text, expected) in [
        ("(target)", false),
        ("(bridge)", false),
        ("start bridge_v2", true),
    ] {
        let check = complete::check(&graph, &result.walk, Default::default(), None, |index| {
            assert_eq!(index, 1);
            Read::Text(text.into())
        });
        assert_eq!(check.complete, expected, "{text}");
    }
}

#[test]
fn path_marks_a_long_holder_as_hidden_without_a_visible_edge() {
    let name = "x".repeat(257);
    let graph = graph(&[("a.rs", &format!("fn {name}() {{ target(); }}"))]);
    let result = query(&graph, "start", Limits::default());
    assert!(result.chain.is_none());
    assert_eq!(result.walk.hops[0].hidden_long_holders, 1);
    assert!(result.walk.hops[0].edges.is_empty());
    assert!(result.walk.cut());
}

fn add_sites(graph: &mut Graph, caller: &str, callee: &str, count: usize) {
    let name = |s| Name::new(s, 256).unwrap();
    let sites = graph
        .edges
        .entry(Key {
            family: Family::Rust,
            namespace: Namespace::Function,
            name: name(callee),
        })
        .or_default();
    let holder = name(caller);
    sites.extend((0..count).map(|i| Edge {
        role: build::EdgeRole::Call,
        file: 0,
        line: 1,
        column: (i + 1) as u32,
        definition: None,
        holder: Some(Holder {
            name: holder.clone(),
            first_line: 1,
            callable: true,
        }),
    }));
}

#[test]
fn path_distinguishes_the_exact_chain_cap_from_one_past_it() {
    let mut graph = Graph::default();
    let width = MAX_CHAINS_COUNTED.isqrt();
    add_sites(&mut graph, "bridge", "target", width);
    add_sites(&mut graph, "start", "bridge", MAX_CHAINS_COUNTED / width);
    // Both cases stop at hop two. Add a second branch for any remainder.
    add_sites(&mut graph, "single", "target", 1);
    let remainder = MAX_CHAINS_COUNTED % width;
    add_sites(&mut graph, "start", "single", remainder);
    for capped in [false, true] {
        if capped {
            add_sites(&mut graph, "start", "single", 1);
        }
        let result = query(&graph, "start", Limits::default());
        let chain = result.chain.unwrap();
        assert_eq!(chain.other_chains, MAX_CHAINS_COUNTED - 1);
        assert_eq!(chain.other_chains_capped, capped);
        assert!(!result.walk.cut());
    }
}

#[test]
fn path_counts_a_diamond_lattice_without_enumerating_chains() {
    const LAYERS: usize = 40;
    let mut graph = Graph::default();
    let names = |layer| [format!("left{layer}"), format!("right{layer}")];
    for name in names(0) {
        add_sites(&mut graph, &name, "target", 1);
    }
    for layer in 1..LAYERS {
        for caller in names(layer) {
            for callee in names(layer - 1) {
                add_sites(&mut graph, &caller, &callee, 1);
            }
        }
    }
    for name in names(LAYERS - 1) {
        add_sites(&mut graph, "start", &name, 1);
    }
    let result = path_with_depth(
        &graph,
        &[Path::new("a.rs")],
        "start",
        "target",
        LAYERS + 1,
        Limits::default(),
    )
    .unwrap();
    let chain = result.chain.unwrap();
    assert_eq!(chain.edges.len(), LAYERS + 1);
    assert_eq!(chain.other_chains, MAX_CHAINS_COUNTED - 1);
    assert!(chain.other_chains_capped);
    assert_eq!(result.walk.edges_walked, 4 * LAYERS);
    assert!(!result.walk.cut());
}

#[test]
fn path_walks_and_recovers_a_long_chain_on_a_small_stack() {
    const NODES: usize = 100_001;
    let graph = deep_graph(NODES);
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let result = path_with_depth(
                &graph,
                &[Path::new("a.rs")],
                &format!("n{NODES}"),
                "n0",
                NODES,
                Limits {
                    names_per_hop: 1,
                    edges: NODES,
                    nodes: NODES,
                },
            )
            .unwrap();
            let chain = result.chain.unwrap();
            assert_eq!(chain.edges.len(), NODES);
            assert_eq!(chain.edges[0].edge.line as usize, NODES);
            assert_eq!(chain.edges[NODES - 1].edge.line, 1);
            assert_eq!(chain.other_chains, 0);
            assert!(!result.walk.cut());
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_seed_holder_does_not_repeat_seed_uses_at_later_hops() {
    let seeds = SeedSet::from_query("target").unwrap();
    let graph = build_graph(
        &[(
            "a.rs",
            "fn target() { let _ = target; }\nfn bridge() { target(); }\nfn outer() { bridge(); }",
        )],
        build::Extract::CallsAndUses(UseQuery {
            seeds: &seeds,
            mode: build::ImpactMode::Name,
        }),
    );
    let result = impact(&graph, seeds, 3, Limits::default());
    let rows: Vec<Vec<_>> = result
        .hops
        .iter()
        .map(|hop| {
            hop.edges
                .iter()
                .map(|site| (site.key.name.as_str(), site.edge.role, site.back_edge))
                .collect()
        })
        .collect();
    assert_eq!(
        rows,
        [
            vec![
                ("target", EdgeRole::Call, false),
                ("target", EdgeRole::Ref, true)
            ],
            vec![("bridge", EdgeRole::Call, false)],
            vec![],
        ]
    );
}

fn path_graph(files: &[(&str, &str)], seeds: &SeedSet) -> Graph {
    build_graph(
        files,
        build::Extract::CallsAndUses(UseQuery {
            seeds,
            mode: build::ImpactMode::Path(build::TargetFile {
                index: 0,
                stamp: build::Stamp::of(files[0].1),
                family: Family::Rust,
            }),
        }),
    )
}

fn role_sites<'a>(hop: &Hop<'a>) -> Vec<(usize, &'a str, EdgeRole)> {
    hop.edges
        .iter()
        .map(|site| (site.edge.file, site.key.name.as_str(), site.edge.role))
        .collect()
}

#[test]
fn impact_path_spends_hop_one_limits_only_on_eligible_sites() {
    let files = [
        ("a.rs", "fn target() { target!(); target(); }"),
        ("b.py", "target()"),
        ("c.rs", "fn run() { target(); let _ = target; }"),
    ];
    let seeds = SeedSet::from_query("target").unwrap();
    let graph = path_graph(&files, &seeds);
    let walk = impact(
        &graph,
        seeds,
        1,
        Limits {
            names_per_hop: 1,
            edges: 2,
            nodes: 1,
        },
    );
    assert_eq!(
        role_sites(&walk.hops[0]),
        [(2, "target", EdgeRole::Call), (2, "target", EdgeRole::Ref)]
    );
    assert!(!walk.cut());
    assert_eq!(walk.edges_walked, 2);
}

#[test]
fn impact_path_follows_a_callback_once_even_if_its_holder_is_a_seed() {
    for bridge_is_seed in [false, true] {
        let target = if bridge_is_seed {
            "fn target() { bridge(); } fn bridge() {}"
        } else {
            "fn target() { bridge(); }"
        };
        let files = [
            ("a.rs", target),
            (
                "b.rs",
                "fn bridge() { let _ = target; } fn outer() { bridge(); }",
            ),
        ];
        let seeds = scan_rust_target(target);
        let graph = path_graph(&files, &seeds);
        let walk = impact(&graph, seeds, 3, Limits::default());
        let mut first = Vec::new();
        if bridge_is_seed {
            first.push((1, "bridge", EdgeRole::Call));
        }
        first.push((1, "target", EdgeRole::Ref));
        assert_eq!(role_sites(&walk.hops[0]), first);
        let mut second = vec![(0, "bridge", EdgeRole::Call)];
        if !bridge_is_seed {
            second.push((1, "bridge", EdgeRole::Call));
        }
        assert_eq!(role_sites(&walk.hops[1]), second);
        assert!(walk.hops.iter().skip(2).all(|hop| hop.edges.is_empty()));
        assert_eq!(walk.edges_walked, 3);
    }
}

fn scan_rust_target(text: &str) -> SeedSet {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.rs"), text).unwrap();
    let source = super::super::read::GraphSource::open(
        Some(dir.path()),
        &rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap(),
    )
    .unwrap();
    super::super::seeds::seeds(&source, source.target("a.rs").unwrap())
        .unwrap()
        .select()
        .0
}

#[test]
fn impact_path_defers_target_hidden_holders_and_ignores_other_families() {
    let long = "h".repeat(257);
    let target = format!("fn seed() {{ bridge(); }} fn bridge() {{}} fn {long}() {{ bridge(); }}");
    let foreign = format!("def {long}():\n    bridge()");
    let files = [
        ("a.rs", target.as_str()),
        ("b.rs", "fn bridge() { seed(); } fn other() { bridge(); }"),
        ("c.py", foreign.as_str()),
    ];
    let seeds = scan_rust_target(&target);
    let graph = path_graph(&files, &seeds);
    let walk = impact(&graph, seeds, 2, Limits::default());
    assert_eq!(walk.hops[0].hidden_long_holders, 0);
    assert_eq!(
        role_sites(&walk.hops[0]),
        [(1, "bridge", EdgeRole::Call), (1, "seed", EdgeRole::Call)]
    );
    assert_eq!(walk.hops[1].hidden_long_holders, 1);
    assert_eq!(role_sites(&walk.hops[1]), [(0, "bridge", EdgeRole::Call)]);
}
