//! End-to-end contracts for `skim graph callers`.

mod common;

use std::fs;

use common::search_repo::SearchRepo;
use serde_json::{Value, json};

const HIT: &str = "fn caller() { target(); }";
const COVERAGE: &str = "skim graph: coverage: complete false; parse_cap: 1 files, 1 matched — use --root to narrow the graph\n";

#[test]
fn callers_list_each_edge_with_its_kind_and_source_line() {
    let repo = SearchRepo::new();
    repo.write("a.rs", format!("fn target() {{}}\n{HIT}\n"));
    repo.write("b.rs", "fn other() { target(); }\n");
    let run = repo.graph(&["callers", "target"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(
        run.lines(),
        [
            "hop 1: rust fn target",
            "a.rs:2: [caller] (def 1) fn caller() { target(); }",
            "b.rs:1: [other] (name_only) fn other() { target(); }",
            "complete: true",
        ]
    );
    assert!(run.stderr.is_empty(), "{run:?}");
    let value = repo.graph(&["callers", "target", "--json"]).json(0);
    assert_eq!(value["version"], 1);
    assert_eq!(value["op"], "callers");
    assert_eq!(
        value["query"],
        json!({"name":"target", "depth":1, "limit":100, "offset":0, "definitions":1})
    );
    assert_eq!(
        value["edges"],
        json!([
            {"path":"a.rs", "path_lossy":false, "line":2, "column":14, "hop":1,
             "callee":"target", "family":"rust", "namespace":"fn", "holder":{"name":"caller", "first_line":2, "callable":true},
             "kind":"assigned", "def_line":1, "back_edge":false, "name_only":false,
             "text":HIT, "text_reason":null, "truncated_bytes":0},
            {"path":"b.rs", "path_lossy":false, "line":1, "column":13, "hop":1,
             "callee":"target", "family":"rust", "namespace":"fn", "holder":{"name":"other", "first_line":1, "callable":true},
             "kind":"name_only", "def_line":null, "back_edge":false, "name_only":true,
             "text":"fn other() { target(); }", "text_reason":null, "truncated_bytes":0},
        ])
    );
}

#[test]
fn assigned_edges_agree_with_search_on_separate_lines() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "fn target() {}\nfn caller() {\n    target();\n    other.target();\n}\n",
    );
    repo.write("b.rs", "\nfn target() {}\nfn second() { target(); }\n");
    repo.write(
        "c.rs",
        "use pkg::target;\nfn target() {}\nfn third() { target(); }\n",
    );
    let graph = repo.graph(&["callers", "target"]);
    let search = repo.search(&["target", "--all"]);
    for run in [&graph, &search] {
        assert_eq!(run.code, 0, "{run:?}");
        let assigned: Vec<_> = run
            .stdout
            .lines()
            .filter_map(|line| {
                let (site, rest) = line.split_once(": [")?;
                let (_, definition) = rest.split_once("(def ")?;
                Some((site.trim_start(), definition.split_once(')')?.0))
            })
            .collect();
        assert_eq!(assigned, [("a.rs:3", "1"), ("b.rs:3", "2")], "{run:?}");
    }
}

#[test]
fn mixed_call_shapes_keep_separate_edges_on_one_line() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "fn target() {}\nfn caller() { target(); other.target(); }\n",
    );
    repo.write("b.rs", "fn target() {}\nfn second() { target(); }\n");
    let graph = repo.graph(&["callers", "target", "--json"]).json(0);
    let sites: Vec<_> = graph["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| {
            (
                &edge["path"],
                &edge["line"],
                &edge["kind"],
                &edge["def_line"],
            )
        })
        .collect();
    assert_eq!(
        sites,
        [
            (&json!("a.rs"), &json!(2), &json!("assigned"), &json!(1)),
            (&json!("b.rs"), &json!(2), &json!("assigned"), &json!(1)),
            (&json!("a.rs"), &json!(2), &json!("name_only"), &Value::Null),
        ]
    );
    let search = repo.search(&["target", "--all"]);
    assert_eq!(search.code, 0, "{search:?}");
    let mixed = search
        .stdout
        .lines()
        .find(|line| line.trim_start().starts_with("a.rs:2:"))
        .unwrap();
    assert!(mixed.contains("target(); other.target();"), "{mixed:?}");
    assert!(!mixed.contains("(def "), "{mixed:?}");
    assert!(
        search
            .stdout
            .lines()
            .any(|line| line.contains("b.rs:2:") && line.contains("(def 1)"))
    );
}

#[test]
fn invalid_callers_arguments_print_only_the_graph_usage_error() {
    let repo = SearchRepo::new();
    let bad_name = "x".repeat(257);
    let name_error = "NAME must be a bare identifier of at most 256 bytes";
    for (args, expected) in [
        (&["missing"][..], "unknown operation; run skim graph --help"),
        (&["callers"][..], "callers needs one NAME"),
        (&["callers", "x", "y"][..], "callers takes one NAME"),
        (&["callers", "x.y"][..], name_error),
        (&["callers", &bad_name][..], name_error),
        (&["callers", "--", "-x"][..], name_error),
        (
            &["callers", "x", "--bogus"][..],
            "unknown flag \"--bogus\"; run skim graph --help",
        ),
        (
            &["callers", "x", "--def"][..],
            "unknown flag \"--def\"; run skim graph --help",
        ),
        (
            &["callers", "x!"][..],
            "drop the ! from NAME; macro calls are listed with namespace macro",
        ),
        (
            &["callers", "x", "--depth=0"][..],
            "--depth needs a whole number from 1 to 3, got \"0\"",
        ),
        (
            &["callers", "x", "--depth=4"][..],
            "--depth needs a whole number from 1 to 3, got \"4\"",
        ),
        (
            &["callers", "x", "--limit=0"][..],
            "--limit needs a whole number from 1 to 1000000, got \"0\"",
        ),
        (
            &["callers", "x", "--limit=1000001"][..],
            "--limit needs a whole number from 1 to 1000000, got \"1000001\"",
        ),
        (
            &["callers", "x", "--offset=4294967296"][..],
            "--offset needs a whole number from 0 to 4294967295, got \"4294967296\"",
        ),
    ] {
        let run = repo.graph(args);
        assert_eq!(run.code, 2, "{args:?}: {run:?}");
        assert_eq!(run.stdout, "", "{args:?}");
        assert_eq!(run.stderr, format!("skim graph: {expected}\n"), "{args:?}");
    }
}

#[test]
fn usage_error_with_json_prints_one_object_and_one_diagnostic() {
    let repo = SearchRepo::new();
    let run = repo.graph(&["callers", "--json"]);
    assert_eq!(run.json(2), json!({"error":"callers needs one NAME"}));
    assert_eq!(run.stderr, "skim graph: callers needs one NAME\n");
}

#[test]
fn graph_help_names_the_operations_flags_bounds_and_coverage_rule() {
    let repo = SearchRepo::new();
    let help = repo.graph(&["--help"]);
    for run in [repo.graph(&[]), repo.graph(&["callers", "--help"])] {
        assert_eq!(run.code, 0, "{run:?}");
        assert_eq!(run.stdout, help.stdout);
        assert!(run.stderr.is_empty(), "{run:?}");
    }
    assert_eq!(help.code, 0, "{help:?}");
    assert!(help.stderr.is_empty(), "{help:?}");
    for phrase in [
        "callers NAME  List calls of NAME.",
        "path A B",
        "--depth N     Walk 1 to 3 hops (default 1).",
        "--limit N     List 1 to 1000000 edges (default 100).",
        "--offset N    Skip 0 to 4294967295 edges (default 0).",
        "--json",
        "--root DIR",
        "-h, --help",
        "--            End flags.",
        "A call between files is name_only.",
        "Skim includes tracked hidden and secret-bearing files. Their lines can print.",
        concat!(
            "complete is false when a walk bound or a holder name above 256 bytes hides an edge, or when an admitted code file was not parsed and a contained re-read of that file finds a whole-word match of an expanded name. ",
            "A parsed file whose tree has a syntax error keeps its edges, and it is read again in the same way. ",
            "A failed re-read, a file that is now left out, a re-read above its byte bound, a name set above its pattern bound, or a matcher that does not compile counts as a match. ",
            "An admitted code file is a file in the universe whose language has a call grammar. ",
            "Other files and universe left-out files are outside complete."
        ),
    ] {
        assert!(help.stdout.contains(phrase), "missing {phrase:?}: {help:?}");
    }
}

fn parse_cap_repo() -> SearchRepo {
    let repo = SearchRepo::new();
    // Once past the 1 MiB parse bound, but still in the text universe.
    repo.write("cut.rs", format!("// target\n//{}\n", "x".repeat(1 << 20)));
    repo
}

#[test]
fn parse_cut_with_a_match_discloses_incomplete_coverage_with_or_without_edges() {
    let repo = parse_cap_repo();
    for (code, edges) in [(1, 0), (0, 1)] {
        if edges == 1 {
            repo.write("ok.rs", HIT);
        }
        let run = repo.graph(&["callers", "target", "--json"]);
        let value = run.json(code);
        assert_eq!(value["edges"].as_array().unwrap().len(), edges);
        assert_eq!(value["complete"], false);
        assert_eq!(
            value["bounds"]["class_a"],
            json!({"parse_cap":{"files":1,"matched":1}})
        );
        assert_eq!(run.stderr, COVERAGE);
        let text = repo.graph(&["callers", "target"]);
        assert_eq!(text.code, code, "{text:?}");
        let expected = if edges == 0 {
            "complete: false\n"
        } else {
            "hop 1: rust fn target\nok.rs:1: [caller] (name_only) fn caller() { target(); }\ncomplete: false\n"
        };
        assert_eq!(text.stdout, expected);
        assert_eq!(text.stderr, COVERAGE);
    }
}

#[test]
fn a_typo_reports_a_complete_empty_answer_and_zero_definitions() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "fn cible() {}\nfn caller() { cible(); }\n");
    for (name, definitions) in [("ciblé", 0), ("caller", 1)] {
        let run = repo.graph(&["callers", name, "--json"]);
        let value = run.json(1);
        assert_eq!(value["complete"], true);
        assert_eq!(value["edges"], json!([]));
        assert_eq!(value["query"]["definitions"], definitions);
        assert_eq!(
            run.stderr,
            format!(
                "skim graph: no call of \"{name}\" in 1 parsed files ({definitions} definitions)\n"
            )
        );
    }
}

#[test]
fn a_code_file_above_the_universe_cap_does_not_make_the_answer_incomplete() {
    let repo = SearchRepo::new();
    repo.write("ok.rs", HIT);
    let big = fs::File::create(repo.root().join("big.rs")).unwrap();
    big.set_len(5 * 1024 * 1024 + 1).unwrap();
    let run = repo.graph(&["callers", "target", "--json"]);
    let value = run.json(0);
    assert_eq!(value["complete"], true);
    assert_eq!(value["left_out"]["too_large"], 1);
    assert_eq!(value["parse"]["admitted"], 1);
    assert_eq!(value["edges"].as_array().unwrap().len(), 1);
    assert_eq!(value["edges"][0]["text"], HIT);
    assert_eq!(
        run.stderr,
        "skim graph: coverage: complete true; too_large: 1 files left out — use --root to narrow the graph\n"
    );
}

#[test]
fn malformed_python_and_rust_keep_formed_edges_and_check_whole_words() {
    for (file, formed, source) in [
        (
            "a.py",
            "formed()",
            "def holder():\n    formed()\n    target(\n",
        ),
        (
            "a.rs",
            "formed();",
            "fn holder() {\n    formed();\n    target(\n}\n",
        ),
    ] {
        for matches in [true, false] {
            let repo = SearchRepo::new();
            let source = if matches {
                source.to_owned()
            } else {
                source.replace("target", "target_suffix")
            };
            repo.write(file, source);
            let kept = repo.graph(&["callers", "formed", "--json"]).json(0);
            assert_eq!(kept["edges"].as_array().unwrap().len(), 1, "{file}: {kept}");
            assert_eq!(kept["edges"][0]["path"], file);
            assert_eq!(kept["edges"][0]["line"], 2);
            assert_eq!(kept["edges"][0]["text"], format!("    {formed}"));
            let run = repo.graph(&["callers", "target", "--json"]);
            // The unclosed call yields no site. The word check must still
            // detect the possible call when the whole name occurs.
            let value = run.json(1);
            assert_eq!(value["edges"], json!([]));
            assert_eq!(value["parse"]["syntax_error"], 1, "{file}: {run:?}");
            assert_eq!(value["complete"], !matches, "{file}: {run:?}");
            assert_eq!(
                value["bounds"]["class_a"],
                json!({"syntax_error":{"files":1,"matched":usize::from(matches)}})
            );
            assert_eq!(
                run.stderr.lines().next().unwrap(),
                format!(
                    "skim graph: coverage: complete {}; syntax_error: 1 files, {} matched — use --root to narrow the graph",
                    !matches,
                    usize::from(matches)
                )
            );
        }
    }
}

#[test]
fn path_prints_the_first_shortest_chain_in_caller_to_target_order() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "fn target() {}\nfn bridge() { target(); }\nfn start() { bridge(); bridge(); }\nfn unused() { target(); }\n",
    );
    repo.write("b.rs", "fn target() {}\n");
    let text = repo.graph(&["path", "start", "target"]);
    assert_eq!(text.code, 0, "{text:?}");
    assert!(text.stderr.is_empty(), "{text:?}");
    assert_eq!(
        text.stdout,
        "path: rust fn start -> target (2 hops, assigned)\n\
         a.rs:3: [start] (def 2) fn start() { bridge(); bridge(); }\n\
         a.rs:2: [bridge] (def 1) fn bridge() { target(); }\n\
         other shortest chains: 1\n\
         complete: true\n"
    );

    let json = repo.graph(&["path", "start", "target", "--json"]);
    assert_eq!(json.code, 0, "{json:?}");
    assert_eq!(json.stdout.lines().count(), 1);
    assert!(json.stderr.is_empty(), "{json:?}");
    let json: Value = serde_json::from_str(&json.stdout).unwrap();
    assert_eq!(json["version"], 1);
    assert_eq!(json["op"], "path");
    assert_eq!(json["complete"], true);
    assert_eq!(json["chain_name_only"], false);
    assert_eq!(json["other_chains"], 1);
    assert_eq!(json["other_chains_capped"], false);
    assert_eq!(json["cost"]["chains_counted"], 2);
    assert_eq!(json["parse"]["files"], 2);
    assert_eq!(json["bounds"]["class_a"], json!({}));
    assert_eq!(json["left_out"]["unreadable"], 0);
    assert_eq!(json["notices"], json!([]));
    assert_eq!(json["hops"][0]["total"], 2);
    assert_eq!(json["hops"][0]["listed"], 1);
    assert_eq!(
        json["query"],
        json!({"from":"start", "to":"target", "max_depth":3, "from_definitions":1, "to_definitions":2})
    );
    assert_eq!(json["chain"].as_array().unwrap().len(), 2);
    assert_eq!(json["chain"][0]["holder"]["name"], "start");
    assert_eq!(json["chain"][0]["callee"], "bridge");
    assert_eq!(json["chain"][0]["def_line"], 2);
    assert_eq!(json["chain"][1]["holder"]["name"], "bridge");
    assert_eq!(json["chain"][1]["callee"], "target");
    assert_eq!(json["chain"][1]["def_line"], 1);
    assert_eq!(
        json["nodes"],
        json!([
            {"path":"a.rs", "path_lossy":false, "name":"bridge", "first_line":2},
            {"path":"a.rs", "path_lossy":false, "name":"start", "first_line":3}
        ])
    );
}

#[test]
fn path_distinguishes_no_chain_from_an_incomplete_walk() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "fn start() {}\nfn target() {}\n");
    let empty = repo.graph(&["path", "start", "target", "--json"]);
    assert_eq!(empty.code, 1, "{empty:?}");
    assert_eq!(
        empty.stderr,
        "skim graph: no chain from \"start\" to \"target\" within 3 hops in 1 parsed files (1 and 1 definitions)\n"
    );
    let json: Value = serde_json::from_str(&empty.stdout).unwrap();
    assert_eq!(json["complete"], true);
    assert_eq!(json["chain"], json!([]));
    assert_eq!(json["nodes"], json!([]));
    assert_eq!(json["cost"]["chains_counted"], 0);

    repo.write("b.rs", format!("fn {}() {{ target(); }}", "x".repeat(257)));
    let missing = repo.graph(&["path", "start", "target"]);
    assert_eq!(missing.code, 1, "{missing:?}");
    assert_eq!(missing.stdout, "complete: false\n");
    let coverage = "skim graph: coverage: complete false; hop 1: 0 names not expanded; 1 edges hidden (names 0, nodes 0, edges 0, long holders 1) — use --root to narrow the graph\n";
    assert_eq!(missing.stderr, coverage);

    repo.write("a.rs", "fn start() { target(); }\n");
    let found = repo.graph(&["path", "start", "target"]);
    assert_eq!(found.code, 0, "{found:?}");
    assert!(
        found
            .stdout
            .starts_with("path: rust fn start -> target (1 hop, name_only)\n")
    );
    assert!(found.stdout.ends_with("complete: false\n"));
    assert_eq!(found.stderr, coverage);
}

#[cfg(unix)]
#[test]
fn path_only_changes_its_exit_code_for_a_closed_stdout() {
    use std::process::Stdio;

    let repo = SearchRepo::new();
    let args = ["path", "missing", "target"];
    let open = repo.graph(&args);
    assert_eq!(open.code, 1, "{open:?}");
    assert!(open.stderr.contains("no chain from"), "{open:?}");
    for stdout in [false, true] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let mut command = repo.std_graph_command(&args);
        if stdout {
            command.stdout(Stdio::from(writer));
        } else {
            command.stderr(Stdio::from(writer));
        }
        let result = command.output().unwrap();
        assert_eq!(
            result.status.code(),
            Some(if stdout { 141 } else { 1 }),
            "{result:?}"
        );
        if !stdout {
            assert_eq!(result.stdout, open.stdout.as_bytes());
        }
    }
    let invalid = repo.graph(&["path", "target", "target"]);
    assert_eq!(invalid.code, 2, "{invalid:?}");
    assert!(invalid.stdout.is_empty(), "{invalid:?}");
    assert!(
        invalid
            .stderr
            .contains("skim graph callers target --depth 3")
    );
}

#[cfg(unix)]
#[test]
fn a_stdout_pipe_closed_after_the_first_line_exits_141() {
    use std::io::{BufRead as _, BufReader};
    use std::process::Stdio;

    let repo = SearchRepo::new();
    // The text bound counts characters, not bytes. Use enough multibyte text
    // that the page cannot fit in the default pipe on Linux or macOS.
    let row = format!("    target(); // {}\n", "😀".repeat(69));
    repo.write("a.rs", format!("fn caller() {{\n{}}}\n", row.repeat(1000)));
    let args = ["callers", "target", "--limit", "1000"];
    let open = repo.graph(&args);
    assert_eq!(open.code, 0, "{}", open.stderr);
    assert!(open.stdout.len() > 64 * 1024);
    assert!(open.stdout.ends_with("complete: true\n"));

    let mut child = repo
        .std_graph_command(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reader = BufReader::with_capacity(64, child.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    drop(reader);
    let output = child.wait_with_output().unwrap();
    assert_eq!(line, "hop 1: rust fn target\n");
    assert_eq!(output.status.code(), Some(141), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[cfg(unix)]
#[test]
fn a_closed_stderr_pipe_preserves_the_exit_and_the_incomplete_answer() {
    use std::process::Stdio;

    let repo = parse_cap_repo();
    let open = repo.graph(&["callers", "target"]);
    assert_eq!(open.code, 1, "{open:?}");
    assert_eq!(open.stdout, "complete: false\n");
    assert_eq!(open.stderr, COVERAGE);
    for debug in ["0", "1"] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let closed = repo
            .std_graph_command(&["callers", "target"])
            .env("SKIM_DEBUG", debug)
            .stderr(Stdio::from(writer))
            .output()
            .unwrap();
        assert_eq!(closed.status.code(), Some(open.code), "{closed:?}");
        assert_eq!(closed.stdout, open.stdout.as_bytes());
    }
}
