use std::path::Path;

use super::*;
use crate::cmd::graph::build::{self, Family, Limits as BuildLimits};
use crate::cmd::search::universe::Read;

fn graph(files: &[(&str, &str)]) -> Graph {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    let paths: Vec<_> = files.iter().map(|(path, _)| Path::new(path)).collect();
    build::build(
        &paths,
        &|i| Read::Text(files[i].1.to_owned()),
        "target",
        BuildLimits::default(),
        &pool,
    )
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
    let result = callers(&graph, "target", 2, Limits::default());
    assert_eq!(result.nodes_visited, 3);
    assert_eq!(summary(&result.hops[0]), (4, 0, 1, 0));
    assert_eq!(summary(&result.hops[1]), (0, 0, 1, 0));
    assert!(result.hops[0].edges.iter().all(|site| !site.back_edge));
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
    let result = callers(&graph, "target", 2, Limits::default());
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
    let result = callers(&graph, "target", 3, Limits::default());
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
    let result = callers(&graph, "target", 2, Limits::default());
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
    let whole = callers(&graph, "target", 2, at);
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
    );
    assert!(names.cut());
    assert_eq!(summary(&names.hops[1]), (1, 1, 1, 1));
    assert_eq!(names.hops[1].hidden_names, 1);

    let nodes = callers(&graph, "target", 2, Limits { nodes: 2, ..at });
    assert!(nodes.cut());
    assert_eq!(summary(&nodes.hops[1]), (0, 2, 2, 0));
    assert_eq!(nodes.hops[1].hidden_nodes, 2);

    let edges = callers(&graph, "target", 2, Limits { edges: 4, ..at });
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
    );
    assert_eq!(result.hops.len(), 2);
    assert_eq!(summary(&result.hops[1]), (1, 1, 1, 1));
}

#[test]
fn a_container_cannot_prevent_expansion_of_a_callable_at_the_same_node() {
    let graph = graph(&[(
        "a.ts",
        "class Box { static value = target(); } function Box() { target(); }\nfunction outer() { Box(); }",
    )]);
    let result = callers(&graph, "target", 2, Limits::default());
    assert_eq!(result.nodes_visited, 2);
    assert_eq!(result.hops[1].edges[0].key.name.as_str(), "Box");
}

#[test]
fn a_long_holder_is_a_hidden_edge_even_when_its_key_has_no_other_edges() {
    let graph = graph(&[("a.rs", &format!("fn {}() {{ target(); }}", "x".repeat(257)))]);
    let result = callers(&graph, "target", 2, Limits::default());
    assert!(result.cut());
    assert_eq!(summary(&result.hops[0]), (0, 1, 1, 0));
    assert_eq!(result.hops[0].hidden_long_holders, 1);
}

#[test]
fn a_deep_chain_walks_on_a_small_stack() {
    const NODES: usize = 100_001;
    let mut graph = Graph::default();
    for i in 0..NODES {
        let name = |n| Name::new(&format!("n{n}"), 256).unwrap();
        graph.edges.insert(
            Key {
                family: Family::Rust,
                namespace: Namespace::Function,
                name: name(i),
            },
            vec![Edge {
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
            );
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
