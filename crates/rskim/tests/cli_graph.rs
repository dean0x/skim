//! End-to-end contracts for `skim graph`.

mod common;

use std::fs;

use common::search_repo::{SearchRepo, finish};
use serde_json::{Value, json};

#[test]
fn a_thread_limit_of_the_user_bounds_the_pool_and_keeps_the_answer() {
    let repo = SearchRepo::new();
    repo.write("target.rs", "pub fn target() {}\n");
    for i in 0..20 {
        repo.write(
            &format!("m{i}.rs"),
            format!("pub fn caller_{i}() {{ target(); }}\n"),
        );
    }
    let run = |limit: Option<&str>, debug: bool| {
        let mut cmd = repo.skim();
        if let Some(limit) = limit {
            cmd.env("RAYON_NUM_THREADS", limit);
        }
        if debug {
            cmd.env("SKIM_DEBUG", "1");
        }
        finish(cmd.args(["graph", "callers", "target"]))
    };
    let debug = run(Some("1"), true).stderr;
    assert!(
        debug.contains("skim graph [debug]: pool threads: 1\n"),
        "{debug}"
    );
    let (plain, limited) = (run(None, false), run(Some("1"), false));
    assert_eq!(plain.code, 0, "{}", plain.stderr);
    assert_eq!(limited.code, 0, "{}", limited.stderr);
    assert_eq!(limited.stdout, plain.stdout);
    assert_eq!(limited.stderr, plain.stderr);
}

#[test]
fn graph_uses_rust_macro_items_and_preserves_qualified_macro_calls() {
    let repo = SearchRepo::new();
    repo.write(
        "lib.rs",
        "cfg_rt! {\n    crate::m::cfg_rt! {\n        crate::m::cfg_rt! { fn hidden() {} }\n        fn target() {}\n    }\n    fn outer_item() {}\n}\nfn caller() { target(); }\n",
    );

    for (op, field) in [("callers", "def_line"), ("impact", "definition")] {
        let macros = repo.graph(&[op, "cfg_rt", "--json"]).json(0);
        let sites = macros["edges"].as_array().unwrap();
        assert_eq!(sites.len(), 3);
        for (index, site) in sites.iter().enumerate() {
            assert_eq!(site["namespace"], "macro");
            assert_eq!(site["line"], index + 1);
        }
        let target = repo.graph(&[op, "target", "--json"]).json(0);
        assert_eq!(target["query"]["definitions"], 1);
        assert_eq!(target["edges"][0][field], 4);
    }
    let path = repo.graph(&["path", "caller", "target", "--json"]).json(0);
    assert_eq!(path["chain"][0]["def_line"], 4);
    let file = repo.graph(&["impact", "./lib.rs", "--json"]).json(1);
    assert_eq!(file["seeds"], json!(["caller", "outer_item", "target"]));
}

#[test]
fn graph_misses_report_exact_unread_macro_counts_for_each_query_name() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "bad! { \"target target\" => other }\nbad! { \"target\" => other }\nbad! { \"start\" => other }\n",
    );
    repo.write(
        "b.rs",
        "bad! { \"target\" => other }\nbad! { \"target_extra Target étarget $target\" => other }\n",
    );
    let count = "3 macro blocks in 2 files not read";
    let cases: [(&[&str], String, Value); 3] = [
        (
            &["callers", "target"],
            format!("no call of \"target\" in 2 parsed files (0 definitions); {count}"),
            json!(3),
        ),
        (
            &["impact", "target"],
            format!("no use of \"target\" in 2 parsed files (0 definitions); {count}"),
            json!(3),
        ),
        (
            &["path", "start", "target"],
            format!(
                "no chain from \"start\" to \"target\" within 3 hops in 2 parsed files (0 definitions and 0 definitions); \"start\": 1 macro block in 1 file not read; \"target\": {count}"
            ),
            json!({"from": 1, "to": 3}),
        ),
    ];
    for (args, note, counts) in cases {
        let text = repo.graph(args);
        assert_eq!(text.code, 1, "{text:?}");
        assert_eq!(text.stdout, "complete: true\n");
        assert_eq!(text.stderr, format!("skim graph: {note}\n"));

        let json_args = args.iter().copied().chain(["--json"]).collect::<Vec<_>>();
        let value = repo.graph(&json_args).json(1);
        assert_eq!(value["complete"], true);
        assert_eq!(value["query"]["macro_blocks_not_read"], counts);
        assert_eq!(value["notices"], json!([note]));
    }
}

#[cfg(unix)]
#[test]
fn graph_hit_notices_report_unread_macros_before_the_text_answer() {
    use std::io::Read as _;

    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "fn target() {}\nfn start() { target(); }\nbad! { target => start }\n",
    );
    let target = "skim graph: \"target\": 1 macro block in 1 file not read\n";
    let path = format!("skim graph: \"start\": 1 macro block in 1 file not read\n{target}");
    let cases: [(&[&str], &str, Value); 3] = [
        (&["callers", "target"], target, json!(1)),
        (&["impact", "target"], target, json!(1)),
        (
            &["path", "start", "target"],
            &path,
            json!({"from":1, "to":1}),
        ),
    ];
    for (args, notice, count) in cases {
        let (reader, writer) = std::io::pipe().unwrap();
        let mut child = repo
            .std_graph_command(args)
            .stdout(writer.try_clone().unwrap())
            .stderr(writer)
            .spawn()
            .unwrap();
        let mut merged = String::new();
        reader.take(64 * 1024).read_to_string(&mut merged).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(0));
        assert!(merged.starts_with(notice), "{merged}");
        assert_eq!(merged.matches("not read").count(), args.len() - 1);
        assert!(merged.ends_with("complete: true\n"), "{merged}");

        let json_args = args.iter().copied().chain(["--json"]).collect::<Vec<_>>();
        let value = repo.graph(&json_args).json(0);
        assert_eq!(value["complete"], true);
        assert_eq!(value["query"]["macro_blocks_not_read"], count);
        let notices = notice
            .lines()
            .map(|line| line.strip_prefix("skim graph: ").unwrap())
            .collect::<Vec<_>>();
        assert_eq!(value["notices"], json!(notices));
    }
}

#[cfg(unix)]
#[test]
fn graph_file_impact_reports_the_unread_macro_blocks_of_that_file() {
    use std::io::Read as _;

    let unread = "bitflags! { pub struct Flags: u32 { const ALPHA = 1; } }\n";
    let other = "fn other() {}\n";
    let user = "use crate::flags::Flags;\nfn run() { other(); }\n";
    let one = "flags.rs: 1 macro block not read; its items are not seeds";
    let two = "flags.rs: 2 macro blocks not read; their items are not seeds";
    let empty = "0 top-level declarations in flags.rs";
    let cases: [(String, i32, Value, Value, &[&str]); 4] = [
        (unread.into(), 1, json!([]), json!(1), &[one, empty]),
        (
            format!("{unread}{other}"),
            0,
            json!(["other"]),
            json!(1),
            &[one],
        ),
        (
            format!("{unread}{unread}{other}"),
            0,
            json!(["other"]),
            json!(2),
            &[two],
        ),
        (
            format!("cfg_rt! {{ pub struct Flags; }}\n{other}"),
            0,
            json!(["Flags", "other"]),
            Value::Null,
            &[],
        ),
    ];
    for (source, code, seeds, count, notes) in cases {
        let repo = SearchRepo::new();
        repo.write("flags.rs", &source);
        repo.write("user.rs", user);
        let args = ["impact", "flags.rs"];
        let stderr: String = notes.iter().map(|n| format!("skim graph: {n}\n")).collect();
        let text = repo.graph(&args);
        assert_eq!(text.code, code, "{text:?}");
        assert_eq!(text.stderr, stderr, "{source}");
        assert!(text.stdout.ends_with("complete: true\n"), "{text:?}");
        assert!(!text.stdout.contains("not read"), "{text:?}");

        let (reader, writer) = std::io::pipe().unwrap();
        let mut child = repo
            .std_graph_command(&args)
            .stdout(writer.try_clone().unwrap())
            .stderr(writer)
            .spawn()
            .unwrap();
        let mut merged = String::new();
        reader.take(64 * 1024).read_to_string(&mut merged).unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(code));
        if !count.is_null() {
            assert!(
                merged.starts_with(&format!("skim graph: {}\n", notes[0])),
                "{merged}"
            );
        }

        let value = repo.graph(&["impact", "flags.rs", "--json"]).json(code);
        assert_eq!(value["seeds"], seeds);
        assert_eq!(value["query"]["macro_blocks_not_read"], count);
        assert_eq!(value["query"]["seed_scan"], "verified");
        assert_eq!(value["complete"], true);
        assert_eq!(value["notices"], json!(notes));
    }
}

#[test]
fn graph_file_impact_quotes_the_path_in_the_unread_macro_notice() {
    // A PATH argument can hold a bidi control, which would reorder the notice.
    let name = "a\u{202e}b.rs";
    let repo = SearchRepo::new();
    repo.write(name, "bad! { target => other }\n");
    let text = repo.graph(&["impact", name]);
    assert_eq!(text.code, 1, "{text:?}");
    let notice = text.stderr.lines().next().unwrap();
    assert!(notice.starts_with("skim graph: \"a"), "{text:?}");
    assert!(notice.contains("1 macro block not read"), "{text:?}");
    assert!(!text.stderr.contains('\u{202e}'), "{text:?}");
}

#[test]
fn walk_reports_match_the_bytes_from_before_the_report_split() {
    let repo = SearchRepo::new();
    repo.write("target.rs", "pub fn target() {}\n");
    repo.write(
        "caller.rs",
        "use crate::target::target;\npub fn caller() { target(); target(); let _f = target; }\n",
    );
    repo.write("top.rs", "pub fn top() { caller(); }\n");
    repo.write("broken.rs", "fn malformed() { target(\n");

    // Save the stdout from before 341fdd0d. Fix only the elapsed time.
    let duration = regex::bytes::Regex::new(r#""duration_ms":[0-9]+"#).unwrap();
    let cases: [(&[&str], &str, &str); 4] = [
        (
            &[
                "callers", "target", "--depth", "2", "--limit", "2", "--offset", "1",
            ],
            include_str!("fixtures/graph/report_split/callers.text.stdout"),
            include_str!("fixtures/graph/report_split/callers.json.stdout"),
        ),
        (
            &["path", "top", "target"],
            include_str!("fixtures/graph/report_split/path.text.stdout"),
            include_str!("fixtures/graph/report_split/path.json.stdout"),
        ),
        (
            &["impact", "target", "--depth", "2"],
            include_str!("fixtures/graph/report_split/impact-name.text.stdout"),
            include_str!("fixtures/graph/report_split/impact-name.json.stdout"),
        ),
        (
            &["impact", "./target.rs", "--depth", "2"],
            include_str!("fixtures/graph/report_split/impact-path.text.stdout"),
            include_str!("fixtures/graph/report_split/impact-path.json.stdout"),
        ),
    ];
    for (args, text, json) in cases {
        for (flag, expected) in [(None, text), (Some("--json"), json)] {
            let output = repo
                .std_graph_command(args)
                .args(flag)
                .args(["--root", "."])
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(0), "{args:?} {flag:?}");
            let stdout = if flag.is_some() {
                assert!(duration.is_match(&output.stdout), "{args:?}");
                duration.replace(&output.stdout, &b"\"duration_ms\":0"[..])
            } else {
                output.stdout.as_slice().into()
            };
            assert_eq!(
                std::str::from_utf8(&stdout).unwrap(),
                expected,
                "{args:?} {flag:?}"
            );
        }
    }
}

#[test]
fn cycles_finds_a_group_in_the_selected_subtree_and_counts_out_of_scope() {
    let repo = SearchRepo::new();
    repo.write("src/a.ts", "import './b';\nimport 'NO_SPECIFIER_TEXT';\n");
    repo.write("src/b.ts", "import type { A } from './a';\n");
    repo.write("src/out.rs", "fn ignored() {}\n");
    repo.write("outside.ts", "import './outside';\n");
    let run = repo.graph(&["cycles", "--root", "src"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.stdout.contains("  example: a.ts -> b.ts -> a.ts\n"));
    assert!(!run.stdout.contains("NO_SPECIFIER_TEXT"));
    assert!(run.stdout.ends_with("complete: true\n"));
    let run = repo.graph(&["cycles", "--json", "--root=src"]);
    let value = run.json(0);
    assert_eq!(value["groups"][0]["kinds"], json!(["value", "type"]));
    assert_eq!(value["groups"][0]["load_time"], false);
    assert_eq!(value["groups"][0]["example"], json!(["a.ts", "b.ts"]));
    assert_eq!(value["groups"][0]["example_edges"], 2);
    assert_eq!(value["self_imports"], json!([]));
    assert_eq!(value["counts"]["resolved"], 2);
    assert_eq!(value["counts"]["unresolved"], 1);
    assert_eq!(value["counts"]["out_of_scope"], 1);
    assert!(!run.stdout.contains("NO_SPECIFIER_TEXT"));
}

#[test]
fn cycles_a_self_import_alone_exits_zero() {
    let repo = SearchRepo::new();
    repo.write("a.py", "import a\n");
    let value = repo.graph(&["cycles", "--json"]).json(0);
    assert_eq!(value["groups"], json!([]));
    assert_eq!(value["self_imports"][0]["example"], json!(["a.py"]));
    assert_eq!(value["self_imports"][0]["load_time"], true);
}

#[test]
fn cycles_complete_and_incomplete_misses_exit_one_with_different_notices() {
    let repo = SearchRepo::new();
    repo.write("a.ts", "import './not_found';\n");
    let open = repo.graph(&["cycles", "--json"]);
    assert_eq!(open.json(1)["complete"], true);
    assert_eq!(
        open.stderr,
        "skim graph: no import cycle in 1 parsed file\n"
    );
    let long = "never_print_this".repeat(20);
    repo.write("b.ts", format!("import './{long}';\n"));
    let cut = repo.graph(&["cycles", "--json"]);
    assert_eq!(cut.json(1)["complete"], false);
    assert_eq!(cut.json(1)["counts"]["dropped"], 1);
    assert_eq!(
        cut.stderr,
        "skim graph: coverage: complete false; 1 long specifier dropped — use --root to narrow the graph\n"
    );
    assert!(!cut.stdout.contains("never_print_this"));
}

#[test]
fn cycles_usage_errors_have_the_graph_error_shape() {
    let repo = SearchRepo::new();
    for (token, expected) in [
        ("--depth=1", "--depth does not apply to cycles"),
        ("--limit=1", "--limit does not apply to cycles"),
        ("--offset=1", "--offset does not apply to cycles"),
        ("name", "cycles takes no positional arguments"),
        ("--bad", "unknown flag \"--bad\"; run skim graph --help"),
    ] {
        let text = repo.graph(&["cycles", token]);
        assert_eq!(text.code, 2, "{text:?}");
        assert!(text.stdout.is_empty());
        let run = repo.graph(&["cycles", token, "--json"]);
        assert_eq!(run.json(2), json!({"error":expected}));
        assert_eq!(run.stderr, format!("skim graph: {expected}\n"));
        assert_eq!(run.stderr, text.stderr);
    }
}

#[test]
fn cycles_debug_separates_raw_rows_pairs_groups_and_omissions() {
    let repo = SearchRepo::new();
    repo.write("a\u{202e}.ts", "import './b';\nimport './b';\n");
    repo.write("b.ts", "import './a\u{202e}';\n");
    repo.write("big.ts", format!("// {}\n", "a".repeat(1024 * 1024)));
    repo.write("out.rs", "fn ignored() {}\n");
    let plain = repo.graph(&["cycles"]);
    assert_eq!(plain.code, 0);
    assert_eq!(
        plain.stderr,
        "skim graph: coverage: complete true; parse_cap: 1 file, 0 matched — use --root to narrow the graph\n"
    );
    let run = repo
        .std_graph_command(&["cycles"])
        .env("SKIM_DEBUG", "1")
        .output()
        .unwrap();
    assert_eq!(run.status.code(), Some(plain.code));
    assert_eq!(run.stdout, plain.stdout.as_bytes());
    let err = String::from_utf8(run.stderr).unwrap();
    let counts = err
        .lines()
        .find(|line| line.contains("specifier_rows_extracted_total="))
        .unwrap();
    for field in [
        "specifier_rows_extracted_max_file=2",
        r#"specifier_rows_extracted_max_path="\"a\\342\\200\\256.ts\"""#,
        "specifier_rows_extracted_total=3",
        "pairs_retained=2",
        "out_of_scope=1",
        r#"unparsed_by_reason={"parse_cap":1}"#,
        "groups=1",
        "self_imports=0",
        "largest_group=2",
        "longest_example_edges=2",
    ] {
        assert!(counts.contains(field), "missing {field}: {counts}");
    }
    let batches: Vec<_> = err
        .lines()
        .filter(|line| line.contains("unparsed_paths_by_reason="))
        .collect();
    assert_eq!(
        batches,
        [
            r#"skim graph [debug]: unparsed_paths_batch=1/1 unparsed_paths_by_reason={"parse_cap":["big.ts"]}"#
        ]
    );
    assert!(!err.contains('\u{202e}'));
}

#[cfg(unix)]
#[test]
fn cycles_closed_stdout_exits_141_and_closed_stderr_keeps_the_result() {
    use std::process::Stdio;

    let repo = SearchRepo::new();
    repo.write("a.ts", format!("import './{}';\n", "x".repeat(257)));
    repo.write("big.ts", format!("// {}\n", "a".repeat(1024 * 1024)));
    for stdout in [false, true] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let mut command = repo.std_graph_command(&["cycles", "--json"]);
        command.env("SKIM_DEBUG", "1");
        if stdout {
            command.stdout(Stdio::from(writer));
        } else {
            command.stderr(Stdio::from(writer));
        }
        let result = command.output().unwrap();
        assert_eq!(result.status.code(), Some(if stdout { 141 } else { 1 }));
        if !stdout {
            let value: Value = serde_json::from_slice(&result.stdout).unwrap();
            assert_eq!(value["complete"], false);
            assert_eq!(value["parse"]["unparsed"], json!({"parse_cap": 1}));
        }
    }
}

/// The last three text lines of a complete cycles page.
fn cycles_footer(groups: usize, self_imports: usize, resolved: usize, unresolved: usize) -> String {
    format!(
        "groups: {groups}; self-imports: {self_imports}\n\
         specifiers: {resolved} resolved, {unresolved} unresolved, 0 refused, 0 dropped, 0 targets not parsed; out_of_scope: 0\n\
         complete: true\n"
    )
}

fn cycle_pair(from: &str, to: &str, kinds: &[&str]) -> Value {
    json!({"from": from, "to": to, "kinds": kinds})
}

fn cycle_group(
    members: &[&str],
    pairs: &[Value],
    example: &[&str],
    kinds: &[&str],
    load_time: bool,
) -> Value {
    json!({
        "members": members, "member_count": members.len(),
        "pairs": pairs, "edge_count": pairs.len(),
        "example": example, "example_edges": example.len(),
        "kinds": kinds, "load_time": load_time, "path_lossy": false,
    })
}

/// Build one synthetic repository for one fixture form. Check the exact text
/// page and the JSON groups, with no notice on either page.
fn assert_cycles_page(
    files: &[(&str, &str)],
    text: &str,
    groups: &[Value],
    self_imports: &[Value],
) {
    let repo = SearchRepo::new();
    for (path, source) in files {
        repo.write(path, source);
    }
    let run = repo.graph(&["cycles"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(run.stdout, text);
    assert_eq!(run.stderr, "");
    let run = repo.graph(&["cycles", "--json"]);
    assert_eq!(run.stderr, "");
    let value = run.json(0);
    assert_eq!(value["groups"], json!(groups));
    assert_eq!(value["self_imports"], json!(self_imports));
    assert_eq!(value["version"], 1);
    assert_eq!(value["op"], "cycles");
    assert_eq!(value["complete"], true);
    assert_eq!(value["notices"], json!([]));
}

#[test]
fn cycles_form_js_file_imports_a_ts_file_by_its_js_name() {
    let text = format!(
        "group: 2 members, 2 edges; kinds: value; load_time: true\n  members: a.js, b.ts\n  example: a.js -> b.ts -> a.js\n{}",
        cycles_footer(1, 0, 2, 0)
    );
    let group = cycle_group(
        &["a.js", "b.ts"],
        &[
            cycle_pair("a.js", "b.ts", &["value"]),
            cycle_pair("b.ts", "a.js", &["value"]),
        ],
        &["a.js", "b.ts"],
        &["value"],
        true,
    );
    let files = [
        ("a.js", "import './b.js';\n"),
        ("b.ts", "import './a.js';\n"),
    ];
    assert_cycles_page(&files, &text, &[group], &[]);
}

#[test]
fn cycles_form_folder_import_resolves_to_its_index_file() {
    let text = format!(
        "group: 2 members, 2 edges; kinds: value; load_time: true\n  members: a.ts, lib/index.ts\n  example: a.ts -> lib/index.ts -> a.ts\n{}",
        cycles_footer(1, 0, 2, 0)
    );
    let group = cycle_group(
        &["a.ts", "lib/index.ts"],
        &[
            cycle_pair("a.ts", "lib/index.ts", &["value"]),
            cycle_pair("lib/index.ts", "a.ts", &["value"]),
        ],
        &["a.ts", "lib/index.ts"],
        &["value"],
        true,
    );
    let files = [
        ("a.ts", "import './lib';\n"),
        ("lib/index.ts", "import '../a';\n"),
    ];
    assert_cycles_page(&files, &text, &[group], &[]);
}

#[test]
fn cycles_form_python_from_dot_import_of_a_sibling_module() {
    let text = format!(
        "group: 2 members, 2 edges; kinds: load; load_time: true\n  members: pkg/a.py, pkg/b.py\n  example: pkg/a.py -> pkg/b.py -> pkg/a.py\n{}",
        cycles_footer(1, 0, 2, 0)
    );
    let group = cycle_group(
        &["pkg/a.py", "pkg/b.py"],
        &[
            cycle_pair("pkg/a.py", "pkg/b.py", &["load"]),
            cycle_pair("pkg/b.py", "pkg/a.py", &["load"]),
        ],
        &["pkg/a.py", "pkg/b.py"],
        &["load"],
        true,
    );
    let files = [
        ("pkg/__init__.py", ""),
        ("pkg/a.py", "from . import b\n"),
        ("pkg/b.py", "from . import a\n"),
    ];
    assert_cycles_page(&files, &text, &[group], &[]);
}

#[test]
fn cycles_form_python_from_dot_import_of_a_name_targets_the_package_file() {
    let text = format!(
        "group: 2 members, 2 edges; kinds: load; load_time: true\n  members: pkg/__init__.py, pkg/a.py\n  example: pkg/__init__.py -> pkg/a.py -> pkg/__init__.py\n{}",
        cycles_footer(1, 0, 2, 0)
    );
    let group = cycle_group(
        &["pkg/__init__.py", "pkg/a.py"],
        &[
            cycle_pair("pkg/__init__.py", "pkg/a.py", &["load"]),
            cycle_pair("pkg/a.py", "pkg/__init__.py", &["load"]),
        ],
        &["pkg/__init__.py", "pkg/a.py"],
        &["load"],
        true,
    );
    let files = [
        ("pkg/__init__.py", "from .a import helper\n"),
        ("pkg/a.py", "from . import helper\n"),
    ];
    assert_cycles_page(&files, &text, &[group], &[]);
}

#[test]
fn cycles_form_self_import_is_listed_apart_from_the_groups() {
    let text = format!(
        "self-import: 1 member, 1 edge; kinds: value; load_time: true\n  members: a.ts\n  example: a.ts -> a.ts\n{}",
        cycles_footer(0, 1, 1, 0)
    );
    let group = cycle_group(
        &["a.ts"],
        &[cycle_pair("a.ts", "a.ts", &["value"])],
        &["a.ts"],
        &["value"],
        true,
    );
    assert_cycles_page(&[("a.ts", "import './a';\n")], &text, &[], &[group]);
}

#[test]
fn cycles_form_three_file_group_has_one_example_through_the_first_member() {
    let text = format!(
        "group: 3 members, 3 edges; kinds: value; load_time: true\n  members: a.ts, b.ts, c.ts\n  example: a.ts -> b.ts -> c.ts -> a.ts\n{}",
        cycles_footer(1, 0, 3, 0)
    );
    let group = cycle_group(
        &["a.ts", "b.ts", "c.ts"],
        &[
            cycle_pair("a.ts", "b.ts", &["value"]),
            cycle_pair("b.ts", "c.ts", &["value"]),
            cycle_pair("c.ts", "a.ts", &["value"]),
        ],
        &["a.ts", "b.ts", "c.ts"],
        &["value"],
        true,
    );
    let files = [
        ("a.ts", "import './b';\n"),
        ("b.ts", "import './c';\n"),
        ("c.ts", "import './a';\n"),
    ];
    assert_cycles_page(&files, &text, &[group], &[]);
}

#[test]
fn cycles_form_type_only_ts_cycle_is_not_load_time() {
    let text = format!(
        "group: 2 members, 2 edges; kinds: type; load_time: false\n  members: a.ts, b.ts\n  example: a.ts -> b.ts -> a.ts\n{}",
        cycles_footer(1, 0, 2, 0)
    );
    let group = cycle_group(
        &["a.ts", "b.ts"],
        &[
            cycle_pair("a.ts", "b.ts", &["type"]),
            cycle_pair("b.ts", "a.ts", &["type"]),
        ],
        &["a.ts", "b.ts"],
        &["type"],
        false,
    );
    let files = [
        ("a.ts", "import type { B } from './b';\n"),
        ("b.ts", "export type { A } from './a';\n"),
    ];
    assert_cycles_page(&files, &text, &[group], &[]);
}

#[test]
fn cycles_form_type_checking_only_python_cycle_is_not_load_time() {
    // The `typing` imports do not resolve: they add the two unresolved rows.
    let text = format!(
        "group: 2 members, 2 edges; kinds: type_checking; load_time: false\n  members: a.py, b.py\n  example: a.py -> b.py -> a.py\n{}",
        cycles_footer(1, 0, 2, 2)
    );
    let group = cycle_group(
        &["a.py", "b.py"],
        &[
            cycle_pair("a.py", "b.py", &["type_checking"]),
            cycle_pair("b.py", "a.py", &["type_checking"]),
        ],
        &["a.py", "b.py"],
        &["type_checking"],
        false,
    );
    let files = [
        (
            "a.py",
            "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    import b\n",
        ),
        (
            "b.py",
            "import typing as t\nif t.TYPE_CHECKING:\n    import a\n",
        ),
    ];
    assert_cycles_page(&files, &text, &[group], &[]);
}

#[test]
fn cycles_form_python_load_edge_with_a_type_checking_edge_back_is_not_load_time() {
    let text = format!(
        "group: 2 members, 2 edges; kinds: load, type_checking; load_time: false\n  members: a.py, b.py\n  example: a.py -> b.py -> a.py\n{}",
        cycles_footer(1, 0, 2, 1)
    );
    let group = cycle_group(
        &["a.py", "b.py"],
        &[
            cycle_pair("a.py", "b.py", &["load"]),
            cycle_pair("b.py", "a.py", &["type_checking"]),
        ],
        &["a.py", "b.py"],
        &["load", "type_checking"],
        false,
    );
    let files = [
        ("a.py", "import b\n"),
        (
            "b.py",
            "import typing\nif typing.TYPE_CHECKING:\n    import a\n",
        ),
    ];
    assert_cycles_page(&files, &text, &[group], &[]);
}

#[test]
fn cycles_form_duplicate_pair_merges_and_keeps_both_kinds() {
    let text = format!(
        "group: 2 members, 2 edges; kinds: value, type; load_time: true\n  members: a.ts, b.ts\n  example: a.ts -> b.ts -> a.ts\n{}",
        cycles_footer(1, 0, 3, 0)
    );
    let group = cycle_group(
        &["a.ts", "b.ts"],
        &[
            cycle_pair("a.ts", "b.ts", &["value", "type"]),
            cycle_pair("b.ts", "a.ts", &["value"]),
        ],
        &["a.ts", "b.ts"],
        &["value", "type"],
        true,
    );
    let files = [
        ("a.ts", "import './b';\nimport type { B } from './b';\n"),
        ("b.ts", "import './a';\n"),
    ];
    assert_cycles_page(&files, &text, &[group], &[]);
}

#[test]
fn cycles_form_pairs_outside_the_example_keep_their_kinds() {
    let text = format!(
        "group: 3 members, 5 edges; kinds: value, type; load_time: true\n  members: a.ts, b.ts, c.ts\n  example: a.ts -> b.ts -> a.ts\n{}",
        cycles_footer(1, 0, 5, 0)
    );
    let group = cycle_group(
        &["a.ts", "b.ts", "c.ts"],
        &[
            cycle_pair("a.ts", "b.ts", &["value"]),
            cycle_pair("a.ts", "c.ts", &["type"]),
            cycle_pair("b.ts", "a.ts", &["value"]),
            cycle_pair("b.ts", "c.ts", &["type"]),
            cycle_pair("c.ts", "a.ts", &["type"]),
        ],
        &["a.ts", "b.ts"],
        &["value", "type"],
        true,
    );
    let files = [
        ("a.ts", "import './b';\nimport type { C } from './c';\n"),
        ("b.ts", "import './a';\nimport type { C } from './c';\n"),
        ("c.ts", "import type { A } from './a';\n"),
    ];
    assert_cycles_page(&files, &text, &[group], &[]);
}

/// The graph parse file budget (pinned in `build_tests.rs`): one file above it
/// is not parsed.
const PARSE_BUDGET_FILES: usize = 2_048;
/// The text listing bounds of the cycles page (`render.rs`).
const LISTED_MEMBERS: usize = 256;
const LISTED_EXAMPLE_EDGES: usize = 8;

fn ring_name(index: usize) -> String {
    format!("f{index:04}.ts")
}

/// Write one TS file per member, each importing the next member, and the last
/// importing the first. The names sort in ring order.
fn write_ring(repo: &SearchRepo, size: usize) {
    for index in 0..size {
        let next = (index + 1) % size;
        repo.write(&ring_name(index), format!("import './f{next:04}';\n"));
    }
}

/// Write files that have no import and no export.
fn write_fillers(repo: &SearchRepo, count: usize) {
    for index in 0..count {
        repo.write(&ring_name(index), "const n = 0;\n");
    }
}

#[test]
fn cycles_ring_at_the_parse_budget_gives_one_group_and_the_member_marker() {
    let repo = SearchRepo::new();
    write_ring(&repo, PARSE_BUDGET_FILES);
    let names: Vec<String> = (0..PARSE_BUDGET_FILES).map(ring_name).collect();
    let members = names[..LISTED_MEMBERS].join(", ");
    let example = names[..=LISTED_EXAMPLE_EDGES].join(" -> ");
    let run = repo.graph(&["cycles"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(
        run.stdout,
        format!(
            "group: 2048 members, 2048 edges; kinds: value; load_time: true\n  members: {members}\n  {} more members\n  example: {example}\n  {} more edges\n{}",
            PARSE_BUDGET_FILES - LISTED_MEMBERS,
            PARSE_BUDGET_FILES - LISTED_EXAMPLE_EDGES,
            cycles_footer(1, 0, PARSE_BUDGET_FILES, 0),
        )
    );
    assert_eq!(run.stderr, "");

    // The JSON page lists every member, pair and example edge.
    let value = repo.graph(&["cycles", "--json"]).json(0);
    assert_eq!(value["groups"].as_array().unwrap().len(), 1);
    let group = &value["groups"][0];
    assert_eq!(group["members"], json!(names));
    assert_eq!(group["member_count"], PARSE_BUDGET_FILES);
    assert_eq!(group["edge_count"], PARSE_BUDGET_FILES);
    assert_eq!(group["pairs"].as_array().unwrap().len(), PARSE_BUDGET_FILES);
    assert_eq!(
        group["pairs"][0],
        cycle_pair("f0000.ts", "f0001.ts", &["value"])
    );
    assert_eq!(
        group["pairs"][2047],
        cycle_pair("f2047.ts", "f0000.ts", &["value"])
    );
    assert_eq!(group["example"], json!(names));
    assert_eq!(group["example_edges"], PARSE_BUDGET_FILES);
    assert_eq!(group["load_time"], true);
    assert_eq!(value["self_imports"], json!([]));
    assert_eq!(value["parse"]["admitted"], PARSE_BUDGET_FILES);
    assert_eq!(value["parse"]["unparsed"], json!({}));
    assert_eq!(value["complete"], true);
    assert_eq!(value["notices"], json!([]));
}

const BUDGET_MARKER: &str = "skim graph: coverage: complete false; budget: 1 file, 1 matched — use --root to narrow the graph\n";

#[test]
fn cycles_ring_above_the_parse_budget_has_no_group_and_the_coverage_marker() {
    let repo = SearchRepo::new();
    write_ring(&repo, PARSE_BUDGET_FILES + 1);
    let run = repo.graph(&["cycles"]);
    assert_eq!(run.code, 1, "{run:?}");
    assert_eq!(
        run.stdout,
        "groups: 0; self-imports: 0\nspecifiers: 2047 resolved, 0 unresolved, 0 refused, 0 dropped, 1 targets not parsed; out_of_scope: 0\ncomplete: false\n"
    );
    assert_eq!(run.stderr, BUDGET_MARKER);

    let run = repo.graph(&["cycles", "--json"]);
    let value = run.json(1);
    assert_eq!(run.stderr, BUDGET_MARKER);
    assert_eq!(value["groups"], json!([]));
    assert_eq!(value["self_imports"], json!([]));
    assert_eq!(value["complete"], false);
    assert_eq!(value["parse"]["files"], PARSE_BUDGET_FILES);
    assert_eq!(value["parse"]["admitted"], PARSE_BUDGET_FILES + 1);
    assert_eq!(value["parse"]["unparsed"], json!({"budget": 1}));
    assert_eq!(
        value["bounds"]["class_a"],
        json!({"budget": {"files": 1, "matched": 1}})
    );
    assert_eq!(value["counts"]["target_not_parsed"], 1);

    // The last file in path order is the one that the budget leaves out.
    let debug = repo
        .std_graph_command(&["cycles"])
        .env("SKIM_DEBUG", "1")
        .output()
        .unwrap();
    let debug = String::from_utf8(debug.stderr).unwrap();
    assert!(
        debug.contains(r#"unparsed_paths_by_reason={"budget":["f2048.ts"]}"#),
        "{debug}"
    );
}

#[test]
fn cycles_budget_edge_with_import_free_fillers_leaves_out_the_last_importer() {
    let repo = SearchRepo::new();
    write_fillers(&repo, PARSE_BUDGET_FILES - 1);
    repo.write("y.ts", "import './z';\n");
    repo.write("z.ts", "import './y';\n");
    // 2049 files: z.ts sorts last and is the file the budget leaves out.
    let run = repo.graph(&["cycles", "--json"]);
    let value = run.json(1);
    assert_eq!(value["groups"], json!([]));
    assert_eq!(value["complete"], false);
    assert_eq!(value["parse"]["unparsed"], json!({"budget": 1}));
    assert_eq!(
        value["bounds"]["class_a"],
        json!({"budget": {"files": 1, "matched": 1}})
    );
    assert_eq!(value["counts"]["resolved"], 0);
    assert_eq!(value["counts"]["target_not_parsed"], 1);
    assert_eq!(run.stderr, BUDGET_MARKER);

    // One filler fewer: 2048 files all fit, and y.ts and z.ts form the group.
    fs::remove_file(repo.root().join(ring_name(PARSE_BUDGET_FILES - 2))).unwrap();
    let run = repo.graph(&["cycles", "--json"]);
    let value = run.json(0);
    assert_eq!(value["groups"][0]["members"], json!(["y.ts", "z.ts"]));
    assert_eq!(value["complete"], true);
    assert_eq!(value["parse"]["unparsed"], json!({}));
    assert_eq!(run.stderr, "");
}

#[test]
fn cycles_budget_cut_of_a_file_without_imports_keeps_the_answer_complete() {
    let repo = SearchRepo::new();
    repo.write("a.ts", "import './b';\n");
    repo.write("b.ts", "import './a';\n");
    // 2049 files: the last filler is not parsed, and it holds no import word.
    write_fillers(&repo, PARSE_BUDGET_FILES - 1);
    let run = repo.graph(&["cycles", "--json"]);
    let value = run.json(0);
    assert_eq!(value["groups"][0]["members"], json!(["a.ts", "b.ts"]));
    assert_eq!(value["parse"]["unparsed"], json!({"budget": 1}));
    assert_eq!(value["complete"], true);
    assert_eq!(
        value["bounds"]["class_a"],
        json!({"budget": {"files": 1, "matched": 0}})
    );
    let marker =
        "coverage: complete true; budget: 1 file, 0 matched — use --root to narrow the graph";
    assert_eq!(value["notices"], json!([marker]));
    assert_eq!(run.stderr, format!("skim graph: {marker}\n"));
}

#[cfg(unix)]
#[test]
fn cycles_found_result_exits_141_for_a_closed_stdout_and_keeps_its_exit_for_a_closed_stderr() {
    use std::process::Stdio;

    let repo = SearchRepo::new();
    // The long specifier keeps one coverage line on stderr.
    repo.write(
        "a.ts",
        format!("import './b';\nimport './{}';\n", "x".repeat(257)),
    );
    repo.write("b.ts", "import './a';\n");
    let notice = "skim graph: coverage: complete false; 1 long specifier dropped — use --root to narrow the graph\n";
    for json in [false, true] {
        let args: &[&str] = if json {
            &["cycles", "--json"]
        } else {
            &["cycles"]
        };
        let open = repo.graph(args);
        assert_eq!(open.code, 0, "{open:?}");
        assert_eq!(open.stderr, notice);
        for stdout in [false, true] {
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            let mut command = repo.std_graph_command(args);
            if stdout {
                command.stdout(Stdio::from(writer));
            } else {
                command.stderr(Stdio::from(writer));
            }
            let output = command.output().unwrap();
            if stdout {
                assert_eq!(output.status.code(), Some(141), "{args:?}: {output:?}");
                assert_eq!(output.stderr, open.stderr.as_bytes());
            } else {
                assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
                let closed = String::from_utf8(output.stdout).unwrap();
                if json {
                    let mut closed: Value = serde_json::from_str(&closed).unwrap();
                    let mut expected = open.json(0);
                    closed.as_object_mut().unwrap().remove("duration_ms");
                    expected.as_object_mut().unwrap().remove("duration_ms");
                    assert_eq!(closed, expected);
                } else {
                    assert_eq!(closed, open.stdout);
                }
            }
        }
    }
}

const HIT: &str = "fn caller() { target(); }";
const COVERAGE: &str = "skim graph: coverage: complete false; parse_cap: 1 file, 1 matched — use --root to narrow the graph\n";

#[test]
fn callers_name_the_way_to_read_cut_lines_in_text_only() {
    let repo = SearchRepo::new();
    let padding = "x".repeat(350);
    repo.write(
        "a.rs",
        format!("fn target() {{}}\nfn run() {{ target(); /* {padding} */ }}\n"),
    );
    let notice = "skim graph: cut lines: skim FILE --mode full";
    let run = repo.graph(&["callers", "target"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.stdout.contains("…[+"), "{run:?}");
    assert_eq!(run.stderr.lines().filter(|line| *line == notice).count(), 1);
    let json = repo.graph(&["callers", "target", "--json"]);
    let value = json.json(0);
    assert_eq!(value["edges"][0]["holder"]["name"], "run");
    assert!(!json.stderr.contains(notice));
    assert!(!json.stdout.contains(notice));
}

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
fn debug_reports_separate_stage_times_for_callers_and_path() {
    let repo = SearchRepo::new();
    repo.write("a.rs", HIT);
    for args in [&["callers", "target"][..], &["path", "caller", "target"]] {
        let plain = repo.graph(args);
        assert_eq!(plain.code, 0, "{plain:?}");
        assert!(plain.stderr.is_empty(), "{plain:?}");
        let debug = repo
            .std_graph_command(args)
            .env("SKIM_DEBUG", "1")
            .output()
            .unwrap();
        assert_eq!(debug.status.code(), Some(plain.code));
        assert_eq!(debug.stdout, plain.stdout.as_bytes());
        let stderr = String::from_utf8(debug.stderr).unwrap();
        for stage in ["walk", "completeness", "render", "usage read"] {
            let prefix = format!("skim graph [debug]: {stage}: ");
            let mut lines = stderr.lines().filter_map(|line| line.strip_prefix(&prefix));
            assert!(
                lines
                    .next()
                    .and_then(|line| line.strip_suffix(" us"))
                    .is_some_and(|us| us.parse::<u128>().is_ok()),
                "missing {stage} time: {stderr}"
            );
            assert!(lines.next().is_none(), "repeated {stage} time: {stderr}");
        }
    }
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
fn callers_only_assign_calls_inside_the_nested_functions_block() {
    let repo = SearchRepo::new();
    repo.write(
        "a.ts",
        "function run() {\n  function target() {}\n  target();\n}\nfunction outside() { target(); }\n",
    );
    let page = repo.graph(&["callers", "target", "--json"]).json(0);
    let sites: Vec<_> = page["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| {
            (
                &edge["line"],
                &edge["kind"],
                &edge["def_line"],
                &edge["holder"]["name"],
            )
        })
        .collect();
    assert_eq!(
        sites,
        [
            (&json!(3), &json!("assigned"), &json!(2), &json!("run")),
            (
                &json!(5),
                &json!("name_only"),
                &Value::Null,
                &json!("outside")
            ),
        ]
    );
}

#[test]
fn callers_only_assign_the_call_between_the_block_bounds() {
    let repo = SearchRepo::new();
    repo.write(
        "a.ts",
        "ping();\nfunction outer(a = ping()) {\n  const ping = () => {};\n  ping();\n}ping();\n",
    );
    repo.write("b.ts", "function ping() {}\n");

    let graph = repo.graph(&["callers", "ping", "--json"]).json(0);
    let mut sites: Vec<_> = graph["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| {
            (
                edge["line"].as_u64().unwrap(),
                edge["kind"].as_str().unwrap(),
                edge["def_line"].as_u64(),
            )
        })
        .collect();
    sites.sort_unstable();
    assert_eq!(
        sites,
        [
            (1, "name_only", None),
            (2, "name_only", None),
            (4, "assigned", Some(3)),
            (5, "name_only", None),
        ]
    );
}

#[test]
fn callers_and_search_assign_the_same_local_definition_line() {
    let repo = SearchRepo::new();
    repo.write(
        "a.ts",
        "function run() {\n  const target = () => {};\n  target();\n}\n",
    );
    repo.write("b.ts", "export function target() {}\n");

    let graph = repo.graph(&["callers", "target", "--json"]).json(0);
    assert_eq!(graph["query"]["definitions"], 2);
    let [edge] = graph["edges"].as_array().unwrap().as_slice() else {
        panic!("expected one call: {graph}");
    };
    assert_eq!(edge["line"], 3);
    assert_eq!(edge["kind"], "assigned");
    assert_eq!(edge["def_line"], 2);
    let search = repo.search(&["target", "--json"]).json(0);
    assert_eq!(search["definitions"]["count"], 2);
    let call = search["files"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|file| file["occurrences"].as_array().unwrap())
        .find(|site| site["role"] == "call")
        .expect("search call");
    assert_eq!(call["def_line"], edge["def_line"]);

    repo.write(
        "a.ts",
        "function run() {\n  const target = () => {};\n  target();\n}\nimport { target } from './b';\n",
    );
    let graph = repo.graph(&["callers", "target", "--json"]).json(0);
    let [edge] = graph["edges"].as_array().unwrap().as_slice() else {
        panic!("expected one call: {graph}");
    };
    assert_eq!(edge["line"], 3);
    assert_eq!(edge["kind"], "name_only");
    assert_eq!(edge.get("def_line"), Some(&Value::Null));
    let search = repo.search(&["target"]);
    assert_eq!(search.code, 0, "{search:?}");
    assert!(search.lines().contains(&"a.ts:3: [run] target();"));
    assert!(search.stdout.contains("calls are not split by definition"));
}

#[test]
fn callers_keep_the_outer_holder_of_calls_inside_local_function_variables() {
    let repo = SearchRepo::new();
    repo.write(
        "a.ts",
        concat!(
            "function outer() {\n",
            "  const named = () => target();\n",
            "}\n",
            "test(() => {\n",
            "  const unnamed = () => target();\n",
            "});\n",
        ),
    );

    repo.write("target.ts", "export function target() {}\n");
    let holder = json!({"name":"outer", "first_line":1, "callable":true});
    for args in [
        ["callers", "target", "--json"],
        ["impact", "target", "--json"],
        ["impact", "target.ts", "--json"],
    ] {
        let graph = repo.graph(&args).json(0);
        let [inside, callback] = graph["edges"].as_array().unwrap().as_slice() else {
            panic!("expected two calls: {graph}");
        };
        assert_eq!(inside["line"], 2);
        assert_eq!(inside["holder"], holder);
        assert_eq!(callback["line"], 5);
        assert_eq!(callback.get("holder"), Some(&Value::Null));
    }
    let path = repo.graph(&["path", "outer", "target", "--json"]).json(0);
    let [hop] = path["chain"].as_array().unwrap().as_slice() else {
        panic!("expected a direct call: {path}");
    };
    assert_eq!(hop["line"], 2);
    assert_eq!(hop["holder"], holder);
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
fn invalid_path_arguments_print_only_the_graph_usage_error() {
    let repo = SearchRepo::new();
    let long = "é".repeat(129);
    let invalid_name = "NAME must be a bare identifier of at most 256 bytes";
    for (args, expected) in [
        (&["path"][..], "path needs two names: A B"),
        (&["path", "a"][..], "path needs two names: A B"),
        (&["path", "a", "b", "c"][..], "path takes two names: A B"),
        (&["path", "a.b", "b"][..], invalid_name),
        (&["path", "a", &long][..], invalid_name),
        (
            &["path", "a", "b!"][..],
            "drop the ! from NAME; macro calls are listed with namespace macro",
        ),
        (
            &["path", "$a", "$a"][..],
            "path needs two different names; run skim graph callers '$a' --depth 3",
        ),
        (
            &["path", "a", "b", "--depth"][..],
            "--depth does not apply to path",
        ),
        (
            &["path", "a", "b", "--limit=1"][..],
            "--limit does not apply to path",
        ),
        (
            &["path", "a", "b", "--offset", "0"][..],
            "--offset does not apply to path",
        ),
    ] {
        let diagnostic = format!("skim graph: {expected}\n");
        let text = repo.graph(args);
        assert_eq!(text.code, 2, "{args:?}: {text:?}");
        assert_eq!(text.stdout, "", "{args:?}");
        assert_eq!(text.stderr, diagnostic, "{args:?}");
        let machine = repo.graph(&[&["path", "--json"], &args[1..]].concat());
        assert_eq!(machine.json(2), json!({"error": expected}), "{args:?}");
        assert_eq!(machine.stderr, diagnostic, "{args:?}");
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
        "Ties go to the first sequence of (path, line) pairs from A. Skim counts up to 32 shortest chains in total.",
        "Calls in the value of a function variable inside a block show under the function or class that holds them, never under the variable, or at file scope.",
        "If no chain starts at A and A has a function variable inside a block, Skim prints a notice.",
        "--depth N     Walk 1 to 3 hops (default 1).",
        "--limit N     List 1 to 1000000 edges (default 100).",
        "--offset N    Skip 0 to 4294967295 edges (default 0).",
        "--json",
        "--root DIR",
        "-h, --help",
        "--            End flags.",
        "A call between files is name_only.",
        "The walk stops at file scope or at a non-callable holder, such as a class or struct body.",
        "Skim includes tracked hidden and secret-bearing files. Their lines can print.",
        "A re-read checks at most 8192 overlap candidates per file.",
        "Above that bound, Skim counts the file as a match and reports the file count.",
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
    for (name, definitions, note) in [("ciblé", 0, "0 definitions"), ("caller", 1, "1 definition")]
    {
        let run = repo.graph(&["callers", name, "--json"]);
        let value = run.json(1);
        assert_eq!(value["complete"], true);
        assert_eq!(value["edges"], json!([]));
        assert_eq!(value["query"]["definitions"], definitions);
        assert_eq!(
            run.stderr,
            format!("skim graph: no call of \"{name}\" in 1 parsed file ({note})\n")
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
        "skim graph: coverage: complete true; too_large: 1 file left out — use --root to narrow the graph\n"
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
                    "skim graph: coverage: complete {}; syntax_error: 1 file, {} matched — use --root to narrow the graph",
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
         other shortest chain: 1\n\
         complete: true\n"
    );

    let run = repo.graph(&["path", "start", "target", "--json"]);
    let json = run.json(0);
    assert_eq!(run.stderr, "");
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
fn a_file_level_and_local_function_with_one_name_leave_the_chain_name_only() {
    let repo = SearchRepo::new();
    repo.write(
        "a.ts",
        "function leaf() {}\nfunction mid() { leaf(); }\nfunction user() {\n  const mid = () => {};\n  mid();\n}\n",
    );

    let search = repo.search(&["mid"]);
    assert_eq!(search.code, 0, "{search:?}");
    assert!(
        search.lines().contains(&"a.ts:5: [user] mid();"),
        "{search:?}"
    );
    assert!(
        search
            .stdout
            .contains("note: 2 definitions of mid; calls are not split by definition")
    );
    let graph = repo.graph(&["path", "user", "leaf", "--json"]).json(0);
    let [first, last] = graph["chain"].as_array().unwrap().as_slice() else {
        panic!("expected two hops: {graph}");
    };
    assert_eq!(graph["chain_name_only"], true);
    assert_eq!(first["callee"], "mid");
    assert_eq!(first["line"], 5);
    assert_eq!(first["kind"], "name_only");
    assert_eq!(first.get("def_line"), Some(&Value::Null));
    assert_eq!(last["callee"], "leaf");
}

#[test]
fn a_cross_file_path_join_does_not_claim_an_unrelated_local_definition() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "fn bridge() {}\nfn start() { bridge(); }\n");
    repo.write("b.rs", "fn target() {}\nfn bridge() { target(); }\n");
    let page = repo.graph(&["path", "start", "target", "--json"]).json(0);
    let chain = page["chain"].as_array().unwrap();
    assert_eq!(chain.len(), 2);
    assert_eq!(page["chain_name_only"], true);
    assert_eq!(chain[0]["path"], "a.rs");
    assert_eq!(chain[0]["kind"], "name_only");
    assert_eq!(chain[0]["name_only"], true);
    assert_eq!(chain[0].get("def_line"), Some(&serde_json::Value::Null));
    assert_eq!(chain[1]["path"], "b.rs");
    assert_eq!(chain[1]["kind"], "assigned");
    assert_eq!(chain[1]["def_line"], 1);

    let text = repo.graph(&["path", "start", "target"]);
    assert_eq!(text.code, 0, "{text:?}");
    assert_eq!(
        text.stdout,
        "path: rust fn start -> target (2 hops, name_only)\n\
        a.rs:2: [start] (name_only) fn start() { bridge(); }\n\
        b.rs:2: [bridge] (def 1) fn bridge() { target(); }\n\
        other shortest chains: 0\n\
        complete: true\n"
    );
}

#[test]
fn path_prefers_the_first_path_then_line_at_the_start_end() {
    // The first chain from the target end is the second from the start end.
    let start = "fn start() { beta(); }\nfn start() { alpha(); }\n";
    for first in ["a.rs", "b.rs"] {
        let repo = SearchRepo::new();
        repo.write("a.rs", "fn alpha() { target(); }\n");
        repo.write("z.rs", "fn beta() { target(); }\n");
        if first == "a.rs" {
            repo.write(first, format!("fn alpha() {{ target(); }}\n\n{start}"));
        } else {
            repo.write(first, "\n\nfn start() { beta(); }\n");
            repo.write("c.rs", "fn start() { alpha(); }\n");
        }
        let text = repo.graph(&["path", "start", "target"]);
        assert_eq!(text.code, 0, "{text:?}");
        assert_eq!(text.stderr, "");
        assert_eq!(
            text.stdout,
            format!(
                "path: rust fn start -> target (2 hops, name_only)\n\
                 {first}:3: [start] (name_only) fn start() {{ beta(); }}\n\
                 z.rs:1: [beta] (name_only) fn beta() {{ target(); }}\n\
                 other shortest chain: 1\n\
                 complete: true\n"
            )
        );
        let run = repo.graph(&["path", "start", "target", "--json"]);
        let value = run.json(0);
        assert_eq!(run.stderr, "");
        assert_eq!(value["chain"].as_array().unwrap().len(), 2);
        for (edge, (path, line, callee)) in value["chain"]
            .as_array()
            .unwrap()
            .iter()
            .zip([(first, 3, "beta"), ("z.rs", 1, "target")])
        {
            assert_eq!(edge["path"], path);
            assert_eq!(edge["line"], line);
            assert_eq!(edge["callee"], callee);
        }
        assert_eq!(value["other_chains"], 1, "{first}");
        assert_eq!(value["other_chains_capped"], false);
        assert_eq!(value["chain_name_only"], true);
        assert_eq!(value["complete"], true);
    }
}

#[test]
fn path_finds_three_hops_but_reports_a_complete_miss_at_four() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "fn target() {}\nfn one() { target(); }\nfn two() { one(); }\nfn three() { two(); }\nfn four() { three(); }\n",
    );
    let found = repo.graph(&["path", "three", "target"]);
    assert_eq!(found.code, 0, "{found:?}");
    assert_eq!(found.stderr, "");
    assert_eq!(
        found.stdout,
        "path: rust fn three -> target (3 hops, assigned)\n\
         a.rs:4: [three] (def 3) fn three() { two(); }\n\
         a.rs:3: [two] (def 2) fn two() { one(); }\n\
         a.rs:2: [one] (def 1) fn one() { target(); }\n\
         other shortest chains: 0\n\
         complete: true\n"
    );
    let note = "no chain from \"four\" to \"target\" within 3 hops in 1 parsed file (1 definition and 1 definition)";
    let missing = repo.graph(&["path", "four", "target"]);
    assert_eq!(missing.code, 1, "{missing:?}");
    assert_eq!(missing.stdout, "complete: true\n");
    assert_eq!(missing.stderr, format!("skim graph: {note}\n"));
    let run = repo.graph(&["path", "four", "target", "--json"]);
    let value = run.json(1);
    assert_eq!(run.stderr, missing.stderr);
    assert_eq!(value["complete"], true);
    assert_eq!(value["chain"], json!([]));
    assert_eq!(value["nodes"], json!([]));
    assert_eq!(value["hops"].as_array().unwrap().len(), 3);
    assert_eq!(value["notices"], json!([note]));
}

#[test]
fn path_explains_a_local_function_miss_with_or_without_complete_coverage() {
    let repo = SearchRepo::new();
    repo.write(
        "a.ts",
        "function target() {}\nfunction outer() { const helper = () => target(); }\n",
    );
    for complete in [true, false] {
        if !complete {
            repo.write("cut.rs", format!("// target\n// {}\n", "x".repeat(1 << 20)));
        }
        for (total, source) in [(1, "const helper = 1;\n"), (2, "function helper() {}\n")] {
            repo.write("b.ts", source);
            let local = format!(
                "1 of {total} definitions of \"helper\" is a function variable inside a block; its calls show under the function or class around it, or at file scope"
            );
            let unit = if total == 1 {
                "definition"
            } else {
                "definitions"
            };
            let miss = if complete {
                format!(
                    "no chain from \"helper\" to \"target\" within 3 hops in 2 parsed files ({total} {unit} and 1 definition)"
                )
            } else {
                "coverage: complete false; parse_cap: 1 file, 1 matched — use --root to narrow the graph"
                    .into()
            };
            let text = repo.graph(&["path", "helper", "target"]);
            assert_eq!(text.code, 1, "{text:?}");
            assert_eq!(text.stdout, format!("complete: {complete}\n"));
            assert_eq!(
                text.stderr,
                format!("skim graph: {miss}\nskim graph: {local}\n")
            );

            let run = repo.graph(&["path", "helper", "target", "--json"]);
            let value = run.json(1);
            assert_eq!(run.stderr, text.stderr);
            assert_eq!(value["complete"], complete);
            assert_eq!(value["chain"], json!([]));
            assert_eq!(value["notices"], json!([miss, local]));
            assert_eq!(
                value["query"],
                json!({
                    "from": "helper", "to": "target", "max_depth": 3,
                    "from_definitions": total, "to_definitions": 1,
                })
            );
            let mut keys: Vec<_> = value
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                [
                    "bounds",
                    "chain",
                    "chain_name_only",
                    "complete",
                    "cost",
                    "duration_ms",
                    "hops",
                    "left_out",
                    "nodes",
                    "notices",
                    "op",
                    "other_chains",
                    "other_chains_capped",
                    "parse",
                    "query",
                    "version",
                ]
            );
        }
    }
}

#[test]
fn path_counts_block_function_variables_in_misses() {
    let repo = SearchRepo::new();
    for (source, total, unit) in [
        (
            "function target() {}\nfunction o3() { function helper() { return 1; } helper(); }\nfunction o4() { const helper = () => target(); helper(); }\n",
            2,
            "definitions",
        ),
        (
            "namespace N {\n  export const helper = () => { target(); };\n}\nN.helper();\nfunction target() {}\n",
            1,
            "definition",
        ),
    ] {
        repo.write("a.ts", source);
        let miss = format!(
            "no chain from \"helper\" to \"target\" within 3 hops in 1 parsed file ({total} {unit} and 1 definition)"
        );
        let notice = format!(
            "1 of {total} definitions of \"helper\" is a function variable inside a block; its calls show under the function or class around it, or at file scope"
        );
        let text = repo.graph(&["path", "helper", "target"]);
        assert_eq!(text.code, 1, "{source}");
        assert_eq!(
            text.stderr,
            format!("skim graph: {miss}\nskim graph: {notice}\n")
        );
        let value = repo.graph(&["path", "helper", "target", "--json"]).json(1);
        assert_eq!(value["notices"], json!([miss, notice]));
    }
}

#[test]
fn path_explains_a_local_function_miss_in_a_class_static_block() {
    let repo = SearchRepo::new();
    repo.write(
        "a.ts",
        "function target() {}\nfunction helper() {}\nclass Enclosure {\n  static {\n    const helper = () => target();\n  }\n}\n",
    );
    for run in [repo.search(&["target"]), repo.graph(&["callers", "target"])] {
        assert_eq!(run.code, 0, "{run:?}");
        assert!(run.stdout.contains("a.ts:5: [Enclosure]"), "{run:?}");
    }
    let path = repo.graph(&["path", "helper", "target"]);
    assert_eq!(path.code, 1, "{path:?}");
    let notice = "skim graph: 1 of 2 definitions of \"helper\" is a function variable inside a block; its calls show under the function or class around it, or at file scope";
    assert!(path.stderr.lines().any(|line| line == notice), "{path:?}");
}

#[test]
fn path_omits_the_local_notice_for_a_chain_or_a_file_level_miss() {
    let repo = SearchRepo::new();
    repo.write(
        "a.ts",
        "function target() {}\nfunction start() { target(); }\nconst solo = () => {};\nfunction outer() { const start = () => {}; }\n",
    );
    let miss = "no chain from \"solo\" to \"target\" within 3 hops in 1 parsed file (1 definition and 1 definition)";
    for (from, code, hops, notices) in [("start", 0, 1, &[][..]), ("solo", 1, 0, &[miss][..])] {
        let stderr: String = notices
            .iter()
            .map(|note| format!("skim graph: {note}\n"))
            .collect();
        let text = repo.graph(&["path", from, "target"]);
        assert_eq!(text.code, code, "{text:?}");
        assert_eq!(text.stderr, stderr);

        let run = repo.graph(&["path", from, "target", "--json"]);
        let value = run.json(code);
        assert_eq!(run.stderr, stderr);
        assert_eq!(value["chain"].as_array().unwrap().len(), hops);
        assert_eq!(value["notices"], json!(notices));
    }
}

#[test]
fn path_checks_a_whole_word_of_an_expanded_intermediate_name() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "fn bridge() { target(); }\nfn start() { bridge(); }\n",
    );
    // Keep this file above the per-file parse cap but inside the universe.
    let large_comment = "x".repeat(1 << 20);
    for (word, complete, matched) in [("bridge", false, 1), ("bridge_v2 start", true, 0)] {
        repo.write("cut.rs", format!("// {word}\n// {large_comment}\n"));
        let run = repo.graph(&["path", "start", "target", "--json"]);
        let value = run.json(0);
        assert_eq!(value["complete"], complete, "{word}");
        assert_eq!(value["parse"]["unparsed"], json!({"parse_cap":1}));
        assert_eq!(
            value["bounds"]["class_a"],
            json!({"parse_cap":{"files":1,"matched":matched}})
        );
        assert_eq!(value["chain"].as_array().unwrap().len(), 2);
        assert_eq!(value["chain"][0]["callee"], "bridge");
        assert_eq!(value["chain"][1]["callee"], "target");
        let note = format!(
            "coverage: complete {complete}; parse_cap: 1 file, {matched} matched — use --root to narrow the graph"
        );
        assert_eq!(value["notices"], json!([note]));
        assert_eq!(run.stderr, format!("skim graph: {note}\n"));
    }
}

#[test]
fn path_counts_a_walk_cut_with_or_without_a_chain() {
    use std::fmt::Write as _;

    let repo = SearchRepo::new();
    // Produce one name past the 8,192-name walk cap. Split the holders
    // across files so neither file reaches the call count or byte cap.
    for range in [0..4096, 4096..8193] {
        let path = format!("holders{}.rs", range.start);
        let mut source = String::new();
        for n in range {
            writeln!(source, "fn holder{n:04}() {{ target(); }}").unwrap();
        }
        repo.write(&path, source);
    }
    repo.write(
        "a.rs",
        "fn start() { holder0000(); }\nfn cut() { holder8192(); }\n",
    );
    let note = "coverage: complete false; hop 2: 1 name not expanded; 1 edge hidden (names 1, nodes 0, edges 0, long holders 0) — use --root to narrow the graph";
    let found = "path: rust fn start -> target (2 hops, name_only)\n\
                 a.rs:1: [start] (name_only) fn start() { holder0000(); }\n\
                 holders0.rs:1: [holder0000] (name_only) fn holder0000() { target(); }\n\
                 other shortest chains: 0\n\
                 complete: false\n";
    for (from, code, hops, stdout) in [("cut", 1, 0, "complete: false\n"), ("start", 0, 2, found)] {
        let text = repo.graph(&["path", from, "target"]);
        assert_eq!(text.code, code, "{text:?}");
        assert_eq!(text.stdout, stdout);
        assert_eq!(text.stderr, format!("skim graph: {note}\n"));
        let run = repo.graph(&["path", from, "target", "--json"]);
        let value = run.json(code);
        assert_eq!(run.stderr, text.stderr);
        assert_eq!(value["chain"].as_array().unwrap().len(), hops);
        assert_eq!(value["complete"], false);
        assert_eq!(value["bounds"]["names_not_expanded"], 1);
        assert_eq!(value["bounds"]["hidden_names"], 1);
        assert_eq!(value["bounds"]["class_a"], json!({}));
        assert_eq!(value["hops"][1]["hidden"], if code == 0 { 1 } else { 2 });
        assert_eq!(value["notices"], json!([note]));
    }
}

#[test]
fn a_long_holder_on_an_intermediate_hop_makes_the_path_incomplete() {
    let repo = SearchRepo::new();
    let long = "x".repeat(257);
    repo.write(
        "a.rs",
        "fn bridge() { target(); }\nfn start() { bridge(); }\n",
    );
    repo.write("b.rs", format!("fn {long}() {{ bridge(); }}\n"));
    let run = repo.graph(&["path", "start", "target", "--json"]);
    let value = run.json(0);
    assert_eq!(value["complete"], false);
    assert_eq!(value["bounds"]["hidden_long_holders"], 1);
    assert_eq!(value["hops"][0]["hidden_long_holders"], 0);
    assert_eq!(value["hops"][1]["hidden_long_holders"], 1);
    assert_eq!(value["hops"][1]["total"], 2);
    assert_eq!(value["chain"].as_array().unwrap().len(), 2);
    assert_eq!(value["chain"][0]["holder"]["name"], "start");
    assert_eq!(value["chain"][1]["holder"]["name"], "bridge");
    let note = "coverage: complete false; hop 2: 0 names not expanded; 1 edge hidden (names 0, nodes 0, edges 0, long holders 1) — use --root to narrow the graph";
    assert_eq!(value["notices"], json!([note]));
    assert_eq!(run.stderr, format!("skim graph: {note}\n"));
    assert!(!run.stdout.contains(&long));
}

#[cfg(target_os = "linux")]
#[test]
fn a_full_stdout_device_returns_two_for_a_found_result() {
    assert_stdout_write_failure(
        fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap(),
    );
}

#[cfg(unix)]
#[test]
fn a_full_nonblocking_stdout_returns_two_for_a_found_result() {
    use std::io::{ErrorKind, Write as _};
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    let (_reader, mut writer) = UnixStream::pair().unwrap();
    writer.set_nonblocking(true).unwrap();
    // Keep the reader open, but do not drain it. A full socket gives WouldBlock,
    // not BrokenPipe, so this also exercises the write-error exit on macOS.
    for _ in 0..1024 {
        match writer.write(&[0; 8192]) {
            Ok(n) => assert_ne!(n, 0),
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                assert_stdout_write_failure(OwnedFd::from(writer));
                return;
            }
            Err(error) => panic!("cannot fill the socket: {error}"),
        }
    }
    panic!("stdout socket did not fill");
}

#[cfg(unix)]
fn assert_stdout_write_failure(stdout: impl Into<std::process::Stdio>) {
    let repo = SearchRepo::new();
    repo.write("a.rs", HIT);
    let args = ["callers", "target", "--json"];
    assert_eq!(repo.graph(&args).json(0)["edges"][0]["callee"], "target");

    let run = repo
        .std_graph_command(&args)
        .stdout(stdout)
        .output()
        .unwrap();
    let stderr = String::from_utf8(run.stderr).unwrap();
    assert!(
        stderr.starts_with("skim graph: cannot write the result: "),
        "{stderr}"
    );
    assert_eq!(run.status.code(), Some(2), "{stderr}");
}

#[cfg(unix)]
#[test]
fn a_large_json_page_precedes_its_notice_on_a_shared_pipe() {
    use std::io::Read as _;
    use std::process::Stdio;

    let repo = parse_cap_repo();
    repo.write(
        "a.rs",
        format!("fn caller() {{\n{}}}\n", "target();\n".repeat(40)),
    );
    let (reader, writer) = std::io::pipe().unwrap();
    let mut child = repo
        .std_graph_command(&["callers", "target", "--json"])
        .stdin(Stdio::null())
        .stdout(writer.try_clone().unwrap())
        .stderr(writer)
        .spawn()
        .unwrap();
    let mut merged = String::new();
    reader.take(64 * 1024).read_to_string(&mut merged).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(0));

    let (first, rest) = merged.split_once('\n').unwrap();
    let page: Value = serde_json::from_str(first).expect("first line must be valid JSON");
    assert!(first.len() > 8 * 1024, "page is only {} bytes", first.len());
    assert_eq!(page["edges"].as_array().unwrap().len(), 40);
    assert_eq!(page["complete"], false);
    assert_eq!(rest, COVERAGE);
}

#[cfg(unix)]
#[test]
fn path_only_changes_its_exit_code_for_a_closed_stdout() {
    use std::process::Stdio;

    let repo = SearchRepo::new();
    let args = ["path", "missing", "target"];
    let open = repo.graph(&args);
    assert_eq!(open.code, 1, "{open:?}");
    assert_eq!(open.stdout, "complete: true\n");
    assert_eq!(
        open.stderr,
        "skim graph: no chain from \"missing\" to \"target\" within 3 hops in 0 parsed files (0 definitions and 0 definitions)\n"
    );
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
        if stdout {
            assert_eq!(result.stderr, open.stderr.as_bytes());
        } else {
            assert_eq!(result.stdout, b"complete: true\n");
        }
    }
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

#[test]
fn impact_counts_a_local_definition_and_lists_only_its_uses() {
    let repo = SearchRepo::new();
    repo.write(
        "a.ts",
        "function outer() {\n  const target = () => {};\n  const alias = target;\n  target();\n}\n",
    );

    let graph = repo.graph(&["impact", "target", "--json"]).json(0);
    assert_eq!(graph["query"]["definitions"], 1);
    let [call, reference] = graph["edges"].as_array().unwrap().as_slice() else {
        panic!("expected two uses: {graph}");
    };
    assert_eq!(call["line"], 4);
    assert_eq!(call["role"], "call");
    assert_eq!(reference["line"], 3);
    assert_eq!(reference["role"], "ref");
    assert_eq!(graph["files"][0]["ref"], 1);
}

#[test]
fn impact_name_lists_uses_and_keeps_unpaged_file_counts() {
    let repo = SearchRepo::new();
    repo.write(
        "a.ts",
        "import { target } from './pkg';\nconst alias = target;\nfunction run() { target(); }\n",
    );
    repo.write("tests/b.rs", "fn target() {}\nfn refer() { let _ = target; }\nfn run() { target(); }\nfn outer() { refer(); }\n");
    repo.write(
        "z.rs",
        "fn target() {}\n#[cfg(test)] mod tests { fn check() { target(); } }\n",
    );
    let run = repo.graph(&["impact", "target", "--depth", "2"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(
        run.stdout,
        concat!(
            "hop 1:\n",
            "a.ts:1: [file scope] (import) import { target } from './pkg';\n",
            "a.ts:2: [alias] (ref) const alias = target;\n",
            "a.ts:3: [run] (call) function run() { target(); }\n",
            "tests/b.rs:3: [run] (call) fn run() { target(); }\n",
            "tests/b.rs:2: [refer] (ref) fn refer() { let _ = target; }\n",
            "z.rs:2: [check] (call) #[cfg(test)] mod tests { fn check() { target(); } }\n",
            "hop 2:\n",
            "tests/b.rs:4: [outer] (call) fn outer() { refer(); }\n",
            "files:\n",
            "a.ts: call 1, ref 1, import 1; holders 2\n",
            "tests/b.rs [test]: call 2, ref 1, import 0; holders 3\n",
            "z.rs: call 1, ref 0, import 0; holders 1\n",
            "complete: true\n",
        )
    );
    let full = repo
        .graph(&["impact", "target", "--depth=2", "--json"])
        .json(0);
    let page = repo
        .graph(&[
            "impact",
            "target",
            "--depth=2",
            "--limit=1",
            "--offset=3",
            "--json",
        ])
        .json(0);
    assert_eq!(page["version"], 1);
    assert_eq!(page["op"], "impact");
    assert_eq!(
        page["query"],
        json!({"name":"target","depth":2,"limit":1,"offset":3,"definitions":2})
    );
    assert_eq!(page["seeds"], json!(["target"]));
    assert_eq!(
        page["edges"],
        json!([{
            "hop":1,"path":"tests/b.rs","path_lossy":false,"line":3,"column":11,
            "holder":{"name":"run","first_line":3,"callable":true},"callee":"target",
            "family":"rust","namespace":"fn","kind":"assigned","definition":1,
            "name_only":false,"back_edge":false,"role":"call",
            "text":"fn run() { target(); }","truncated_bytes":0,"text_reason":null
        }])
    );
    assert_eq!(full["edges"][0]["holder"], Value::Null);
    assert_eq!(full["edges"][0]["role"], "import");
    assert_eq!(full["edges"][1]["holder"]["callable"], false);
    assert_eq!(full["edges"][4]["role"], "ref");
    for i in [0, 1, 4] {
        let edge = full["edges"][i].as_object().unwrap();
        assert_eq!(edge.get("definition"), Some(&Value::Null));
        assert!(!edge.contains_key("def_line"));
    }
    assert_eq!(page["files"], full["files"]);
    assert_eq!(
        page["files"],
        json!([
            {"path":"a.ts","path_lossy":false,"file_kind":"source","call":1,"ref":1,"import":1,"holders":2},
            {"path":"tests/b.rs","path_lossy":false,"file_kind":"test","call":2,"ref":1,"import":0,"holders":3},
            {"path":"z.rs","path_lossy":false,"file_kind":"source","call":1,"ref":0,"import":0,"holders":1}
        ])
    );
    for key in ["hops", "bounds", "parse", "cost", "left_out", "notices"] {
        assert!(page.get(key).is_some(), "{key}");
    }
    let text_page = repo.graph(&["impact", "target", "--depth=2", "--limit=1"]);
    assert_eq!(text_page.code, 0);
    assert_eq!(
        text_page.stdout.split_once("files:\n").unwrap().1,
        run.stdout.split_once("files:\n").unwrap().1
    );
}

#[test]
fn impact_keeps_every_hop_one_call_when_both_use_caps_drop_rows() {
    // The CLI crate cannot import the private build limits.
    const MAX_USES_PER_FILE: usize = 1_024;
    const MAX_USES_TOTAL: usize = 4_096;
    let repo = SearchRepo::new();
    let write = |path: &str, uses: usize| {
        repo.write(
            path,
            format!("fn run() {{\n{}target();\n}}\n", "target;\n".repeat(uses)),
        );
    };
    write("a.rs", MAX_USES_PER_FILE + 1);
    for i in 0..MAX_USES_TOTAL.div_ceil(MAX_USES_PER_FILE) {
        let uses = (MAX_USES_TOTAL - i * MAX_USES_PER_FILE).min(MAX_USES_PER_FILE);
        write(&format!("b{i:03}.rs"), uses);
    }
    write("c.rs", 1);
    write("d.rs", 0);

    let callers = repo
        .graph(&["callers", "target", "--limit=10000", "--json"])
        .json(0);
    // One page must hold every row that the use caps keep.
    let run = repo.graph(&["impact", "target", "--limit=10000", "--json"]);
    let impact = run.json(0);
    let calls = |result: &Value| {
        result["edges"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|edge| edge["hop"] == 1 && (edge["role"].is_null() || edge["role"] == "call"))
            .map(|edge| {
                (
                    edge["path"].as_str().unwrap().to_owned(),
                    edge["line"].as_u64().unwrap(),
                    edge["column"].as_u64().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    let files = MAX_USES_TOTAL.div_ceil(MAX_USES_PER_FILE) + 3;
    let expected = calls(&callers);
    assert_eq!(expected.len(), files);
    assert_eq!(calls(&impact), expected);
    assert_eq!(impact["parse"]["files"], files);
    assert_eq!(impact["parse"]["admitted"], files);
    assert_eq!(impact["parse"]["unparsed"], json!({}));
    assert_eq!(impact["files"].as_array().unwrap().len(), files);
    for file in impact["files"].as_array().unwrap() {
        assert_eq!(file["call"], 1);
        if !file["path"].as_str().unwrap().starts_with('b') {
            assert_eq!(file["ref"], 0);
        }
    }
    assert_eq!(impact["complete"], false);
    assert_eq!(
        impact["bounds"]["class_a"],
        json!({
            "use_cap": {"files":1,"matched":1},
            "use_edge_cap": {"files":1,"matched":1}
        })
    );
    let notice = "coverage: complete false; use_cap: 1 file, 1 matched; use_edge_cap: 1 file, 1 matched — use --root to narrow the graph";
    assert_eq!(run.stderr, format!("skim graph: {notice}\n"));
    assert_eq!(impact["notices"], json!([notice]));
}

#[test]
fn impact_expands_only_callable_holders_in_their_own_family() {
    let repo = SearchRepo::new();
    repo.write(
        "uses.ts",
        concat!(
            "function target() {}\n",
            "target;\n",
            "const alias = target;\n",
            "class Box { value = target; }\n",
            "function refer() { return target; }\n",
            "function outer() { refer(); alias(); new Box(); }\n",
        ),
    );
    repo.write(
        "uses.rs",
        "fn target() {}\nfn refer() {}\nfn other() { target(); refer(); }\n",
    );
    let run = repo.graph(&["impact", "target", "--depth", "2", "--json"]);
    let value = run.json(0);
    let edges = value["edges"].as_array().unwrap();
    let sites: Vec<_> = edges
        .iter()
        .map(|edge| {
            json!([
                edge["hop"],
                edge["path"],
                edge["line"],
                edge["role"],
                edge["callee"]
            ])
        })
        .collect();
    assert_eq!(
        sites,
        [
            json!([1, "uses.rs", 3, "call", "target"]),
            json!([1, "uses.ts", 2, "ref", "target"]),
            json!([1, "uses.ts", 3, "ref", "target"]),
            json!([1, "uses.ts", 4, "ref", "target"]),
            json!([1, "uses.ts", 5, "ref", "target"]),
            json!([2, "uses.ts", 6, "call", "refer"]),
        ]
    );
    assert_eq!(edges[1]["holder"], Value::Null);
    for (edge, name) in [(&edges[2], "alias"), (&edges[3], "Box")] {
        assert_eq!(edge["holder"]["name"], name);
        assert_eq!(edge["holder"]["callable"], false);
    }
    assert_eq!(edges[4]["holder"]["callable"], true);
    assert_eq!(value["complete"], true);
}

#[test]
fn impact_subfolder_root_limits_uses_and_later_hops() {
    let repo = SearchRepo::new();
    repo.write("sub/use.py", "def refer():\n    return target\n");
    repo.write("outside.py", "def outer():\n    target()\n    refer()\n");
    repo.track_all();
    let unscoped = repo
        .graph(&["impact", "target", "--depth=2", "--json"])
        .json(0);
    assert_eq!(unscoped["edges"].as_array().unwrap().len(), 3);
    assert_eq!(unscoped["edges"][2]["path"], "outside.py");
    assert_eq!(unscoped["edges"][2]["hop"], 2);
    let scoped = repo
        .graph(&["impact", "target", "--depth=2", "--json", "--root", "sub"])
        .json(0);
    let edges = scoped["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0]["path"], "use.py");
    assert_eq!(edges[0]["role"], "ref");
    assert_eq!(scoped["complete"], true);
    let help = repo.graph(&["--help"]);
    assert_eq!(help.code, 0);
    assert!(
        help.stdout
            .contains("A subfolder covers that subtree only.")
    );
}

#[test]
fn impact_name_reports_complete_misses_and_incomplete_hits_or_misses() {
    let repo = parse_cap_repo();
    let zero = repo.graph(&["impact", "absent", "--json"]);
    let envelope = zero.json(1);
    assert_eq!(envelope["op"], "impact");
    assert_eq!(envelope["version"], 1);
    assert_eq!(envelope["complete"], true);
    assert_eq!(
        envelope["query"],
        json!({"name":"absent","depth":1,"limit":100,"offset":0,"definitions":0})
    );
    assert_eq!(envelope["seeds"], json!(["absent"]));
    for key in ["edges", "files", "hops", "nodes"] {
        assert_eq!(envelope[key], json!([]), "{key}");
    }
    assert!(envelope.get("chain").is_none());
    assert!(zero.stderr.contains("no use of \"absent\""));
    for (code, count) in [(1, 0), (0, 1)] {
        if count > 0 {
            repo.write("ok.rs", "fn refer() { let _ = target; }");
        }
        let run = repo.graph(&["impact", "target", "--json"]);
        let value = run.json(code);
        assert_eq!(value["complete"], false);
        assert_eq!(value["edges"].as_array().unwrap().len(), count);
        assert_eq!(run.stderr, COVERAGE);
    }
}

#[test]
fn impact_path_lists_uses_from_other_files_of_the_same_family() {
    let repo = SearchRepo::new();
    let target = "export function seed() { seed(); }\n";
    repo.write("-target.ts", target);
    repo.write(
        "tests/use.js",
        "import { seed } from './target';\nfunction run() { seed(); }\n",
    );
    repo.write("other.py", "seed()\n");
    let text = repo.graph(&["impact", "--", "-target.ts"]);
    assert_eq!(text.code, 0, "{text:?}");
    assert_eq!(
        text.lines(),
        [
            "hop 1:",
            "tests/use.js:1: [file scope] (import) import { seed } from './target';",
            "tests/use.js:2: [run] (call) function run() { seed(); }",
            "files:",
            "tests/use.js [test]: call 1, ref 0, import 1; holders 1",
            "complete: true",
        ]
    );
    let page = repo
        .graph(&[
            "impact",
            "--json",
            "--limit=1",
            "--offset=1",
            "--",
            "-target.ts",
        ])
        .json(0);
    assert_eq!(
        (page["version"].as_u64(), page["op"].as_str()),
        (Some(1), Some("impact"))
    );
    assert_eq!(
        page["query"],
        json!({
            "path":"-target.ts", "path_lossy":false,"depth":1,"limit":1,"offset":1,
            "seed_demand":1,"seed_kept":1,"seed_cut":0,"seed_long":0,"seed_scan":"verified"
        })
    );
    assert_eq!(page["seeds"], json!(["seed"]));
    assert_eq!(page["parse"]["seed_bytes"], target.len());
    assert_eq!(
        page["edges"],
        json!([{
            "hop":1,"path":"tests/use.js","path_lossy":false,"line":2,"column":17,
            "holder":{"name":"run","first_line":2,"callable":true},"callee":"seed",
            "family":"javascript","namespace":"fn","kind":"name_only","definition":null,
            "name_only":true,"back_edge":false,"role":"call",
            "text":"function run() { seed(); }","truncated_bytes":0,"text_reason":null
        }])
    );
    assert_eq!(
        page["files"],
        json!([
            {"path":"tests/use.js","path_lossy":false,"file_kind":"test","call":1,"ref":0,"import":1,"holders":1}
        ])
    );
    assert_eq!(page["complete"], true);
}

#[test]
fn impact_path_reports_symbol_uses_not_path_imports_within_the_root() {
    let repo = SearchRepo::new();
    repo.write("sub/target.ts", "export function seed() {}\n");
    repo.write("sub/use.ts", "seed();\n");
    repo.write("sub/load.ts", "import './target.ts';\n");
    repo.write("outside.ts", "seed();\n");
    repo.track_all();

    let unscoped = repo.graph(&["impact", "sub/target.ts", "--json"]).json(0);
    for key in ["edges", "files"] {
        let paths: Vec<_> = unscoped[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["outside.ts", "sub/use.ts"], "{key}");
    }
    let scoped = repo
        .graph(&["impact", "target.ts", "--root=sub", "--json"])
        .json(0);
    assert_eq!(scoped["edges"].as_array().unwrap().len(), 1);
    assert_eq!(scoped["edges"][0]["path"], "use.ts");
    assert_eq!(scoped["edges"][0]["role"], "call");
    assert_eq!(scoped["complete"], true);

    let help = repo.graph(&["impact", "--help"]);
    assert_eq!(help.code, 0, "{help:?}");
    for rule in [
        "PATH impact does not list the files that import PATH.",
        "A subfolder covers that subtree only.",
    ] {
        assert!(help.stdout.contains(rule), "{rule}");
    }
}

#[test]
fn impact_rejects_commit_as_an_unknown_flag() {
    let run = SearchRepo::new().graph(&["impact", "--commit"]);
    assert_eq!(run.code, 2, "{run:?}");
    assert_eq!(run.stdout, "");
    assert_eq!(
        run.stderr,
        "skim graph: unknown flag \"--commit\"; run skim graph --help\n"
    );
}

#[test]
fn impact_path_keeps_provenance_flag_after_the_separator_as_a_path() {
    let repo = SearchRepo::new();
    repo.write("--commit", "text");
    let run = repo.graph(&["impact", "--json", "--", "--commit"]);
    assert_eq!(
        run.json(2),
        json!({"error": "impact PATH --commit: not a code candidate"})
    );
}

#[test]
fn impact_path_omits_loop_local_and_blank_names() {
    let repo = SearchRepo::new();
    for ext in ["ts", "js"] {
        let path = format!("target.{ext}");
        repo.write(&path, "for (let local = 0; local < 2; local++) {}\nfor (var shared = 0; shared < 2; shared++) {}");
        repo.write("use.js", "consume(local, shared);");
        let page = repo.graph(&["impact", &path, "--json"]).json(0);
        assert_eq!(page["seeds"], json!(["shared"]));
        assert!(
            page["edges"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["callee"] == "shared")
        );
    }
    repo.write("target.go", "package p\nconst _, X = 1, 2\nvar _ = X\n");
    repo.write("use.go", "package p\nfunc f() { _ = X }\n");
    let page = repo.graph(&["impact", "target.go", "--json"]).json(0);
    assert_eq!(page["seeds"], json!(["X"]));
    assert_eq!(page["edges"].as_array().unwrap().len(), 1);
}

#[test]
fn impact_path_excludes_python_calls_to_rust_seeds() {
    let repo = SearchRepo::new();
    repo.write("target.rs", "fn seed() {}\n");
    repo.write("use.rs", "fn run() { seed(); }\n");
    repo.write("use.py", "seed()\n");

    let unscoped = repo.graph(&["impact", "seed", "--json"]).json(0);
    assert_eq!(unscoped["edges"].as_array().unwrap().len(), 2);
    assert_eq!(unscoped["edges"][0]["path"], "use.py");

    let scoped = repo.graph(&["impact", "target.rs", "--json"]).json(0);
    assert_eq!(scoped["edges"].as_array().unwrap().len(), 1);
    assert_eq!(scoped["edges"][0]["path"], "use.rs");
    assert_eq!(scoped["edges"][0]["role"], "call");
    assert_eq!(scoped["complete"], true);
}

#[test]
fn impact_path_drops_the_extra_seed_and_reports_an_incomplete_miss() {
    // This fixture exercises the current CLI seed bound, not a lowered unit limit.
    const SEED_LIMIT: usize = 1_024;
    let repo = SearchRepo::new();
    let target: String = (0..=SEED_LIMIT)
        .rev()
        .map(|n| format!("fn seed_{n:04}() {{}}\n"))
        .collect();
    repo.write("target.rs", target);
    repo.write(
        "use.rs",
        format!("fn run() {{ seed_{SEED_LIMIT:04}(); }}\n"),
    );

    let run = repo.graph(&["impact", "target.rs", "--json"]);
    let value = run.json(1);
    assert_eq!(value["query"]["seed_demand"], SEED_LIMIT + 1);
    assert_eq!(value["query"]["seed_kept"], SEED_LIMIT);
    assert_eq!(value["query"]["seed_cut"], 1);
    assert_eq!(value["seeds"].as_array().unwrap().len(), SEED_LIMIT);
    assert_eq!(value["seeds"][SEED_LIMIT - 1], "seed_1023");
    assert_eq!(value["edges"], json!([]));
    assert_eq!(value["files"], json!([]));
    assert_eq!(value["complete"], false);
    assert_eq!(value["bounds"]["class_a"], json!({}));
    assert_eq!(value["bounds"].get("class_a_stop"), Some(&Value::Null));
    let notice = "coverage: complete false; seed loss: 1 seed cut — use --root to narrow the graph";
    assert_eq!(value["notices"], json!([notice]));
    assert_eq!(run.stderr, format!("skim graph: {notice}\n"));
}

#[test]
fn impact_path_reports_a_verified_empty_scan_after_the_build() {
    let repo = SearchRepo::new();
    let target = "export { seed } from './use';\nexport default function () {}\n";
    repo.write("empty.ts", target);
    repo.write("use.ts", "export function seed() {}\n");
    let run = repo.graph(&["impact", "./empty.ts", "--json"]);
    let value = run.json(1);
    assert_eq!(value["complete"], true);
    assert_eq!(
        value["query"],
        json!({
            "path":"empty.ts","path_lossy":false,"depth":1,"limit":100,"offset":0,
            "seed_demand":0,"seed_kept":0,"seed_cut":0,"seed_long":0,"seed_scan":"verified"
        })
    );
    assert_eq!(value["parse"]["seed_bytes"], target.len());
    assert_eq!(value["parse"]["files"], 2);
    for key in ["seeds", "edges", "files"] {
        assert_eq!(value[key], json!([]), "{key}");
    }
    assert_eq!(
        value["notices"],
        json!(["0 top-level declarations in empty.ts"])
    );
    assert_eq!(
        run.stderr,
        "skim graph: 0 top-level declarations in empty.ts\n"
    );
}

#[test]
fn impact_path_keeps_an_empty_scan_complete_above_the_class_a_byte_cap() {
    let repo = parse_cap_repo();
    repo.write("empty.rs", "// No declarations.\n");
    // The 32 admitted files together exceed the 32 MiB planned re-read cap.
    let cut = repo.root().join("cut.rs");
    for i in 1..32 {
        fs::copy(&cut, repo.root().join(format!("cut{i}.rs"))).unwrap();
    }

    let name = repo.graph(&["impact", "absent", "--json"]).json(1);
    assert_eq!(name["complete"], false);
    assert_eq!(
        name["bounds"]["class_a_stop"],
        "class A byte cap (planned): 32 files count as matches"
    );

    let path = repo.graph(&["impact", "empty.rs", "--json"]).json(1);
    assert_eq!(path["parse"]["unparsed"], json!({"parse_cap":32}));
    assert_eq!(path["query"]["seed_scan"], "verified");
    assert_eq!(path["complete"], true);
    assert_eq!(
        path["notices"],
        json!(["0 top-level declarations in empty.rs"])
    );

    let text = repo.graph(&["impact", "empty.rs"]);
    assert_eq!(text.code, 1, "{text:?}");
    assert_eq!(text.stdout, "complete: true\n");
    assert_eq!(
        text.stderr,
        "skim graph: 0 top-level declarations in empty.rs\n"
    );
}

#[test]
fn impact_path_reports_a_partial_empty_scan_with_the_coverage_marker() {
    let repo = SearchRepo::new();
    repo.write("broken.rs", "}\n");
    let run = repo.graph(&["impact", "broken.rs", "--json"]);
    let value = run.json(1);
    assert_eq!(value["complete"], false);
    assert_eq!(
        value["query"],
        json!({
            "path":"broken.rs","path_lossy":false,"depth":1,"limit":100,"offset":0,
            "seed_demand":0,"seed_kept":0,"seed_cut":0,"seed_long":0,"seed_scan":"partial"
        })
    );
    assert_eq!(value["parse"]["seed_bytes"], 2);
    assert_eq!(value["parse"]["syntax_error"], 1);
    for key in ["seeds", "edges", "files"] {
        assert_eq!(value[key], json!([]), "{key}");
    }
    let notice = "coverage: complete false; syntax_error: 1 file, 0 matched; seed loss: declaration scan has a syntax error — use --root to narrow the graph";
    assert_eq!(value["notices"], json!([notice]));
    assert_eq!(run.stderr, format!("skim graph: {notice}\n"));
}

#[test]
fn impact_usage_errors_keep_the_graph_prefix_and_json_shape() {
    let repo = SearchRepo::new();
    for (args, expected) in [
        (&["impact", "--json"][..], "impact needs one NAME or PATH"),
        (
            &["impact", "--json", "one", "two"][..],
            "impact takes one NAME or PATH",
        ),
        (
            &["impact", "one", "--wat", "--json"][..],
            "unknown flag \"--wat\"; run skim graph --help",
        ),
    ] {
        let run = repo.graph(args);
        assert_eq!(run.json(2), json!({"error":expected}));
        assert_eq!(run.stderr, format!("skim graph: {expected}\n"));
    }
}

#[cfg(unix)]
#[test]
fn impact_pipe_exits_only_change_for_closed_stdout() {
    use std::process::Stdio;

    let repo = parse_cap_repo();
    let args = ["impact", "target", "--json"];
    let open = repo.graph(&args);
    assert_eq!(open.json(1)["complete"], false);
    for stdout in [false, true] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let mut command = repo.std_graph_command(&args);
        if stdout {
            command.stdout(Stdio::from(writer));
        } else {
            command.stderr(Stdio::from(writer));
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(if stdout { 141 } else { 1 }));
        if stdout {
            assert_eq!(output.stderr, open.stderr.as_bytes());
        } else {
            let mut json: Value = serde_json::from_slice(&output.stdout).unwrap();
            let mut expected = open.json(1);
            json.as_object_mut().unwrap().remove("duration_ms");
            expected.as_object_mut().unwrap().remove("duration_ms");
            assert_eq!(json, expected);
        }
    }
}
