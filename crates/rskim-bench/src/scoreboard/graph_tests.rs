use serde_json::{Value, json};

use super::golden::{GoldenFile, parse_golden};

pub(super) const GRAPH_ENTRY: &str = r#"
[[graph]]
id = "skim-G99"
op = "callers"
query = "target"
namespace = "fn"
depth = 1
complete = false
exit = 0
edges = [
  { key = { hop = 1, path = "lib.rs", line = 2, column = 14, callee = "target", family = "rust", namespace = "fn" }, def_line = 1, holder = { name = "caller", first_line = 2, last_line = 2, callable = true } },
]
"#;

pub(super) const PATH_SOURCE: &str =
    "fn a() {\n    b();\n    b();\n    // b();\n}\nfn b() {\n    c();\n}\nfn c() {}\n";

pub(super) const PATH_ENTRY: &str = r#"
[[graph]]
id = "skim-G98"
op = "path"
query = "a"
target = "c"
complete = false
exit = 0
chains = [
  [
    { key = { hop = 2, path = "lib.rs", line = 3, column = 4, callee = "b", family = "rust", namespace = "fn" }, holder = { name = "a", first_line = 1, last_line = 5, callable = true } },
    { key = { hop = 1, path = "lib.rs", line = 7, column = 4, callee = "c", family = "rust", namespace = "fn" }, holder = { name = "b", first_line = 6, last_line = 8, callable = true } },
  ],
  [
    { key = { hop = 2, path = "lib.rs", line = 2, column = 4, callee = "b", family = "rust", namespace = "fn" }, holder = { name = "a", first_line = 1, last_line = 5, callable = true } },
    { key = { hop = 1, path = "lib.rs", line = 7, column = 4, callee = "c", family = "rust", namespace = "fn" }, holder = { name = "b", first_line = 6, last_line = 8, callable = true } },
  ],
]
"#;

fn path_envelope() -> Value {
    let mut page = envelope();
    let mut first = page.as_object_mut().unwrap().remove("edges").unwrap()[0].clone();
    first["hop"] = json!(2);
    first["line"] = json!(2);
    first["column"] = json!(4);
    first["callee"] = json!("b");
    first["def_line"] = json!(6);
    first["holder"] = json!({"name": "a", "first_line": 1, "callable": true});
    let last = json!({
        "hop": 1, "path": "lib.rs", "path_lossy": false, "line": 7, "column": 4,
        "callee": "c", "family": "rust", "namespace": "fn",
        "holder": {"name": "b", "first_line": 6, "callable": true},
        "kind": "assigned", "def_line": 9, "name_only": false
    });
    page["op"] = json!("path");
    page["query"] = json!({"from": "a", "to": "c", "max_depth": 3});
    page["chain"] = json!([first, last]);
    page["other_chains"] = json!(1);
    page["other_chains_capped"] = json!(false);
    page
}

#[test]
fn graph_path_parser_requires_the_chain_count_and_complete() {
    use super::graph::{GraphEnvelope, GraphOp};

    let path: GraphOp = serde_json::from_value(json!("path")).unwrap();
    let page = path_envelope();
    assert!(GraphEnvelope::parse(page.to_string().as_bytes(), path).is_ok());
    for key in ["chain", "other_chains", "other_chains_capped", "complete"] {
        let mut missing = page.clone();
        missing.as_object_mut().unwrap().remove(key);
        let err = GraphEnvelope::parse(missing.to_string().as_bytes(), path).unwrap_err();
        assert!(format!("{err:#}").contains(key), "{err:#}");
    }
    let mut invalid = page;
    invalid["complete"] = json!("false");
    let err = GraphEnvelope::parse(invalid.to_string().as_bytes(), path).unwrap_err();
    assert!(format!("{err:#}").contains("expected a boolean"), "{err:#}");
}

#[cfg(unix)]
#[test]
fn graph_path_uses_the_sandbox_without_callers_flags() {
    use super::{metrics::plan, test_support::script_runner};

    let dir = tempfile::tempdir().unwrap();
    let q = plan(&golden(PATH_ENTRY).unwrap()).unwrap().remove(0);
    let page = path_envelope();
    let script = format!(
        r#"
[ "$# $1 $2 $3 $4 $5 $6 $7 $8" = '8 graph path --root offline-root --json -- a c' ] || exit 42
[ "$SKIM_DISABLE_ANALYTICS" = 1 ] && [ "$GIT_CONFIG_NOSYSTEM" = 1 ] || exit 43
cat <<'JSON'
{page}
JSON
"#
    );
    let run = script_runner(dir.path(), &script)
        .observe(std::path::Path::new("offline-root"), &q)
        .unwrap();
    assert_eq!(run.timings.len(), 1);
    assert_eq!(run.observation.graph.unwrap().exit_code, 0);
}

#[test]
fn graph_path_gate_rejects_wrong_chain_count_exit_or_complete() {
    let text = path_text(PATH_SOURCE);
    let page = path_envelope();
    assert!(path_passes(&text, &page, 0));
    assert!(!path_passes(&text, &page, 1));
    for (key, value) in [
        ("/chain", json!([page["chain"][1].clone()])),
        ("/chain/0/holder/name", json!("not_a")),
        ("/chain/1/callee", json!("not_c")),
        ("/chain/0/callee", json!("not_b")),
        ("/chain/0/line", json!(3)),
        ("/chain/0/path_lossy", json!(true)),
        ("/other_chains", json!(0)),
        ("/other_chains_capped", json!(true)),
        ("/complete", json!(true)),
        ("/query/to", json!("not_c")),
    ] {
        let mut wrong = page.clone();
        *wrong.pointer_mut(key).unwrap() = value;
        assert!(!path_passes(&text, &wrong, 0), "{key}");
    }
}

#[test]
fn graph_path_gate_rejects_a_frozen_hop_that_is_not_a_real_call() {
    let text = path_text(&PATH_SOURCE.replace("    b();", "    //b();"));
    assert!(!path_passes(&text, &path_envelope(), 0));
}

fn path_text(source: &str) -> super::universe::TextUniverse {
    use super::test_support::FixtureRepo;
    use super::universe::{GitIsolation, text_universe};
    let repo = FixtureRepo::new();
    repo.write("lib.rs", source);
    repo.commit_all("init");
    text_universe(repo.root(), &GitIsolation::new(repo.home())).unwrap()
}

fn path_passes(text: &super::universe::TextUniverse, page: &Value, exit_code: i32) -> bool {
    use super::graph::{GraphEnvelope, GraphObservation};
    use super::metrics::{evaluate, plan};
    use super::runner::EntryObservation;
    let golden = golden(&format!(
        "[[lexical]]\nid = 'skim-X01'\nquery = 'lib'\ncategory = 'substr'\n{PATH_ENTRY}"
    ))
    .unwrap();
    let q = plan(&golden).unwrap();
    let search = EntryObservation {
        id: "skim-X01".into(),
        full: super::types::ResultPage {
            searched_files: Some(1),
            left_out: Some(Default::default()),
            ..Default::default()
        },
        ..EntryObservation::default()
    };
    let graph = EntryObservation {
        id: "skim-G98".into(),
        graph: Some(GraphObservation {
            page: GraphEnvelope::parse(page.to_string().as_bytes(), super::graph::GraphOp::Path)
                .unwrap(),
            exit_code,
        }),
        ..EntryObservation::default()
    };
    let result = evaluate(text, &q, &[search, graph]).unwrap();
    let path_checks: Vec<_> = result
        .outcomes
        .iter()
        .filter(|(id, _, _)| id == "skim-G98")
        .collect();
    assert_eq!(path_checks.len(), 1, "path must run only one HARD check");
    assert_eq!(path_checks[0].1.as_str(), "graph.path_valid");
    path_checks[0].2.is_pass()
}

fn golden(entry: &str) -> anyhow::Result<GoldenFile> {
    parse_golden(&format!(
        "corpus = \"skim\"\ncommit = \"{}\"\n{entry}",
        "a".repeat(40)
    ))
}

pub(super) fn envelope() -> Value {
    json!({
        "version": 1, "op": "callers", "complete": false, "duration_ms": 7,
        "query": { "name": "target", "depth": 1, "limit": 1000000, "offset": 0 },
        "edges": [{
            "hop": 1, "path": "lib.rs", "path_lossy": false, "line": 2, "column": 14,
            "callee": "target", "family": "rust", "namespace": "fn",
            "holder": {"name": "caller", "first_line": 2, "callable": true},
            "kind": "assigned", "def_line": 1, "name_only": false, "back_edge": false,
            "text": "fn caller() { target(); }", "truncated_bytes": 0, "text_reason": null
        }],
        "hops": [{ "hop": 1, "listed": 1, "hidden": 0, "total": 1 }],
        "left_out": { "binary": 0, "not_utf8": 0, "too_large": 0, "unreadable": 0,
                      "vanished": 0, "outside_root": 0, "symlink": 0 },
        "parse": { "admitted": 1, "files": 1, "bytes": 40, "not_code": 0, "unparsed": {} },
        "bounds": { "limit_hidden": 0, "offset_hidden": 0, "text_hidden": 0, "hidden_names": 0, "hidden_nodes": 0, "hidden_edges": 0, "hidden_long_holders": 0 }
    })
}

#[test]
fn graph_table_requires_an_explicit_complete_and_typed_edges() {
    assert!(golden(GRAPH_ENTRY).is_ok());
    for bad in [
        GRAPH_ENTRY.replace("complete = false\n", ""),
        GRAPH_ENTRY.replace("complete = false", "complete = 'false'"),
        GRAPH_ENTRY.replace("column = 14", "column = '14'"),
        GRAPH_ENTRY.replace("op = \"callers\"", "op = \"unknown\""),
        GRAPH_ENTRY.replace("column = 14", "column = 14, bogus = true"),
    ] {
        assert!(golden(&bad).is_err(), "{bad}");
    }
}

#[cfg(unix)]
fn observe(page: &Value, exit: i32) -> anyhow::Result<super::runner::Observed> {
    use super::{metrics::plan, test_support::script_runner};
    let dir = tempfile::tempdir()?;
    let q = plan(&golden(GRAPH_ENTRY)?)?.remove(0);
    let script = format!(
        r#"
[ "$1 $2 $3 $5 $6 $7 $8 $9 ${{10}} ${{11}}" = 'graph callers --root --json --depth 1 --limit 1000000 -- target' ] || exit 42
[ "$4" = {} ] && [ "$SKIM_DISABLE_ANALYTICS" = 1 ] && [ "$GIT_CONFIG_NOSYSTEM" = 1 ] || exit 43
cat <<'JSON'
{page}
JSON
exit {exit}
"#,
        dir.path().display()
    );
    script_runner(dir.path(), &script).observe(dir.path(), &q)
}

#[cfg(unix)]
#[test]
fn graph_callers_uses_the_sandbox_and_accepts_incomplete_results() {
    let observed = observe(&envelope(), 1).unwrap();
    assert_eq!(observed.observation.id, "skim-G99");
    assert_eq!(observed.timings.len(), 1);
    assert_eq!(observed.timings[0].duration_ms, Some(7));
}

#[test]
fn graph_parser_rejects_missing_fields_wrong_types_and_error_envelopes() {
    use super::graph::{GraphEnvelope, GraphOp};

    for field in [
        "version", "op", "complete", "edges", "hops", "parse", "bounds",
    ] {
        let mut page = envelope();
        page.as_object_mut().unwrap().remove(field);
        let err = GraphEnvelope::parse(page.to_string().as_bytes(), GraphOp::Callers).unwrap_err();
        assert!(format!("{err:#}").contains(field), "{err:#}");
    }
    for (key, value, expected) in [
        ("version", json!(2), "unsupported graph version"),
        ("complete", json!("false"), "expected a boolean"),
        ("op", json!("unknown"), "unknown variant"),
        ("error", Value::Null, "error envelope"),
    ] {
        let mut page = envelope();
        page[key] = value;
        let err = GraphEnvelope::parse(page.to_string().as_bytes(), GraphOp::Callers).unwrap_err();
        assert!(format!("{err:#}").contains(expected), "{err:#}");
    }
}

#[test]
fn graph_parser_requires_holder_and_definition_keys_even_for_a_name_only_edge() {
    use super::graph::{GraphEnvelope, GraphOp};

    let mut page = envelope();
    let edge = &mut page["edges"][0];
    edge["kind"] = json!("name_only");
    edge["name_only"] = json!(true);
    edge["holder"] = Value::Null;
    edge["def_line"] = Value::Null;
    assert!(GraphEnvelope::parse(page.to_string().as_bytes(), GraphOp::Callers).is_ok());
    for field in ["holder", "def_line"] {
        let mut missing = page.clone();
        missing["edges"][0].as_object_mut().unwrap().remove(field);
        let err =
            GraphEnvelope::parse(missing.to_string().as_bytes(), GraphOp::Callers).unwrap_err();
        assert!(format!("{err:#}").contains(field), "{err:#}");
    }
}

#[cfg(unix)]
#[test]
fn graph_runner_rejects_a_stalled_call_with_its_shared_timeout() {
    use super::{metrics::plan, test_support::script_runner};
    let dir = tempfile::tempdir().unwrap();
    let q = plan(&golden(GRAPH_ENTRY).unwrap()).unwrap().remove(0);
    let runner =
        script_runner(dir.path(), "[ \"$1\" != graph ] || exec sleep 3").with_timeout_secs(1);
    let err = runner.observe(dir.path(), &q).unwrap_err();
    assert!(format!("{err:#}").contains("timed out"), "{err:#}");
}

#[test]
fn graph_hard_checks_fail_on_bad_calls_and_counts() {
    use super::graph::{GraphEnvelope, GraphObservation, GraphOp};
    use super::metrics::{evaluate, plan};
    use super::runner::EntryObservation;
    use super::test_support::FixtureRepo;
    use super::universe::{GitIsolation, text_universe};

    let repo = FixtureRepo::new();
    repo.write("lib.rs", "fn target() {}\nfn caller() { target(); }\n");
    repo.commit_all("init");
    let text = text_universe(repo.root(), &GitIsolation::new(repo.home())).unwrap();
    let golden = golden(&format!(
        "[[lexical]]\nid = 'skim-X01'\nquery = 'target'\ncategory = 'substr'\n{GRAPH_ENTRY}"
    ))
    .unwrap();
    let plan = plan(&golden).unwrap();
    let search = EntryObservation {
        graph: None,
        id: "skim-X01".into(),
        full: super::types::ResultPage {
            searched_files: Some(1),
            left_out: Some(Default::default()),
            ..Default::default()
        },
        sweeps: Vec::new(),
        limited: Vec::new(),
        text: None,
    };

    for (key, replacement, exit, expected) in [
        ("", Value::Null, 0, None),
        (
            "/edges/0/holder/name",
            json!("other"),
            0,
            Some("graph.callers_recall"),
        ),
        ("/edges/0/def_line", json!(2), 0, Some("graph.kind_right")),
        ("/hops/0/total", json!(2), 0, Some("graph.accounted")),
        ("/parse/files", json!(2), 0, Some("graph.accounted")),
        ("/complete", json!(true), 0, Some("graph.accounted")),
        ("", Value::Null, 1, Some("graph.exit")),
    ] {
        let mut page = envelope();
        if !key.is_empty() {
            *page.pointer_mut(key).unwrap() = replacement;
        }
        let graph = EntryObservation {
            id: "skim-G99".into(),
            graph: Some(GraphObservation {
                page: GraphEnvelope::parse(page.to_string().as_bytes(), GraphOp::Callers).unwrap(),
                exit_code: exit,
            }),
            ..EntryObservation::default()
        };
        let result = evaluate(&text, &plan, &[search.clone(), graph]).unwrap();
        let hard: Vec<_> = result
            .outcomes
            .iter()
            .filter(|(id, _, _)| id == "skim-G99")
            .collect();
        assert_eq!(hard.len(), 4);
        let failures: Vec<_> = hard
            .iter()
            .filter(|(_, _, o)| !o.is_pass())
            .map(|(_, c, _)| c.as_str())
            .collect();
        assert_eq!(failures, expected.into_iter().collect::<Vec<_>>(), "{key}");
    }
}

pub(super) const IMPACT_SOURCE: &str = concat!(
    "fn target() {}\n",
    "fn caller() { target(); }\n",
    "fn refer() { target; target; }\n",
    "fn outer() { caller(); refer(); }\n",
);

pub(super) const IMPACT_ENTRY: &str = r#"
[[graph]]
id = "skim-G97"
op = "impact"
query = "target"
depth = 2
complete = false
exit = 0
sites = [
  { hop = 1, path = "lib.rs", line = 2, column = 14, name = "target", role = "call", macro_argument = false, holder = { name = "caller", first_line = 2, last_line = 2 } },
  { hop = 1, path = "lib.rs", line = 3, column = 13, name = "target", role = "ref", macro_argument = false, holder = { name = "refer", first_line = 3, last_line = 3 } },
  { hop = 1, path = "lib.rs", line = 3, column = 21, name = "target", role = "ref", macro_argument = false, holder = { name = "refer", first_line = 3, last_line = 3 } },
  { hop = 2, path = "lib.rs", line = 4, column = 23, name = "refer", role = "call", macro_argument = false, holder = { name = "outer", first_line = 4, last_line = 4 } },
]
files = { "lib.rs" = "source" }
callers = [
  { hop = 1, path = "lib.rs", line = 2, column = 14, callee = "target", family = "rust", namespace = "fn" },
  { hop = 2, path = "lib.rs", line = 4, column = 13, callee = "caller", family = "rust", namespace = "fn" },
]
"#;

pub(super) fn impact_envelope() -> Value {
    let mut page = envelope();
    page["op"] = json!("impact");
    page["query"]["depth"] = json!(2);
    page["parse"]["bytes"] = json!(100);
    page["files"] = json!([{"path":"lib.rs","path_lossy":false,"file_kind":"source"}]);
    let mut edge = page["edges"][0].clone();
    edge.as_object_mut().unwrap().remove("def_line");
    edge["definition"] = json!(1);
    edge["role"] = json!("call");
    let use_site = |hop, line, column, callee, role, holder| {
        let mut edge = edge.clone();
        edge["hop"] = json!(hop);
        edge["line"] = json!(line);
        edge["column"] = json!(column);
        edge["callee"] = json!(callee);
        edge["role"] = json!(role);
        edge["holder"] = json!({"name":holder,"first_line":line,"callable":true});
        edge["definition"] = Value::Null;
        edge["kind"] = json!("name_only");
        edge["name_only"] = json!(true);
        edge
    };
    page["edges"] = json!([
        edge.clone(),
        use_site(1, 3, 13, "target", "ref", "refer"),
        use_site(1, 3, 21, "target", "ref", "refer"),
        use_site(2, 4, 13, "caller", "call", "outer"),
        use_site(2, 4, 23, "refer", "call", "outer"),
    ]);
    page["hops"] = json!([
        {"hop":1,"listed":3,"total":3,"hidden":0},
        {"hop":2,"listed":2,"total":2,"hidden":0},
    ]);
    page
}

#[test]
fn impact_parser_requires_entry_status_and_all_graded_fields() {
    use super::graph::{GraphEnvelope, GraphOp};
    let entry = &golden(IMPACT_ENTRY).unwrap().graphs[0];
    assert!(!entry.complete);
    assert_eq!(entry.exit, 0);
    for bad in [
        IMPACT_ENTRY.replace("complete = false\n", ""),
        IMPACT_ENTRY.replace("complete = false", "complete = 'false'"),
        IMPACT_ENTRY.replace("exit = 0\n", ""),
        IMPACT_ENTRY.replace("depth = 2", "depth = 2\nmode = 'name'"),
        IMPACT_ENTRY.replace(
            "depth = 2",
            "depth = 2\nanswer = { complete = true, exit = 1 }",
        ),
    ] {
        assert!(golden(&bad).is_err(), "{bad}");
    }
    let page = impact_envelope();
    let parse = |value: &Value| GraphEnvelope::parse(value.to_string().as_bytes(), GraphOp::Impact);
    assert!(!parse(&page).unwrap().complete);
    for (pointer, field) in [
        ("", "complete"),
        ("", "files"),
        ("/edges/1", "role"),
        ("/edges/1", "holder"),
        ("/edges/1", "definition"),
        ("/files/0", "file_kind"),
    ] {
        let mut missing = page.clone();
        missing
            .pointer_mut(pointer)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(parse(&missing).is_err(), "{field}");
    }
    let mut bad = page;
    bad["complete"] = json!("false");
    assert!(parse(&bad).is_err());
}

#[test]
fn impact_argv_and_hard_check_dispatch_match_the_entry() {
    use super::{metrics::plan, runner::graph_args};
    let golden = golden(IMPACT_ENTRY).unwrap();
    let entry = &golden.graphs[0];
    let plan = plan(&golden).unwrap();
    assert_eq!(
        graph_args(std::path::Path::new("/c"), entry),
        [
            "graph", "impact", "--root", "/c", "--json", "--depth", "2", "--limit", "1000000",
            "--", "target",
        ]
    );
    assert_eq!(
        plan[0]
            .checks()
            .into_iter()
            .map(|check| check.as_str())
            .collect::<Vec<_>>(),
        [
            "graph.accounted",
            "graph.exit",
            "graph.impact_recall",
            "graph.impact_role_right",
            "graph.impact_files",
            "graph.impact_contains_callers",
        ]
    );
}

#[test]
fn impact_frozen_sites_must_match_the_oracle() {
    use super::graph::check_integrity;
    let text = path_text(IMPACT_SOURCE);
    let check = |entry: &str| check_integrity(&golden(entry).unwrap().graphs[0], Some(&text));
    assert!(check(IMPACT_ENTRY).is_ok());
    for bad in [
        IMPACT_ENTRY.replace("line = 3, column = 21", "line = 2, column = 21"),
        IMPACT_ENTRY.replace("column = 21", "column = 20"),
        // Both columns exist. One oracle site cannot support two frozen rows.
        IMPACT_ENTRY.replace("column = 21", "column = 13"),
        IMPACT_ENTRY.replace(
            "name = \"refer\", role = \"call\"",
            "name = \"outer\", role = \"call\"",
        ),
        IMPACT_ENTRY.replace("role = \"ref\"", "role = \"import\""),
        IMPACT_ENTRY.replace("holder = { name = \"refer\"", "holder = { name = \"other\""),
        IMPACT_ENTRY.replace("last_line = 3", "last_line = 4"),
    ] {
        assert!(check(&bad).is_err(), "{bad}");
    }
}

#[test]
fn impact_hard_checks_reject_wrong_roles_sites_files_and_comparator_calls() {
    use super::graph::{GraphEnvelope, GraphObservation, GraphOp, check};
    use super::metrics::plan;
    let text = path_text(IMPACT_SOURCE);
    let golden = golden(IMPACT_ENTRY).unwrap();
    let entry = &golden.graphs[0];
    let checks = plan(&golden).unwrap()[0].checks();
    let failures = |page: Value, exit_code| {
        let observed = GraphObservation {
            page: GraphEnvelope::parse(page.to_string().as_bytes(), GraphOp::Impact).unwrap(),
            exit_code,
        };
        checks
            .iter()
            .copied()
            .filter(|&id| !check(id, entry, &observed, &text).unwrap().is_pass())
            .map(|id| id.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(failures(impact_envelope(), 0), Vec::<&str>::new());
    for (key, replacement, expected) in [
        ("/edges/1/role", json!("import"), "graph.impact_role_right"),
        ("/edges/2/column", json!(20), "graph.impact_recall"),
        ("/edges/2/column", json!(13), "graph.impact_recall"),
        ("/edges/4/hop", json!(1), "graph.impact_recall"),
        (
            "/edges/3/callee",
            json!("other"),
            "graph.impact_contains_callers",
        ),
        ("/files/0/file_kind", json!("test"), "graph.impact_files"),
        ("/complete", json!(true), "graph.accounted"),
    ] {
        let mut page = impact_envelope();
        *page.pointer_mut(key).unwrap() = replacement;
        assert!(failures(page, 0).contains(&expected), "{key}");
    }
    // The summary alone cannot vouch for a later-hop edge in another file.
    let mut extra = impact_envelope();
    let mut extra_edge = extra["edges"][3].clone();
    extra_edge["path"] = json!("unlisted.rs");
    extra["edges"].as_array_mut().unwrap().push(extra_edge);
    extra["hops"][1] = json!({"hop":2,"listed":3,"total":3,"hidden":0});
    assert_eq!(failures(extra, 0), ["graph.impact_files"]);

    // Remove only the extra ref-holder witness. Keep the comparator and accounting valid.
    let mut missing = impact_envelope();
    missing["edges"].as_array_mut().unwrap().pop();
    missing["hops"][1] = json!({"hop":2,"listed":1,"total":1,"hidden":0});
    assert_eq!(failures(missing, 0), ["graph.impact_recall"]);
    assert_eq!(failures(impact_envelope(), 1), ["graph.exit"]);
}
