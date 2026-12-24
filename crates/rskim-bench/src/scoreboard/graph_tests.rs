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

pub(super) fn path_text(source: &str) -> super::universe::TextUniverse {
    graph_text(&[("lib.rs", source)])
}

fn graph_text(files: &[(&str, &str)]) -> super::universe::TextUniverse {
    use super::test_support::FixtureRepo;
    use super::universe::{GitIsolation, text_universe};
    let repo = FixtureRepo::new();
    for (path, source) in files {
        repo.write(path, source);
    }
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
        symbol: None,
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

pub(super) const IMPACT_PATH_ENTRY: &str = r#"
[[graph]]
id = "skim-G98"
op = "impact"
mode = "path"
query = "./-dir/target.rs"
depth = 1
complete = false
exit = 0
sites = [
  { hop = 1, path = "lib.rs", line = 3, column = 13, name = "target", role = "ref", macro_argument = false, holder = { name = "refer", first_line = 3, last_line = 3 } },
]
files = { "lib.rs" = "source" }
callers = []
"#;

pub(super) fn impact_path_envelope() -> Value {
    let mut page = impact_envelope();
    page["query"] = json!({
        "path": "-dir/target.rs", "path_lossy": false, "depth": 1, "limit": 1000000,
        "offset": 0, "seed_scan": "verified",
    });
    page["edges"] = json!([page["edges"][1]]);
    page["hops"] = json!([{"hop":1,"listed":1,"total":1,"hidden":0}]);
    page["parse"] = json!({
        "admitted": 2, "files": 2, "bytes": 120, "not_code": 0, "unparsed": {},
        "seed_bytes": 15,
    });
    page
}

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
        IMPACT_ENTRY.replace("depth = 2", "depth = 2\nmode = 'unknown'"),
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

pub(super) const CYCLES_ENTRY: &str = r#"
[[graph]]
id = "skim-G96"
op = "cycles"
complete = true
exit = 0
group_count = 1
self_imports = []
cycles = [["a.ts", "b.ts", "a.ts"]]
groups = [
    { members = ["a.ts", "b.ts", "c.ts"], load_time = false, pairs = [
        { from = "a.ts", to = "b.ts", kinds = ["type", "value"] },
        { from = "a.ts", to = "c.ts", kinds = ["value"] },
        { from = "b.ts", to = "a.ts", kinds = ["type"] },
        { from = "c.ts", to = "a.ts", kinds = ["type"] },
    ] },
]
"#;

#[test]
fn cycles_golden_parser_reads_the_frozen_shape_and_rejects_bad_fields() {
    let golden_file = golden(CYCLES_ENTRY).unwrap();
    let entry = &golden_file.graphs[0];
    super::graph::validate_entry(entry).unwrap();
    assert!(entry.complete);
    assert_eq!(entry.exit, 0);
    assert_eq!(entry.op().as_str(), "cycles");
    for bad in [
        CYCLES_ENTRY.replace("exit = 0", "exit = 0\nquery = 'target'"),
        CYCLES_ENTRY.replace("complete = true", "complete = 'true'"),
        CYCLES_ENTRY.replace("complete = true\n", ""),
        CYCLES_ENTRY.replace("exit = 0\n", ""),
        CYCLES_ENTRY.replace("exit = 0", "exit = 0\nunexpected = 1"),
        CYCLES_ENTRY.replace("load_time = false", "load_time = false, complete = true"),
        CYCLES_ENTRY.replace("load_time = false", "load_time = false, exit = 0"),
        CYCLES_ENTRY.replace("load_time = false, ", ""),
        CYCLES_ENTRY.replace("from = \"a.ts\"", "unknown = true, from = \"a.ts\""),
        CYCLES_ENTRY.replace("group_count = 1", "group_count = 2"),
        CYCLES_ENTRY.replace("exit = 0", "exit = 1"),
    ] {
        assert!(
            golden(&bad).and_then(|g| super::metrics::plan(&g)).is_err(),
            "{bad}"
        );
    }
    for source in [GRAPH_ENTRY, PATH_ENTRY, IMPACT_ENTRY, IMPACT_PATH_ENTRY] {
        let missing_query = source
            .lines()
            .filter(|line| !line.starts_with("query ="))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            golden(&missing_query)
                .and_then(|g| super::metrics::plan(&g))
                .is_err()
        );
    }
}

const SELF_IMPORT_CYCLES_ENTRY: &str = r#"
[[graph]]
id = "skim-G96"
op = "cycles"
complete = true
exit = 0
group_count = 1
cycles = [["b.ts", "b.ts"], ["s.ts", "s.ts"]]
groups = [
    { members = ["b.ts", "c.ts"], load_time = true, pairs = [
        { from = "b.ts", to = "b.ts", kinds = ["value"] },
        { from = "b.ts", to = "c.ts", kinds = ["value"] },
        { from = "c.ts", to = "b.ts", kinds = ["value"] },
    ] },
]
self_imports = [
    { members = ["s.ts"], load_time = false, pairs = [
        { from = "s.ts", to = "s.ts", kinds = ["type"] },
    ] },
]
"#;

fn assert_frozen_cycles_examples_rejected(examples: &str) {
    let source = SELF_IMPORT_CYCLES_ENTRY.replace(
        r#"cycles = [["b.ts", "b.ts"], ["s.ts", "s.ts"]]"#,
        &format!("cycles = {examples}"),
    );
    let frozen = golden(&source).unwrap();
    assert!(
        super::metrics::plan(&frozen).is_err(),
        "accepted frozen examples: {examples}"
    );
}

#[test]
fn frozen_cycles_reject_missing_examples() {
    assert_frozen_cycles_examples_rejected("[]");
}

#[test]
fn frozen_cycles_reject_two_examples_for_one_group() {
    assert_frozen_cycles_examples_rejected(r#"[["b.ts", "b.ts"], ["b.ts", "b.ts"]]"#);
}

#[test]
fn frozen_cycles_reject_an_open_example() {
    assert_frozen_cycles_examples_rejected(r#"[["b.ts", "c.ts"], ["s.ts", "s.ts"]]"#);
}

#[test]
fn frozen_cycles_reject_an_example_outside_its_group() {
    assert_frozen_cycles_examples_rejected(r#"[["b.ts", "s.ts", "b.ts"], ["s.ts", "s.ts"]]"#);
}

#[test]
fn cycles_argv_has_no_query_or_separator() {
    let golden = golden(CYCLES_ENTRY).unwrap();
    assert_eq!(
        super::runner::graph_args(std::path::Path::new("/c"), &golden.graphs[0]),
        ["graph", "cycles", "--root", "/c", "--json"]
    );
}

pub(super) fn cycles_envelope() -> Value {
    json!({
        "version": 1, "op": "cycles", "complete": true, "duration_ms": 7,
        "groups": [{
            "members": ["a.ts", "b.ts", "c.ts"], "member_count": 3,
            "pairs": [
                {"from": "a.ts", "to": "b.ts", "kinds": ["value", "type"]},
                {"from": "a.ts", "to": "c.ts", "kinds": ["value"]},
                {"from": "b.ts", "to": "a.ts", "kinds": ["type"]},
                {"from": "c.ts", "to": "a.ts", "kinds": ["type"]}
            ],
            "edge_count": 4, "example": ["a.ts", "b.ts"], "example_edges": 2,
            "kinds": ["value", "type"], "load_time": false, "path_lossy": false
        }],
        "self_imports": [],
        "counts": {"resolved": 5, "unresolved": 0, "refused": 0, "dropped": 0,
                   "target_not_parsed": 0, "out_of_scope": 1, "pairs": 4, "vertices": 3},
        "parse": {"admitted": 3, "files": 3, "bytes": 152, "not_code": 0, "unparsed": {}},
        "left_out": super::universe::LEFT_OUT_REASONS.into_iter().map(|r| (r, 0)).collect::<std::collections::BTreeMap<_, _>>(),
        "bounds": {"text_hidden": 0}, "notices": []
    })
}

#[test]
fn cycles_page_parser_requires_the_report_fields() {
    use super::graph::{GraphEnvelope, GraphOp};
    let page = cycles_envelope();
    let parse = |value: &Value| GraphEnvelope::parse(value.to_string().as_bytes(), GraphOp::Cycles);
    assert!(parse(&page).is_ok());
    for (object, field) in [
        ("", "complete"),
        ("", "groups"),
        ("", "self_imports"),
        ("/groups/0", "example"),
        ("/groups/0", "pairs"),
        ("/counts", "target_not_parsed"),
    ] {
        let mut missing = page.clone();
        missing
            .pointer_mut(object)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(parse(&missing).is_err(), "{field}");
    }
    let mut invalid = page;
    invalid["complete"] = json!("true");
    assert!(parse(&invalid).is_err());
}

pub(super) fn cycles_text() -> super::universe::TextUniverse {
    graph_text(&[
        (
            "a.ts",
            "import './b.js';\nimport type { B } from './b.js';\nexport * from './c.js';\n",
        ),
        ("b.ts", "export type { A } from './a.js';\n"),
        ("c.ts", "export type { A } from './a.js';\n"),
        ("lib.rs", "fn other() {}"),
    ])
}

fn cycle_results(
    entry: &str,
    page: &Value,
    text: &super::universe::TextUniverse,
    exit_code: i32,
) -> Vec<(&'static str, bool)> {
    evaluate_cycles(&golden(entry).unwrap(), page, text, exit_code)
}

fn evaluate_cycles(
    frozen: &GoldenFile,
    page: &Value,
    text: &super::universe::TextUniverse,
    exit_code: i32,
) -> Vec<(&'static str, bool)> {
    use super::graph::{GraphEnvelope, GraphObservation, GraphOp};
    use super::metrics::{evaluate, plan};
    use super::runner::EntryObservation;
    use super::types::{EntryKind, ResultPage};

    let query = plan(frozen)
        .unwrap()
        .into_iter()
        .find(|query| query.kind == EntryKind::GraphCycles)
        .unwrap();
    let observation = EntryObservation {
        id: query.id.clone(),
        full: ResultPage {
            searched_files: Some(text.len() as u64),
            left_out: Some(Default::default()),
            ..Default::default()
        },
        graph: Some(GraphObservation {
            page: GraphEnvelope::parse(page.to_string().as_bytes(), GraphOp::Cycles).unwrap(),
            exit_code,
        }),
        ..Default::default()
    };
    evaluate(text, &[query], &[observation])
        .unwrap()
        .outcomes
        .into_iter()
        .map(|(_, check, result)| (check.as_str(), result.is_pass()))
        .collect()
}

#[test]
fn the_gate_accepts_the_frozen_empty_cycles_answers() {
    let text = graph_text(&[("lib.rs", "fn other() {}")]);
    let mut page = cycles_envelope();
    page["groups"] = json!([]);
    page["counts"] = json!({
        "resolved": 0, "unresolved": 0, "refused": 0, "dropped": 0,
        "target_not_parsed": 0, "out_of_scope": 1, "pairs": 0, "vertices": 0
    });
    page["parse"] = json!({"admitted": 0, "files": 0, "bytes": 0, "not_code": 0, "unparsed": {}});

    for raw in [
        include_str!("../../scoreboard/golden/skim.toml"),
        include_str!("../../scoreboard/golden/ripgrep.toml"),
    ] {
        let frozen = parse_golden(raw).unwrap();
        assert_eq!(
            evaluate_cycles(&frozen, &page, &text, 1),
            [
                ("graph.accounted", true),
                ("graph.exit", true),
                ("graph.cycles_exact", true),
                ("graph.cycle_valid", true),
                ("graph.cycles_oracle_agree", true),
            ],
            "{}",
            frozen.corpus
        );
    }
}

#[test]
fn cycles_hard_checks_pass_on_the_frozen_answer() {
    assert_eq!(
        cycle_results(CYCLES_ENTRY, &cycles_envelope(), &cycles_text(), 0),
        [
            ("graph.accounted", true),
            ("graph.exit", true),
            ("graph.cycles_exact", true),
            ("graph.cycle_valid", true),
            ("graph.cycles_oracle_agree", true),
        ]
    );
}

#[test]
fn cycles_checks_compare_the_report_spelling_of_quoted_paths() {
    let text = graph_text(&[
        ("odd\n/a.ts", "import './b';\n"),
        ("odd\n/b.ts", "import './a';\n"),
    ]);
    let entry = r#"
[[graph]]
id = "skim-G96"
op = "cycles"
complete = true
exit = 0
group_count = 1
self_imports = []
cycles = [["odd\n/a.ts", "odd\n/b.ts", "odd\n/a.ts"]]
groups = [
    { members = ["odd\n/a.ts", "odd\n/b.ts"], load_time = true, pairs = [
        { from = "odd\n/a.ts", to = "odd\n/b.ts", kinds = ["value"] },
        { from = "odd\n/b.ts", to = "odd\n/a.ts", kinds = ["value"] },
    ] },
]
"#;
    let (a, b) = (r#""odd\n/a.ts""#, r#""odd\n/b.ts""#);
    let mut page = cycles_envelope();
    page["groups"] = json!([{
        "members": [a, b], "member_count": 2, "pairs": [
            {"from": a, "to": b, "kinds": ["value"]},
            {"from": b, "to": a, "kinds": ["value"]}
        ], "edge_count": 2, "example": [a, b], "example_edges": 2,
        "load_time": true, "path_lossy": false,
    }]);
    page["counts"] = json!({"resolved": 2, "unresolved": 0, "refused": 0, "dropped": 0,
        "target_not_parsed": 0, "out_of_scope": 0, "pairs": 2, "vertices": 2});
    page["parse"] = json!({"admitted": 2, "files": 2, "bytes": 28, "not_code": 0, "unparsed": {}});
    let results = cycle_results(entry, &page, &text, 0);
    assert!(results.iter().all(|(_, pass)| *pass), "{results:?}");
}

#[test]
fn cycles_hard_checks_reject_wrong_group_evidence_and_the_wrong_tie() {
    let text = cycles_text();
    let page = cycles_envelope();
    let mut missing = page.clone();
    missing["groups"][0]
        .as_object_mut()
        .unwrap()
        .remove("load_time");
    let mut mutations = vec![("missing load_time", missing)];
    for (label, field, value) in [
        ("flipped load_time", "/groups/0/load_time", json!(true)),
        (
            "dropped duplicate kind",
            "/groups/0/pairs/0/kinds",
            json!(["value"]),
        ),
        (
            "changed kind outside the example",
            "/groups/0/pairs/1/kinds",
            json!(["type"]),
        ),
    ] {
        let mut wrong = page.clone();
        *wrong.pointer_mut(field).unwrap() = value;
        mutations.push((label, wrong));
    }
    for (label, wrong) in mutations {
        let checks = cycle_results(CYCLES_ENTRY, &wrong, &text, 0);
        assert!(
            checks.contains(&("graph.cycles_exact", false)),
            "{label}: {checks:?}"
        );
        assert!(
            checks.contains(&("graph.cycles_oracle_agree", false)),
            "{label}: {checks:?}"
        );
    }
    let mut tied = page;
    tied["groups"][0]["example"] = json!(["a.ts", "c.ts"]);
    let checks = cycle_results(CYCLES_ENTRY, &tied, &text, 0);
    assert!(
        checks.contains(&("graph.cycles_exact", false)),
        "{checks:?}"
    );
    assert!(checks.contains(&("graph.cycle_valid", false)), "{checks:?}");
    assert!(
        checks.contains(&("graph.cycles_oracle_agree", true)),
        "{checks:?}"
    );
}

#[test]
fn cycles_hard_checks_require_exactly_the_reported_groups() {
    let text = cycles_text();
    let group = cycles_envelope()["groups"][0].clone();
    for groups in [json!([]), json!([group, group])] {
        let mut page = cycles_envelope();
        page["groups"] = groups;
        let checks = cycle_results(CYCLES_ENTRY, &page, &text, 0);
        for id in [
            "graph.cycles_exact",
            "graph.cycle_valid",
            "graph.cycles_oracle_agree",
        ] {
            assert!(
                checks.contains(&(id, false)),
                "{} reported groups passed {id}: {checks:?}",
                page["groups"].as_array().unwrap().len()
            );
        }
    }
}

#[test]
fn cycles_pair_checks_reject_duplicate_pairs_and_repeated_kinds() {
    let text = cycles_text();
    let mut duplicate = cycles_envelope();
    let pairs = duplicate["groups"][0]["pairs"].as_array_mut().unwrap();
    pairs.push(pairs[1].clone());
    let mut repeated = cycles_envelope();
    repeated["groups"][0]["pairs"][1]["kinds"] = json!(["value", "value"]);

    for (label, page) in [("duplicate pair", duplicate), ("repeated kinds", repeated)] {
        let checks = cycle_results(CYCLES_ENTRY, &page, &text, 0);
        for id in ["graph.cycles_exact", "graph.cycles_oracle_agree"] {
            assert!(
                checks.contains(&(id, false)),
                "{label} passed {id}: {checks:?}"
            );
        }
    }
}

#[test]
fn cycles_accounting_rejects_each_inconsistent_counter() {
    let text = cycles_text();
    for (field, value) in [
        ("/counts/vertices", 2),
        ("/counts/pairs", 6),
        ("/counts/pairs", 3),
        ("/groups/0/member_count", 2),
        ("/groups/0/edge_count", 3),
        ("/bounds/text_hidden", 1),
        ("/counts/dropped", 1),
    ] {
        let mut page = cycles_envelope();
        *page.pointer_mut(field).unwrap() = json!(value);
        let checks = cycle_results(CYCLES_ENTRY, &page, &text, 0);
        assert!(
            checks.contains(&("graph.accounted", false)),
            "{field} = {value} passed graph.accounted: {checks:?}"
        );
    }
}

fn assert_self_import_cycle_checks(
    page: &Value,
    text: &super::universe::TextUniverse,
    (exact, valid, agree): (bool, bool, bool),
) {
    assert_eq!(
        cycle_results(SELF_IMPORT_CYCLES_ENTRY, page, text, 0),
        [
            ("graph.accounted", true),
            ("graph.exit", true),
            ("graph.cycles_exact", exact),
            ("graph.cycle_valid", valid),
            ("graph.cycles_oracle_agree", agree),
        ]
    );
}

fn self_import_cycles_fixture() -> (Value, super::universe::TextUniverse) {
    let sources = [
        ("b.ts", "import './b';\nimport './c';\n"),
        ("c.ts", "import './b';\n"),
        ("s.ts", "import type { S } from './s';\n"),
    ];
    let text = graph_text(&sources);
    let mut page = cycles_envelope();
    page["groups"] = json!([{
        "members": ["b.ts", "c.ts"], "member_count": 2, "pairs": [
            {"from": "b.ts", "to": "b.ts", "kinds": ["value"]},
            {"from": "b.ts", "to": "c.ts", "kinds": ["value"]},
            {"from": "c.ts", "to": "b.ts", "kinds": ["value"]},
        ], "edge_count": 3, "example": ["b.ts"], "example_edges": 1,
        "load_time": true, "path_lossy": false,
    }]);
    page["self_imports"] = json!([{
        "members": ["s.ts"], "member_count": 1, "pairs": [
            {"from": "s.ts", "to": "s.ts", "kinds": ["type"]},
        ], "edge_count": 1, "example": ["s.ts"], "example_edges": 1,
        "load_time": false, "path_lossy": false,
    }]);
    page["counts"]["resolved"] = json!(4);
    page["counts"]["out_of_scope"] = json!(0);
    page["parse"]["bytes"] = json!(
        sources
            .iter()
            .map(|(_, source)| source.len())
            .sum::<usize>()
    );
    (page, text)
}

#[test]
fn cycles_accept_self_imports_at_their_correct_scope() {
    let (page, text) = self_import_cycles_fixture();
    assert_self_import_cycle_checks(&page, &text, (true, true, true));
}

#[test]
fn cycles_reject_wrong_singleton_load_time_but_keep_its_valid_example() {
    let (mut page, text) = self_import_cycles_fixture();
    page["self_imports"][0]["load_time"] = json!(true);
    assert_self_import_cycle_checks(&page, &text, (false, true, false));
}

#[test]
fn cycles_reject_a_missing_singleton() {
    let (mut page, text) = self_import_cycles_fixture();
    page["self_imports"] = json!([]);
    assert_self_import_cycle_checks(&page, &text, (false, false, false));
}

#[test]
fn cycles_reject_a_group_self_edge_moved_to_self_imports() {
    let (mut moved, text) = self_import_cycles_fixture();
    let pair = moved["groups"][0]["pairs"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    moved["groups"][0]["edge_count"] = json!(2);
    moved["self_imports"].as_array_mut().unwrap().push(json!({
        "members": ["b.ts"], "member_count": 1, "pairs": [pair],
        "edge_count": 1, "example": ["b.ts"], "example_edges": 1,
        "load_time": true, "path_lossy": false,
    }));
    assert_self_import_cycle_checks(&moved, &text, (false, false, false));
}

#[test]
fn cycles_accounting_and_exit_grade_real_status() {
    let text = cycles_text();
    let mut page = cycles_envelope();
    page["complete"] = json!(false);
    let checks = cycle_results(CYCLES_ENTRY, &page, &text, 1);
    assert!(checks.contains(&("graph.accounted", false)), "{checks:?}");
    assert!(checks.contains(&("graph.exit", false)), "{checks:?}");
    page["complete"] = json!(true);
    page["counts"]["out_of_scope"] = json!(0);
    let checks = cycle_results(CYCLES_ENTRY, &page, &text, 0);
    assert!(checks.contains(&("graph.accounted", false)), "{checks:?}");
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
fn impact_path_validation_accepts_only_root_relative_paths() {
    use super::graph::validate_entry;

    for (query, valid) in [
        ("dir/target.rs", true),
        ("./target", true),
        ("/dir/target.rs", false),
        ("dir/../target.rs", false),
        ("target", false),
        ("./", false),
        ("dir//target.rs", false),
        (r"dir/target\u007f.rs", false),
    ] {
        let raw = IMPACT_PATH_ENTRY.replace("./-dir/target.rs", query);
        let table = golden(&raw).unwrap();
        assert_eq!(validate_entry(&table.graphs[0]).is_ok(), valid, "{query:?}");
    }
}

#[test]
fn impact_without_mode_reads_as_name() {
    use super::graph::validate_entry;
    let implicit = golden(IMPACT_ENTRY).unwrap();
    let explicit = golden(&IMPACT_ENTRY.replace("depth = 2", "depth = 2\nmode = 'name'")).unwrap();
    assert_eq!(implicit.graphs, explicit.graphs);
    let long_name = IMPACT_ENTRY.replace(
        "query = \"target\"",
        &format!("query = '{}'", "x".repeat(257)),
    );
    assert!(validate_entry(&golden(&long_name).unwrap().graphs[0]).is_err());
}

#[test]
fn impact_path_argv_and_hard_checks_use_the_path_entry() {
    use super::{metrics::plan, runner::graph_args, types::EntryKind};
    let table = golden(&IMPACT_PATH_ENTRY.replace("./-dir/target.rs", "-dir/target.rs")).unwrap();
    let entry = &table.graphs[0];
    let path_plan = plan(&table).unwrap();
    let name_plan = plan(&golden(IMPACT_ENTRY).unwrap()).unwrap();
    assert_eq!(
        graph_args(std::path::Path::new("/c"), entry),
        [
            "graph",
            "impact",
            "--root",
            "/c",
            "--json",
            "--depth",
            "1",
            "--limit",
            "1000000",
            "--",
            "-dir/target.rs",
        ]
    );
    assert_eq!(entry.kind(), EntryKind::GraphImpactPath);
    assert_eq!(path_plan[0].checks(), name_plan[0].checks());
}

#[test]
fn impact_path_accounting_requires_the_matched_path() {
    use super::graph::{GraphEnvelope, GraphObservation, GraphOp, check};
    use super::types::CheckId;

    let text = graph_text(&[
        ("lib.rs", IMPACT_SOURCE),
        ("-dir/target.rs", "fn target() {}\n"),
    ]);
    let query = "./-dir/target.rs";
    for (input, target, pass) in [
        (
            query,
            json!({"path": "-dir/target.rs", "path_lossy": false}),
            true,
        ),
        (
            query,
            json!({"path": "-dir/target.rs", "path_lossy": true}),
            false,
        ),
        (
            query,
            json!({"path": "dir/target.rs", "path_lossy": false}),
            false,
        ),
        (query, json!({"name": "./-dir/target.rs"}), false),
        (
            r#"./\"quoted.rs"#,
            json!({"path": r#""\"quoted.rs""#, "path_lossy": false}),
            true,
        ),
        (
            concat!("dir/", "\\", "u202e.rs"),
            json!({"path": r#""dir/\342\200\256.rs""#, "path_lossy": false}),
            true,
        ),
    ] {
        let table = golden(&IMPACT_PATH_ENTRY.replace(query, input)).unwrap();
        let mut page = impact_path_envelope();
        page["query"] = target;
        for (key, number) in [("depth", 1), ("limit", 1000000), ("offset", 0)] {
            page["query"][key] = json!(number);
        }
        let observed = GraphObservation {
            page: GraphEnvelope::parse(page.to_string().as_bytes(), GraphOp::Impact).unwrap(),
            exit_code: 0,
        };
        let outcome = check(CheckId::GraphAccounted, &table.graphs[0], &observed, &text).unwrap();
        assert_eq!(outcome.is_pass(), pass, "{page}");
    }
}

fn impact_integrity_diagnostics<'a>(
    text: Option<&super::universe::TextUniverse>,
    cases: impl IntoIterator<Item = (&'a str, String, &'a str)>,
) {
    use super::graph::check_integrity;

    let mismatches: Vec<_> = cases
        .into_iter()
        .filter_map(|(case, source, expected)| {
            let golden = golden(&source).unwrap();
            let diagnostic = check_integrity(&golden.graphs[0], text)
                .err()
                .map(|err| err.to_string());
            (diagnostic.as_deref() != Some(expected)).then_some((case, expected, diagnostic))
        })
        .collect();
    assert!(
        mismatches.is_empty(),
        "(case, expected, actual): {mismatches:#?}"
    );
}

#[test]
fn impact_frozen_sites_must_match_the_oracle() {
    use super::graph::check_integrity;

    let text = path_text(IMPACT_SOURCE);
    let entry = golden(IMPACT_ENTRY).unwrap();
    check_integrity(&entry.graphs[0], Some(&text)).unwrap();
    impact_integrity_diagnostics(
        Some(&text),
        [
            (
                "unconfirmed column",
                IMPACT_ENTRY.replacen("column = 21", "column = 20", 1),
                "lib.rs:3:20 does not match frozen impact site \"target\"",
            ),
            (
                "unconfirmed name",
                IMPACT_ENTRY.replacen(
                    "name = \"refer\", role = \"call\"",
                    "name = \"outer\", role = \"call\"",
                    1,
                ),
                "lib.rs:4:23 does not match frozen impact site \"outer\"",
            ),
            (
                "unconfirmed role",
                IMPACT_ENTRY.replacen("role = \"ref\"", "role = \"import\"", 1),
                "lib.rs:3:13 does not match frozen impact site \"target\"",
            ),
            (
                "unconfirmed holder name",
                IMPACT_ENTRY.replacen(
                    "holder = { name = \"refer\"",
                    "holder = { name = \"other\"",
                    1,
                ),
                "lib.rs:3:13 does not match frozen impact site \"target\"",
            ),
            (
                "unconfirmed holder span",
                IMPACT_ENTRY.replacen("last_line = 3", "last_line = 4", 1),
                "lib.rs:3:13 does not match frozen impact site \"target\"",
            ),
            (
                "wrong macro flag",
                IMPACT_ENTRY.replacen("macro_argument = false", "macro_argument = true", 1),
                "lib.rs:2:14 does not match frozen impact site \"target\"",
            ),
            (
                "file outside the pinned text",
                IMPACT_ENTRY.replace(
                    "files = { \"lib.rs\" = \"source\" }",
                    "files = { \"lib.rs\" = \"source\", \"absent.rs\" = \"source\" }",
                ),
                "absent.rs is not in the pinned text universe",
            ),
            (
                "unconfirmed comparator call",
                IMPACT_ENTRY.replace(
                    "column = 13, callee = \"caller\"",
                    "column = 14, callee = \"caller\"",
                ),
                "lib.rs:4:14 is not a pinned call to \"caller\"",
            ),
        ],
    );
}

#[test]
fn impact_path_integrity_requires_top_level_seeds() {
    use super::graph::check_integrity;

    let table = golden(IMPACT_PATH_ENTRY).unwrap();
    let top_level = graph_text(&[
        ("lib.rs", IMPACT_SOURCE),
        ("-dir/target.rs", "fn target() {}"),
    ]);
    check_integrity(&table.graphs[0], Some(&top_level)).unwrap();
    let nested = graph_text(&[
        ("lib.rs", IMPACT_SOURCE),
        ("-dir/target.rs", "mod inner { fn target() {} }"),
    ]);
    impact_integrity_diagnostics(
        Some(&nested),
        [(
            "nested declaration",
            IMPACT_PATH_ENTRY.to_owned(),
            "lib.rs:3:13: \"target\" is not a top-level declaration of -dir/target.rs",
        )],
    );
}

#[test]
fn impact_path_integrity_excludes_the_query_file_at_hop_one() {
    let text = path_text(IMPACT_SOURCE);
    impact_integrity_diagnostics(
        Some(&text),
        [(
            "use in the seed file",
            IMPACT_PATH_ENTRY.replace("./-dir/target.rs", "./lib.rs"),
            "lib.rs:3:13: first-hop use of \"target\" is in the query file",
        )],
    );
}

#[test]
fn impact_path_integrity_requires_the_query_language_family() {
    let text = graph_text(&[
        ("lib.rs", IMPACT_SOURCE),
        ("-dir/target.rs", "fn target() {}"),
        ("other.py", "target()\n"),
    ]);
    let entry = IMPACT_PATH_ENTRY.replace(
        r#"files = { "lib.rs" = "source" }"#,
        r#"files = { "lib.rs" = "source", "other.py" = "source" }"#,
    );
    let (head, _) = entry.split_once("sites = [").unwrap();
    let (_, tail) = entry.split_once("]\nfiles = ").unwrap();
    let site = r#"{ hop = 1, path = "other.py", line = 1, column = 0, name = "target", role = "call", macro_argument = false }"#;
    let caller = r#"{ hop = 2, path = "other.py", line = 1, column = 0, callee = "target", family = "python", namespace = "fn" }"#;
    let diagnostic =
        "other.py:1:0: use of \"target\" is outside the language family of -dir/target.rs";
    impact_integrity_diagnostics(
        Some(&text),
        [
            (
                "site family",
                format!("{head}sites = [{site}]\nfiles = {tail}"),
                diagnostic,
            ),
            (
                "later-hop caller family",
                entry
                    .replace("depth = 1", "depth = 2")
                    .replace("callers = []", &format!("callers = [{caller}]")),
                diagnostic,
            ),
        ],
    );
}

#[test]
fn impact_frozen_sites_and_comparator_calls_require_valid_relations() {
    impact_integrity_diagnostics(
        None,
        [
            ("depth zero", IMPACT_ENTRY.replace("depth = 2", "depth = 0"), "graph depth must be 1 to 3"),
            ("depth above three", IMPACT_ENTRY.replace("depth = 2", "depth = 4"), "graph depth must be 1 to 3"),
            ("site hop beyond depth", IMPACT_ENTRY.replacen("hop = 2", "hop = 3", 1),
             "invalid frozen impact site: (3, \"lib.rs\", 4, 23, \"refer\")"),
            ("first-hop site with another name", IMPACT_ENTRY.replacen("name = \"target\"", "name = \"other\"", 1),
             "invalid frozen impact site: (1, \"lib.rs\", 2, 14, \"other\")"),
            ("later-hop site that is not a call", IMPACT_ENTRY.replace("name = \"refer\", role = \"call\"", "name = \"refer\", role = \"ref\""),
             "invalid frozen impact site: (2, \"lib.rs\", 4, 23, \"refer\")"),
            ("site path absent from files", IMPACT_ENTRY.replacen("path = \"lib.rs\"", "path = \"other.rs\"", 1),
             "invalid frozen impact site: (1, \"other.rs\", 2, 14, \"target\")"),
            ("duplicate site", IMPACT_ENTRY.replacen("column = 21", "column = 13", 1),
             "duplicate frozen impact site: (1, \"lib.rs\", 3, 13, \"target\")"),
            ("holder outside site line", IMPACT_ENTRY.replace("line = 3, column = 21", "line = 2, column = 21"),
             "invalid frozen impact holder"),
            ("duplicate comparator call", IMPACT_ENTRY.replace("callers = [", "callers = [\n  { hop = 1, path = \"lib.rs\", line = 2, column = 14, callee = \"target\", family = \"rust\", namespace = \"fn\" },"),
             "invalid or duplicate frozen impact caller: (1, \"lib.rs\", 2, 14, \"target\")"),
            ("first-hop comparator call to another name", IMPACT_ENTRY.replace("callee = \"target\"", "callee = \"other\""),
             "invalid or duplicate frozen impact caller: (1, \"lib.rs\", 2, 14, \"other\")"),
            ("comparator path absent from files", IMPACT_ENTRY.replace("path = \"lib.rs\", line = 4, column = 13, callee", "path = \"other.rs\", line = 4, column = 13, callee"),
             "invalid or duplicate frozen impact caller: (2, \"other.rs\", 4, 13, \"caller\")"),
        ],
    );
}

#[test]
fn impact_frozen_first_hop_requires_a_matching_exit() {
    use super::graph::check_integrity;

    let empty = r#"
[[graph]]
id = "skim-G97"
op = "impact"
query = "target"
depth = 2
complete = false
exit = 1
sites = []
files = {}
callers = []
"#;
    let entry = golden(empty).unwrap();
    check_integrity(&entry.graphs[0], None).unwrap();
    let no_first_hop = IMPACT_ENTRY.replace("exit = 0", "exit = 1");
    let (before, sites) = no_first_hop.split_once("sites = [\n").unwrap();
    let (_, later) = sites.split_once("  { hop = 2").unwrap();
    impact_integrity_diagnostics(
        None,
        [
            (
                "later hops without a first hop",
                format!("{before}sites = [\n  {{ hop = 2{later}"),
                "impact cannot have files or later hops without a first hop",
            ),
            (
                "exit zero without a first hop",
                empty.replace("exit = 1", "exit = 0"),
                "graph exit does not match its frozen answer",
            ),
            (
                "exit one with a first hop",
                no_first_hop,
                "graph exit does not match its frozen answer",
            ),
        ],
    );
}

fn impact_failures(
    entry: &str,
    page: &Value,
    text: &super::universe::TextUniverse,
    exit_code: i32,
) -> Vec<&'static str> {
    use super::graph::{GraphEnvelope, GraphObservation, GraphOp, check};
    use super::metrics::plan;

    let golden = golden(entry).unwrap();
    let observed = GraphObservation {
        page: GraphEnvelope::parse(page.to_string().as_bytes(), GraphOp::Impact).unwrap(),
        exit_code,
    };
    plan(&golden).unwrap()[0]
        .checks()
        .into_iter()
        .filter(|&id| {
            !check(id, &golden.graphs[0], &observed, text)
                .unwrap()
                .is_pass()
        })
        .map(|id| id.as_str())
        .collect()
}

#[test]
fn impact_hard_checks_reject_wrong_roles_sites_files_and_comparator_calls() {
    let text = path_text(IMPACT_SOURCE);
    let failures = |page, exit_code| impact_failures(IMPACT_ENTRY, &page, &text, exit_code);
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

#[test]
fn impact_recall_rejects_extra_first_hop_ref_with_all_frozen_sites_present() {
    let text = path_text(IMPACT_SOURCE);
    let mut page = impact_envelope();
    let mut extra = page["edges"][2].clone();
    extra["column"] = json!(22);
    page["edges"].as_array_mut().unwrap().insert(3, extra);
    page["hops"][0] = json!({"hop":1,"listed":4,"total":4,"hidden":0});
    assert_eq!(
        impact_failures(IMPACT_ENTRY, &page, &text, 0),
        ["graph.impact_recall"]
    );
}

#[test]
fn impact_role_check_rejects_inconsistent_assignments_without_role_mismatches() {
    let text = path_text(IMPACT_SOURCE);
    // Leave edges[3] unfrozen so a role change cannot fail the comparator check.
    let entry = IMPACT_ENTRY.replace(
        "  { hop = 2, path = \"lib.rs\", line = 4, column = 13, callee = \"caller\", family = \"rust\", namespace = \"fn\" },\n",
        "",
    );
    let page = impact_envelope();
    assert!(impact_failures(&entry, &page, &text, 0).is_empty());
    let mismatches: Vec<_> = [
        ("later-hop ref", "/edges/3/role", json!("ref")),
        ("later-hop import", "/edges/3/role", json!("import")),
        ("ref with a definition", "/edges/1/definition", json!(1)),
        ("ref without name_only", "/edges/1/name_only", json!(false)),
        ("ref with assigned kind", "/edges/1/kind", json!("assigned")),
        (
            "assigned call without a definition",
            "/edges/0/definition",
            Value::Null,
        ),
        (
            "assigned call with name_only",
            "/edges/0/name_only",
            json!(true),
        ),
        (
            "assigned call with name_only kind",
            "/edges/0/kind",
            json!("name_only"),
        ),
        ("call with definition zero", "/edges/3/definition", json!(0)),
    ]
    .into_iter()
    .filter_map(|(case, key, value)| {
        let mut bad = page.clone();
        *bad.pointer_mut(key).unwrap() = value;
        let failures = impact_failures(&entry, &bad, &text, 0);
        (failures != ["graph.impact_role_right"]).then_some((case, failures))
    })
    .collect();
    assert!(
        mismatches.is_empty(),
        "(case, failed checks): {mismatches:#?}"
    );
}

#[test]
fn impact_files_check_requires_an_edge_for_each_summary_path() {
    let text = graph_text(&[
        ("lib.rs", IMPACT_SOURCE),
        ("other.rs", "fn more() { caller(); }\n"),
    ]);
    let entry = IMPACT_ENTRY.replace(
        "files = { \"lib.rs\" = \"source\" }",
        "files = { \"lib.rs\" = \"source\", \"other.rs\" = \"source\" }",
    );
    let mut page = impact_envelope();
    page["parse"]["admitted"] = json!(2);
    page["parse"]["files"] = json!(2);
    page["files"]
        .as_array_mut()
        .unwrap()
        .push(json!({"path":"other.rs","path_lossy":false,"file_kind":"source"}));
    assert_eq!(
        impact_failures(&entry, &page, &text, 0),
        ["graph.impact_files"]
    );
}

#[test]
fn impact_files_check_rejects_a_lossy_summary_path() {
    let text = path_text(IMPACT_SOURCE);
    let mut page = impact_envelope();
    page["files"][0]["path_lossy"] = json!(true);
    assert_eq!(
        impact_failures(IMPACT_ENTRY, &page, &text, 0),
        ["graph.impact_files"]
    );
}

#[test]
fn impact_contains_callers_requires_first_hop_calls_not_in_the_comparator() {
    let text = path_text(IMPACT_SOURCE);
    let entry = IMPACT_ENTRY.replace(
        "  { hop = 1, path = \"lib.rs\", line = 2, column = 14, callee = \"target\", family = \"rust\", namespace = \"fn\" },\n",
        "",
    );
    let mut page = impact_envelope();
    assert!(impact_failures(&entry, &page, &text, 0).is_empty());
    // Retain the coordinate and holder, but report a ref instead of the call.
    page["edges"][0]["role"] = json!("ref");
    page["edges"][0]["definition"] = Value::Null;
    page["edges"][0]["kind"] = json!("name_only");
    page["edges"][0]["name_only"] = json!(true);
    assert_eq!(
        impact_failures(&entry, &page, &text, 0),
        ["graph.impact_role_right", "graph.impact_contains_callers"],
    );
}
