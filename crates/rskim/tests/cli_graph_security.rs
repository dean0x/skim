//! Trust-boundary contracts for `skim graph`.

mod common;

use std::fs;
use std::path::Path;

use common::search_repo::{Run, SearchRepo, finish};
use serde_json::{Value, json};

const CALL: &str = "fn caller() { target(); }\n";
const EDGE: &str = "ok.rs:1: [caller] (name_only) fn caller() { target(); }";
const QUERY: &[&str] = &["callers", "target", "--json"];
const PATH_QUERY: &[&str] = &["path", "caller", "target", "--json"];
const PATH_TEXT: &[&str] = &["path", "caller", "target"];
const CYCLE_A: &str = "import './b';\n";
const CYCLE_B: &str = "import './a';\n";
const CYCLES_TEXT: &[&str] = &["cycles"];
const CYCLES_JSON: &[&str] = &["cycles", "--json"];
const CYCLES_FOUND: &str = "group: 2 members, 2 edges; kinds: value; load_time: true\n\
                            \x20 members: a.ts, b.ts\n\
                            \x20 example: a.ts -> b.ts -> a.ts\n\
                            groups: 1; self-imports: 0\n\
                            specifiers: 2 resolved, 0 unresolved, 0 refused, 0 dropped, 0 targets not parsed; out_of_scope: 0\n\
                            complete: true\n";
const PATH_FOUND: &str = "path: rust fn caller -> target (1 hop, name_only)\n\
                          ok.rs:1: [caller] (name_only) fn caller() { target(); }\n\
                          other shortest chains: 0\n\
                          complete: true\n";

/// Check the two-file group that `CYCLE_A` and `CYCLE_B` make.
fn assert_cycles_found(args: &[&str], run: &Run) {
    if args == CYCLES_JSON {
        assert_eq!(run.json(0)["groups"][0]["members"], json!(["a.ts", "b.ts"]));
    } else {
        assert_eq!(run.stdout, CYCLES_FOUND);
    }
}

fn assert_caller_path(value: &Value) {
    let chain = value["chain"].as_array().unwrap();
    assert_eq!(chain.len(), 1);
    assert_eq!(chain[0]["path"], "ok.rs");
    assert_eq!(chain[0]["line"], 1);
    assert_eq!(chain[0]["holder"]["name"], "caller");
    assert_eq!(chain[0]["callee"], "target");
    assert_eq!(chain[0]["text"], CALL.trim_end());
    assert_eq!(value["complete"], true);
    assert_eq!(value["other_chains"], 0);
}

fn paths(value: &Value) -> Vec<&str> {
    value["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|edge| edge["path"].as_str().unwrap())
        .collect()
}

#[test]
fn a_repository_without_head_does_not_fall_back_to_a_walk() {
    let repo = SearchRepo::new();
    repo.write("src/visible.rs", CALL);
    repo.track_all();
    fs::remove_file(repo.root().join(".git/HEAD")).unwrap();
    for op in [&["callers", "target"][..], PATH_TEXT] {
        let args = [op, &["--root", "src"]].concat();
        let text = repo.graph(&args);
        assert_eq!(text.code, 2, "{text:?}");
        assert!(text.stdout.is_empty(), "{text:?}");
        let error = text.stderr.strip_prefix("skim graph: ").unwrap();
        let error = error.strip_suffix('\n').unwrap();
        assert!(error.starts_with("cannot read the repository"), "{text:?}");
        assert!(error.contains("HEAD") && !error.contains('\n'), "{text:?}");
        let run = repo.graph(&[args.as_slice(), &["--json"]].concat());
        assert_eq!(run.json(2), json!({"error": error}));
        assert_eq!(run.stderr, text.stderr);
    }
}

#[cfg(unix)]
#[test]
fn a_tracked_path_with_an_external_parent_or_final_link_is_not_read() {
    use std::os::unix::fs::symlink;

    let repo = SearchRepo::new();
    repo.write("ok.rs", CALL);
    repo.write("parent/held.rs", CALL);
    repo.write("last.rs", CALL);
    let outside = tempfile::tempdir().unwrap();
    let held = outside.path().join("held.rs");
    fs::write(&held, "fn outside_name() { target(); }\n").unwrap();
    symlink(&held, repo.root().join("indexed.rs")).unwrap();
    repo.track_all();
    fs::remove_dir_all(repo.root().join("parent")).unwrap();
    fs::remove_file(repo.root().join("last.rs")).unwrap();
    symlink(outside.path(), repo.root().join("parent")).unwrap();
    symlink(&held, repo.root().join("last.rs")).unwrap();

    // The index lists last.rs as a regular file. The contained read must still
    // refuse the final link before the PATH seed scan can see the linked text.
    let target = repo.graph(&["impact", "last.rs", "--json"]);
    let error = "impact PATH last.rs: left out: symlink";
    assert_eq!(target.json(2), json!({"error":error}));
    assert_eq!(target.stderr, format!("skim graph: {error}\n"));

    let note = "coverage: complete true; outside_root: 1 file left out; symlink: 2 files left out — use --root to narrow the graph";
    for args in [QUERY, PATH_QUERY] {
        let run = repo.graph(args);
        let value = run.json(0);
        if args == PATH_QUERY {
            assert_caller_path(&value);
        } else {
            assert_eq!(paths(&value), ["ok.rs"]);
        }
        assert_eq!(value["left_out"]["outside_root"], 1);
        assert_eq!(value["left_out"]["symlink"], 2);
        assert_eq!(value["complete"], true);
        assert_eq!(value["notices"], json!([note]));
        assert_eq!(run.stderr, format!("skim graph: {note}\n"));
        assert!(!run.stdout.contains("outside_name"));
    }
    let miss = repo.graph(&["path", "outside_name", "target", "--json"]);
    let value = miss.json(1);
    let absent = "no chain from \"outside_name\" to \"target\" within 3 hops in 1 parsed file (0 definitions and 0 definitions)";
    assert_eq!(value["chain"], json!([]));
    assert_eq!(value["complete"], true);
    assert_eq!(value["notices"], json!([note, absent]));
    assert_eq!(
        miss.stderr,
        format!("skim graph: {note}\nskim graph: {absent}\n")
    );
}

#[cfg(unix)]
#[test]
fn a_tracked_code_path_replaced_by_a_fifo_is_counted_and_does_not_block() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;

    let repo = SearchRepo::new();
    repo.write("pipe.rs", CALL);
    repo.write("ok.rs", CALL);
    repo.track_all();
    let path = repo.root().join("pipe.rs");
    fs::remove_file(&path).unwrap();
    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: The NUL-terminated path lives through the call.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
    let note =
        "coverage: complete true; unreadable: 1 file left out — use --root to narrow the graph";
    for args in [QUERY, PATH_QUERY] {
        let output = common::run_bounded(repo.std_graph_command(args));
        let run = Run {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        };
        let value = run.json(0);
        if args == PATH_QUERY {
            assert_caller_path(&value);
        } else {
            assert_eq!(paths(&value), ["ok.rs"]);
        }
        assert_eq!(value["left_out"]["unreadable"], 1);
        assert_eq!(value["complete"], true);
        assert_eq!(value["notices"], json!([note]));
        assert_eq!(run.stderr, format!("skim graph: {note}\n"));
    }
}

#[test]
fn root_discovery_stops_below_home_and_at_a_git_ceiling() {
    let repo = SearchRepo::new();
    repo.write("ok.rs", CALL);
    repo.write("sub/deep/inside.rs", CALL);
    repo.track_all();
    let deep = repo.root().join("sub/deep");
    let open = repo.graph_in(&deep, QUERY);
    assert_eq!(paths(&open.json(0)), ["ok.rs", "sub/deep/inside.rs"]);
    assert_eq!(
        open.stderr,
        format!(
            "skim graph: the graph reads {} (the repository that holds the current folder)\n",
            repo.canonical_root().display()
        )
    );
    let ceiling = finish(
        repo.skim()
            .current_dir(&deep)
            .env("GIT_CEILING_DIRECTORIES", repo.canonical_root().join("sub"))
            .arg("graph")
            .args(QUERY),
    );
    assert_eq!(paths(&ceiling.json(0)), ["inside.rs"]);
    assert_eq!(ceiling.stderr, "");

    // An actual repository in the sandbox home must not become the root.
    gix::init(repo.home()).unwrap();
    fs::write(repo.home().join("outside.rs"), CALL).unwrap();
    let work = repo.home().join("work");
    fs::create_dir(&work).unwrap();
    fs::write(work.join("inside.rs"), CALL).unwrap();
    let run = repo.graph_in(&work, QUERY);
    assert_eq!(paths(&run.json(0)), ["inside.rs"]);
    assert_eq!(run.stderr, "");
}

#[cfg(unix)]
#[test]
fn the_filesystem_root_requires_explicit_root() {
    let repo = SearchRepo::new();
    let run = repo.graph_in(Path::new("/"), &["callers", "target"]);
    assert_eq!(run.code, 2, "{run:?}");
    assert_eq!(run.stdout, "");
    assert_eq!(
        run.stderr,
        "skim graph: refusing to read / implicitly for a graph; pass --root /\n"
    );
}

#[cfg(unix)]
#[test]
fn the_65th_ceiling_entry_stops_discovery_and_prints_the_exact_graph_note() {
    let repo = SearchRepo::new();
    repo.write("src/.hidden.rs", CALL);
    repo.track_all();
    let run = |entries| {
        finish(
            repo.skim()
                .env(
                    "GIT_CEILING_DIRECTORIES",
                    std::env::join_paths(
                        (0..entries).map(|n| repo.home().join(format!("ceiling-{n}"))),
                    )
                    .unwrap(),
                )
                .args(["graph", "callers", "target", "--json", "--root", "src"]),
        )
    };
    let at = run(64);
    assert_eq!(paths(&at.json(0)), [".hidden.rs"]);
    assert_eq!(at.stderr, "");
    let over = run(65);
    let value = over.json(1);
    let note = format!(
        "GIT_CEILING_DIRECTORIES has 65 entries; the graph reads the first 64 and drops 1. It does not go above {}/src to find a repository, so the tracked files that the walk skips (hidden and ignored files) are not read",
        repo.canonical_root().display()
    );
    let empty = "no call of \"target\" in 0 parsed files (0 definitions)";
    assert_eq!(paths(&value), Vec::<&str>::new());
    assert_eq!(value["notices"], json!([note, empty]));
    assert_eq!(
        over.stderr,
        format!("skim graph: {note}\nskim graph: {empty}\n")
    );
}

#[test]
fn a_file_or_a_missing_directory_cannot_be_the_root() {
    let repo = SearchRepo::new();
    repo.write("ok.rs", CALL);
    for (path, prefix) in [
        ("ok.rs", "--root ok.rs is not a directory"),
        ("missing", "--root missing:"),
    ] {
        let run = repo.graph(&["callers", "target", "--json", "--root", path]);
        let error = run.stderr.strip_prefix("skim graph: ").unwrap().trim_end();
        assert!(error.starts_with(prefix), "{run:?}");
        assert_eq!(run.json(2), json!({"error": error}));
    }
}

#[cfg(unix)]
#[test]
fn a_foreign_owned_ancestor_is_not_adopted() {
    use std::os::unix::fs::chown;

    let repo = SearchRepo::new();
    repo.write("outside.rs", CALL);
    repo.write("src/inside.rs", CALL);
    repo.track_all();
    let sub = repo.root().join("src");
    let original = repo.graph_in(&sub, QUERY);
    assert_eq!(paths(&original.json(0)), ["outside.rs", "src/inside.rs"]);
    // SAFETY: geteuid has no preconditions.
    let user = unsafe { libc::geteuid() };
    if user != 0 {
        eprintln!(
            "skip foreign-owner fixture: it needs permission to change the owner of a temporary .git directory"
        );
        return;
    }
    let git = repo.root().join(".git");
    chown(&git, Some(65534), None).unwrap();
    let graph = repo.graph_in(&sub, QUERY);
    let search = repo.search_in(&sub, &["target", "-l"]);
    chown(&git, Some(user), None).unwrap();
    let root = repo.canonical_root();
    let sub = root.join("src");
    let note = format!(
        "the .git entry in {} belongs to another user; the graph does not go above {} to find a repository",
        root.display(),
        sub.display()
    );
    let value = graph.json(0);
    assert_eq!(paths(&value), ["inside.rs"]);
    assert_eq!(value["notices"], json!([note]));
    assert_eq!(graph.stderr, format!("skim graph: {note}\n"));
    assert_eq!(search.code, 0, "{search:?}");
    assert_eq!(search.stdout, "inside.rs\n");
    assert_eq!(
        search.stderr.lines().next().unwrap(),
        format!(
            "skim search: the .git entry in {root:?} belongs to another user; the search does not go above {sub:?} to find a repository"
        )
    );
}

#[test]
fn long_callees_are_ignored_but_long_holders_hide_an_edge() {
    let repo = SearchRepo::new();
    let long_callee = "c".repeat(257);
    let long_holder = "h".repeat(257);
    repo.write("ok.rs", CALL);
    repo.write("long.rs", format!("fn other() {{ {long_callee}(); }}\n"));
    let callee = repo.graph(QUERY);
    let value = callee.json(0);
    assert_eq!(paths(&value), ["ok.rs"]);
    assert_eq!(value["complete"], true);
    assert_eq!(value["bounds"]["long_names"], 1);
    assert_eq!(value["cost"]["edge_count"], 1);
    assert_eq!(
        callee.stderr,
        "skim graph: coverage: complete true; 1 long callee and 0 long imports ignored — use --root to narrow the graph\n"
    );

    repo.write("hidden.rs", format!("fn {long_holder}() {{ target(); }}\n"));
    let holder = repo.graph(QUERY);
    let value = holder.json(0);
    assert_eq!(paths(&value), ["ok.rs"]);
    assert_eq!(value["complete"], false);
    assert_eq!(value["bounds"]["hidden_long_holders"], 1);
    assert_eq!(value["hops"][0]["hidden"], 1);
    assert_eq!(value["hops"][0]["total"], 2);
    assert_eq!(
        holder.stderr,
        "skim graph: coverage: complete false; hop 1: 0 names not expanded; 1 edge hidden (names 0, nodes 0, edges 0, long holders 1); 1 long callee and 0 long imports ignored — use --root to narrow the graph\n"
    );
    let text = repo.graph(&["callers", "target"]);
    assert_eq!(text.code, 0, "{text:?}");
    assert_eq!(
        text.lines(),
        ["hop 1: rust fn target", EDGE, "complete: false"]
    );
    assert!(!holder.stdout.contains(&long_holder) && !holder.stdout.contains(&long_callee));
}

#[test]
fn deep_inputs_do_not_abort_and_only_files_with_call_grammars_enter_the_parse() {
    let repo = SearchRepo::new();
    let (open, close) = ("(".repeat(1024), ")".repeat(1024));
    for (path, source) in [
        ("deep.md", format!("{} target\n", "> ".repeat(1024))),
        (
            "deep.json",
            format!("{}0{}", "[".repeat(1024), "]".repeat(1024)),
        ),
        ("deep.txt", format!("{open}target{close}")),
        ("deep.py", format!("x = {open}1{close}\n")),
        (
            "deep.sh",
            format!("x=$({}echo 1{})\n", "$(".repeat(1024), ")".repeat(1024)),
        ),
        ("deep.rb", format!("x = {open}1{close}\n")),
        ("deep.cpp", format!("int x = {open}1{close};\n")),
    ] {
        repo.write(path, source);
    }
    repo.write("ok.rs", CALL);
    let run = repo.graph(QUERY);
    let value = run.json(0);
    assert_eq!(paths(&value), ["ok.rs"]);
    assert_eq!(value["parse"]["not_code"], 3);
    assert_eq!(value["parse"]["admitted"], 5);
    assert_eq!(value["complete"], true);
}

#[test]
fn a_control_bearing_holder_and_expanded_callee_are_escaped_in_text() {
    let repo = SearchRepo::new();
    let name = "alpha_\u{202e}\u{7f}";
    repo.write("a.sh", format!("{name}() {{\n  target\n}}\n{name}\n"));
    let args = ["callers", "target", "--depth", "2"];
    let run = repo.graph(&args);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(
        run.lines(),
        [
            "hop 1: bash fn target",
            "a.sh:2: [alpha_\\u{202e}\\x7F] (name_only) target",
            "hop 2: bash fn alpha_\\u{202e}\\x7F",
            "a.sh:4: [file scope] (name_only) alpha_\\u{202e}\\x7F",
            "complete: true",
        ]
    );
    let value = repo.graph(&[&args[..], &["--json"]].concat()).json(0);
    assert_eq!(value["edges"][0]["holder"]["name"], name);
    assert_eq!(value["edges"][1]["callee"], name);
}

#[test]
fn control_characters_in_source_text_are_escaped_but_json_keeps_them() {
    let repo = SearchRepo::new();
    let source = "fn caller() { target(); } // A\u{1b}[2J\rB\u{85}C\u{202e}D\u{7f}E";
    repo.write("ok.rs", format!("{source}\n"));
    let run = repo.graph(&["callers", "target"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(
        run.lines(),
        [
            "hop 1: rust fn target",
            "ok.rs:1: [caller] (name_only) fn caller() { target(); } // A\\x1B[2J\\x0DB\\u{85}C\\u{202e}D\\x7FE",
            "complete: true"
        ]
    );
    let value = repo.graph(QUERY).json(0);
    assert_eq!(value["edges"][0]["text"], source);
    assert_eq!(value["edges"][0]["truncated_bytes"], 0);
}

#[cfg(unix)]
#[test]
fn unusual_paths_are_quoted_in_rows_and_root_notices() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let sandbox = tempfile::tempdir().unwrap();
    let repo = SearchRepo::new();
    let root_name = "we\nird\u{1b}[31m";
    let root = sandbox.path().join(root_name);
    fs::rename(repo.root(), &root).unwrap();
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(root.join(format!("{root_name}.rs")), CALL).unwrap();
    let run = repo.graph_in(&sub, &["callers", "target"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(
        run.lines(),
        [
            "hop 1: rust fn target",
            "\"we\\nird\\033[31m.rs\":1: [caller] (name_only) fn caller() { target(); }",
            "complete: true"
        ]
    );
    let parent = sandbox.path().canonicalize().unwrap();
    assert_eq!(
        run.stderr,
        format!(
            "skim graph: the graph reads \"{}/we\\nird\\033[31m\" (the repository that holds the current folder)\n",
            parent.display()
        )
    );

    let raw = root.join(OsStr::from_bytes(b"bad\xff.rs"));
    match fs::write(raw, CALL) {
        Ok(()) => {}
        Err(error) if matches!(error.raw_os_error(), Some(libc::EILSEQ | libc::EINVAL)) => {
            eprintln!("skip non-UTF-8 path fixture: this filesystem rejects the name ({error})");
            return;
        }
        Err(error) => panic!("non-UTF-8 fixture: {error}"),
    }
    let value = repo.graph_in(&root, QUERY).json(0);
    assert_eq!(
        paths(&value),
        ["\"bad\\377.rs\"", "\"we\\nird\\033[31m.rs\""]
    );
    assert_eq!(value["edges"][0]["path_lossy"], true);
    assert_eq!(value["edges"][1]["path_lossy"], false);
}

#[cfg(unix)]
#[test]
fn path_escapes_controls_in_chain_hops_but_preserves_json_names_and_text() {
    let repo = SearchRepo::new();
    let path = "a\u{1b}\r\u{202e}\u{7f}.sh";
    let name = "alpha_\u{202e}\u{7f}";
    let text = "target # A\u{1b}[2J\rB\u{202e}C\u{7f}D";
    repo.write(
        path,
        format!("caller() {{\n  {name}\n}}\n{name}() {{\n  {text}\n}}\n"),
    );
    let quoted = r#""a\033\r\342\200\256\177.sh""#;
    let escaped = r"alpha_\u{202e}\x7F";
    let run = repo.graph(PATH_TEXT);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(run.stderr, "");
    assert_eq!(
        run.stdout,
        format!(
            "path: bash fn caller -> target (2 hops, name_only)\n\
             {quoted}:2: [caller] (name_only) {escaped}\n\
             {quoted}:5: [{escaped}] (name_only) target # A\\x1B[2J\\x0DB\\u{{202e}}C\\x7FD\n\
             other shortest chains: 0\n\
             complete: true\n"
        )
    );
    let run = repo.graph(PATH_QUERY);
    let value = run.json(0);
    assert_eq!(run.stderr, "");
    let chain = value["chain"].as_array().unwrap();
    assert_eq!(chain.len(), 2);
    for (hop, (line, holder, callee, source)) in chain.iter().zip([
        (2, "caller", name, format!("  {name}")),
        (5, name, "target", format!("  {text}")),
    ]) {
        assert_eq!(hop["path"], quoted);
        assert_eq!(hop["path_lossy"], false);
        assert_eq!(hop["line"], line);
        assert_eq!(hop["holder"]["name"], holder);
        assert_eq!(hop["callee"], callee);
        assert_eq!(hop["text"], source);
        assert_eq!(hop["truncated_bytes"], 0);
    }
    assert_eq!(value["complete"], true);
    assert_eq!(value["notices"], json!([]));
}

#[cfg(unix)]
#[test]
fn impact_escapes_controls_in_paths_and_holder_names() {
    let repo = SearchRepo::new();
    let path = "a\u{1b}\u{202e}.sh";
    let holder = "alpha_\u{202e}\u{1b}";
    repo.write(path, format!("{holder}() {{\n  target\n}}\n"));
    let quoted = r#""a\033\342\200\256.sh""#;
    let escaped = r"alpha_\u{202e}\x1B";
    let run = repo.graph(&["impact", "target"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(run.stderr, "");
    assert_eq!(
        run.lines(),
        [
            "hop 1:",
            &format!("{quoted}:2: [{escaped}] (call) target"),
            "files:",
            &format!("{quoted}: call 1, ref 0, import 0; holders 1"),
            "complete: true",
        ]
    );
    let run = repo.graph(&["impact", "target", "--json"]);
    assert!(!run.stdout.contains('\u{1b}'));
    assert!(run.stdout.contains(r"\u001b"));
    let value = run.json(0);
    assert_eq!(paths(&value), [quoted]);
    assert_eq!(value["edges"][0]["holder"]["name"], holder);
    assert_eq!(value["edges"][0]["path_lossy"], false);
    assert_eq!(value["files"][0]["path"], quoted);
}

#[test]
fn impact_path_echoes_the_matched_candidate_with_path_quoting() {
    let repo = SearchRepo::new();
    let path = "a\u{202e}.rs";
    repo.write(&format!("sub/{path}"), "fn seed() {}\n");
    repo.write("sub/use.rs", "fn run() { seed(); }\n");
    repo.write("outside.rs", "fn outside() { seed(); }\n");
    let arg = format!("./{path}");
    let run = repo.graph(&["impact", &arg, "--root=sub", "--json"]);
    assert_eq!(run.stderr, "");
    assert!(!run.stdout.contains('\u{202e}'));
    let value = run.json(0);
    assert_eq!(value["query"]["path"], r#""a\342\200\256.rs""#);
    assert_eq!(value["query"]["path_lossy"], false);
    assert_eq!(paths(&value), ["use.rs"]);
}

#[test]
fn impact_path_failures_report_only_a_quoted_error_and_the_read_reason() {
    let repo = SearchRepo::new();
    repo.write("sub/ok.rs", "fn seed() {}\n");
    repo.write("notes.txt", "notes");
    repo.write("binary.rs", b"\0binary");
    repo.write("invalid.rs", b"\xff");
    repo.write("large.rs", vec![b'x'; (5 << 20) + 1]);
    repo.write("parse.rs", vec![b'x'; (1 << 20) + 1]);
    let long_path = format!("{}.rs", "p".repeat(4094));
    for (arg, quoted, reason) in [
        ("./sub", "./sub", "not in the graph universe"),
        ("/sub/ok.rs", "/sub/ok.rs", "invalid root-relative PATH"),
        (
            "sub/../sub/ok.rs",
            "sub/../sub/ok.rs",
            "invalid root-relative PATH",
        ),
        (
            "a\n\u{1b}\u{202e}.rs",
            r#""a\n\033\342\200\256.rs""#,
            "invalid root-relative PATH",
        ),
        ("./notes.txt", "./notes.txt", "not a code candidate"),
        ("binary.rs", "binary.rs", "left out: binary"),
        ("invalid.rs", "invalid.rs", "left out: not_utf8"),
        ("large.rs", "large.rs", "left out: too_large"),
        ("parse.rs", "parse.rs", "seed scan failed: parse_cap"),
        (&long_path, &long_path, "PATH exceeds the 4096-byte limit"),
    ] {
        let run = repo.graph(&["impact", "--json", "--", arg]);
        let error = format!("impact PATH {quoted}: {reason}");
        assert_eq!(run.json(2), json!({"error":error}), "{reason}");
        assert_eq!(run.stderr, format!("skim graph: {error}\n"));
    }
}

#[test]
fn user_arguments_cannot_add_lines_or_control_bytes_to_diagnostics() {
    let repo = SearchRepo::new();
    let control = "\n\u{1b}[2J\r\u{202e}\u{7f}";
    let flag = format!("--bad{control}");
    let error = r#"unknown flag "--bad\n\u{1b}[2J\r\u{202e}\u{7f}"; run skim graph --help"#;
    for args in [QUERY, PATH_QUERY] {
        let run = repo.graph(&[args, &[&flag]].concat());
        assert_eq!(run.json(2), json!({"error":error}));
        assert_eq!(run.stderr, format!("skim graph: {error}\n"));
    }
    let name = format!("target{control}");
    for args in [&["callers", &name][..], &["path", "caller", &name]] {
        let run = repo.graph(args);
        assert_eq!(run.code, 2, "{run:?}");
        assert_eq!(run.stdout, "");
        assert_eq!(
            run.stderr,
            "skim graph: NAME must be a bare identifier of at most 256 bytes\n"
        );
    }
}

#[cfg(unix)]
fn marker_stub(dir: &Path, name: &str) {
    common::make_stub(dir, name, "unexpected stub output\n", "", 77);
    let body = fs::read_to_string(dir.join(name)).unwrap();
    let script = body.replacen(
        "#!/bin/sh\n",
        "#!/bin/sh\n: > \"$GRAPH_PROBE_DIR/${0##*/}.ran\"\n",
        1,
    );
    common::write_stub_script(dir, name, &script);
}

#[cfg(unix)]
fn checked_marker_stubs(bin: &Path) {
    checked_stubs(bin, &["git", "graph"]);
}

#[cfg(unix)]
fn checked_stubs(bin: &Path, names: &[&str]) {
    fs::create_dir(bin).unwrap();
    for name in names {
        marker_stub(bin, name);
        let check = std::process::Command::new(bin.join(name))
            .env("GRAPH_PROBE_DIR", bin)
            .current_dir(bin)
            .output()
            .unwrap();
        assert_eq!(check.status.code(), Some(77));
        assert_eq!(check.stdout, b"unexpected stub output\n");
        fs::remove_file(bin.join(format!("{name}.ran"))).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn graph_uses_no_external_git_or_graph_even_with_passthrough() {
    let repo = SearchRepo::new();
    repo.write("ok.rs", CALL);
    repo.track_all();
    let bin = repo.home().join("stubs");
    checked_marker_stubs(&bin);
    for (pass, args) in [
        ("0", &["graph", "callers", "target"][..]),
        ("0", &["graph", "callers", "target", "--json"][..]),
        ("1", &["graph", "callers", "target"][..]),
        ("0", &["--passthrough", "graph", "callers", "target"][..]),
        ("1", &["graph", "path", "caller", "target"][..]),
        (
            "0",
            &[
                "--passthrough",
                "graph",
                "path",
                "caller",
                "target",
                "--json",
            ][..],
        ),
    ] {
        let run = finish(
            repo.skim()
                .env("PATH", common::stub_path(&bin))
                .env("GRAPH_PROBE_DIR", &bin)
                .env("SKIM_PASSTHROUGH", pass)
                .args(args),
        );
        assert_eq!(run.code, 0, "{args:?}: {run:?}");
        match (args.contains(&"path"), args.contains(&"--json")) {
            (true, true) => assert_caller_path(&run.json(0)),
            (true, false) => assert_eq!(run.stdout, PATH_FOUND),
            (false, true) => assert_eq!(paths(&run.json(0)), ["ok.rs"]),
            (false, false) => assert_eq!(
                run.lines(),
                ["hop 1: rust fn target", EDGE, "complete: true"]
            ),
        }
        assert!(run.stderr.is_empty(), "{run:?}");
        for name in ["git.ran", "graph.ran"] {
            assert!(!bin.join(name).exists(), "{args:?} ran {name}");
        }
    }
}

#[cfg(unix)]
#[test]
fn impact_uses_no_external_git_or_graph_even_with_passthrough() {
    let repo = SearchRepo::new();
    repo.write("ok.rs", "fn refer() { let _ = target; }\n");
    repo.write("stub-target.rs", "fn target() {}\n");
    repo.track_all();
    let bin = repo.home().join("stubs");
    checked_marker_stubs(&bin);
    for seed in ["target", "stub-target.rs"] {
        for (pass, prefix) in [
            ("0", &[][..]),
            ("1", &[][..]),
            ("0", &["--passthrough"][..]),
        ] {
            let run = finish(
                repo.skim()
                    .env("PATH", common::stub_path(&bin))
                    .env("GRAPH_PROBE_DIR", &bin)
                    .env("SKIM_PASSTHROUGH", pass)
                    .args(prefix)
                    .args(["graph", "impact", seed, "--json"]),
            );
            for name in ["git.ran", "graph.ran"] {
                assert!(
                    !bin.join(name).exists(),
                    "{seed} {pass} {prefix:?} ran {name}"
                );
            }
            assert_eq!(run.stderr, "");
            let value = run.json(0);
            assert_eq!(paths(&value), ["ok.rs"]);
            assert_eq!(value["edges"][0]["role"], "ref");
        }
    }
}

#[cfg(unix)]
#[test]
fn wrapper_install_does_not_create_a_graph_link() {
    let repo = SearchRepo::new();
    let dir = repo.home().join(".skim/bin");
    let run = finish(common::skim_sandboxed(repo.home()).args([
        "init",
        "--agent",
        "claude",
        "--yes",
        "--wrappers",
    ]));
    assert_eq!(run.code, 0, "{run:?}");
    assert!(fs::symlink_metadata(dir.join("git")).unwrap().is_symlink());
    assert_eq!(
        fs::symlink_metadata(dir.join("graph")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
}

#[test]
fn graph_does_not_write_files_or_record_analytics() {
    let repo = SearchRepo::new();
    repo.write("ok.rs", CALL);
    repo.track_all();
    let db = repo.home().join("analytics.db");
    let analytics = || {
        let mut cmd = repo.skim();
        cmd.env_remove("SKIM_DISABLE_ANALYTICS")
            .env("SKIM_ANALYTICS_DB", &db);
        cmd
    };
    let read = finish(analytics().arg("ok.rs"));
    assert_eq!(read.code, 0, "{read:?}");
    assert!(read.stdout.contains("fn caller()"), "{read:?}");
    let rows = || analytics_rows(&db);
    let before_rows = rows();
    assert!(before_rows > 0, "the control run did not enable analytics");
    #[cfg(unix)]
    let bin = {
        let bin = repo.home().join("stubs");
        checked_marker_stubs(&bin);
        bin
    };
    let snapshot = || [tree(repo.root()), tree(repo.home())];
    let before = snapshot();
    for args in [QUERY, PATH_TEXT, PATH_QUERY] {
        let mut cmd = analytics();
        #[cfg(unix)]
        cmd.env("PATH", common::stub_path(&bin))
            .env("GRAPH_PROBE_DIR", &bin);
        let run = finish(cmd.arg("graph").args(args));
        assert_eq!(run.code, 0, "{args:?}: {run:?}");
        assert_eq!(run.stderr, "", "{args:?}");
        if args == PATH_TEXT {
            assert_eq!(run.stdout, PATH_FOUND);
        } else if args == PATH_QUERY {
            assert_caller_path(&run.json(0));
        } else {
            assert_eq!(paths(&run.json(0)), ["ok.rs"]);
        }
        #[cfg(unix)]
        for marker in ["git.ran", "graph.ran"] {
            assert!(!bin.join(marker).exists(), "{args:?} ran {marker}");
        }
        assert_eq!(snapshot(), before, "{args:?}");
        assert_eq!(rows(), before_rows, "{args:?}");
    }
}

fn analytics_rows(db: &Path) -> usize {
    rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM token_savings", [], |row| {
            row.get::<_, usize>(0)
        })
        .unwrap()
}

#[test]
fn cycles_do_not_write_files_or_record_analytics() {
    let repo = SearchRepo::new();
    repo.write("a.ts", CYCLE_A);
    repo.write("b.ts", CYCLE_B);
    repo.track_all();
    let db = repo.home().join("analytics.db");
    let analytics = || {
        let mut cmd = repo.skim();
        cmd.env_remove("SKIM_DISABLE_ANALYTICS")
            .env("SKIM_ANALYTICS_DB", &db);
        cmd
    };
    let read = finish(analytics().arg("a.ts"));
    assert_eq!(read.code, 0, "{read:?}");
    let before_rows = analytics_rows(&db);
    assert!(before_rows > 0, "the control run did not enable analytics");
    let snapshot = || [tree(repo.root()), tree(repo.home())];
    let before = snapshot();
    for args in [CYCLES_TEXT, CYCLES_JSON] {
        let run = finish(analytics().arg("graph").args(args));
        assert_eq!(run.code, 0, "{args:?}: {run:?}");
        assert_eq!(run.stderr, "", "{args:?}");
        assert_cycles_found(args, &run);
        assert_eq!(snapshot(), before, "{args:?}");
        assert_eq!(analytics_rows(&db), before_rows, "{args:?}");
    }
}

/// Capture the contents as well as the paths. Do not follow links.
fn tree(root: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Option<Vec<u8>>> {
    let mut entries = std::collections::BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    for _ in 0..128 {
        let Some(dir) = folders.pop() else {
            return entries;
        };
        for entry in fs::read_dir(dir).unwrap().take(129) {
            let entry = entry.unwrap();
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                folders.push(path.clone());
            }
            let bytes = kind.is_file().then(|| fs::read(&path).unwrap());
            entries.insert(path, bytes);
            assert!(entries.len() <= 128, "unexpected files in the test sandbox");
        }
    }
    panic!("unexpected folders in the test sandbox");
}

#[cfg(unix)]
#[test]
fn an_unreadable_walk_folder_does_not_abort_with_a_closed_stderr_pipe() {
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Stdio;

    let repo = SearchRepo::new();
    repo.write("ok.rs", CALL);
    let unreadable = repo.root().join("unlistable");
    fs::create_dir(&unreadable).unwrap();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = fs::read_dir(&unreadable).is_err();
    let debug = || repo.std_graph_command(&["callers", "target"]);
    let open = debug().env("SKIM_DEBUG", "1").output();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let closed = debug()
        .env("SKIM_DEBUG", "1")
        .stderr(Stdio::from(writer))
        .output();
    fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o700)).unwrap();
    let (open, closed) = (open.unwrap(), closed.unwrap());
    assert_eq!(open.status.code(), Some(0));
    assert_eq!(closed.status.code(), Some(0));
    let stdout = format!("hop 1: rust fn target\n{EDGE}\ncomplete: true\n");
    assert_eq!(open.stdout, stdout.as_bytes());
    assert_eq!(closed.stdout, stdout.as_bytes());
    let stderr = String::from_utf8(open.stderr).unwrap();
    if denied {
        let walk_error = stderr
            .lines()
            .find(|line| line.starts_with("skim [debug]: walk error: \""))
            .unwrap_or_else(|| panic!("{stderr}"));
        assert!(
            walk_error.contains("unlistable") && walk_error.ends_with('"'),
            "{walk_error}"
        );
        assert!(stderr.contains("unreadable: 1 file left out"), "{stderr}");
    } else {
        eprintln!("skip permission-denied assertion: the test user can list a mode-000 directory");
        assert!(!stderr.contains("walk error"), "{stderr}");
    }
}

#[test]
fn tracked_hidden_and_key_named_code_files_are_listed() {
    let repo = SearchRepo::new();
    repo.write(".hidden.rs", CALL);
    repo.write("keys/private_key.py", "def caller():\n    target()\n");
    repo.write(".gitignore", "keys/\n");
    repo.git(&["add", "-f", ".hidden.rs", "keys/private_key.py"]);
    repo.write(".untracked.rs", CALL);
    let value = repo.graph(QUERY).json(0);
    assert_eq!(paths(&value), [".hidden.rs", "keys/private_key.py"]);
    assert_eq!(value["edges"][0]["text"], CALL.trim_end());
    assert_eq!(value["edges"][1]["text"], "    target()");
    assert_eq!(value["complete"], true);

    let page = repo.graph(PATH_QUERY).json(0);
    assert_eq!(page["chain"].as_array().unwrap().len(), 1);
    assert_eq!(page["chain"][0]["path"], ".hidden.rs");
    assert_eq!(page["chain"][0]["text"], CALL.trim_end());
    assert_eq!(page["other_chains"], 1);
    assert_eq!(page["complete"], true);

    let impact = repo.graph(&["impact", "target", "--json"]).json(0);
    assert_eq!(paths(&impact), [".hidden.rs", "keys/private_key.py"]);
    assert_eq!(impact["edges"][0]["text"], CALL.trim_end());
    assert_eq!(impact["edges"][1]["text"], "    target()");
    assert_eq!(impact["complete"], true);
    let help = repo.graph(&["--help"]);
    assert_eq!(help.code, 0);
    assert!(
        help.stdout.contains(
            "Skim includes tracked hidden and secret-bearing files. Their lines can print."
        )
    );
}

/// Programs that a dependency-graph command could start instead of reading files.
#[cfg(unix)]
const CYCLES_STUBS: &[&str] = &["git", "graph", "node", "npx", "python3", "madge"];

#[cfg(unix)]
#[test]
fn cycles_use_no_external_program_even_with_passthrough() {
    let repo = SearchRepo::new();
    repo.write("a.ts", CYCLE_A);
    repo.write("b.ts", CYCLE_B);
    repo.track_all();
    let bin = repo.home().join("stubs");
    checked_stubs(&bin, CYCLES_STUBS);
    for (pass, prefix, args) in [
        ("0", &[][..], CYCLES_TEXT),
        ("0", &[][..], CYCLES_JSON),
        ("1", &[][..], CYCLES_TEXT),
        ("1", &[][..], CYCLES_JSON),
        ("0", &["--passthrough"][..], CYCLES_TEXT),
        ("0", &["--passthrough"][..], CYCLES_JSON),
    ] {
        let run = finish(
            repo.skim()
                .env("PATH", common::stub_path(&bin))
                .env("GRAPH_PROBE_DIR", &bin)
                .env("SKIM_PASSTHROUGH", pass)
                .args(prefix)
                .arg("graph")
                .args(args),
        );
        assert_eq!(run.code, 0, "{pass} {prefix:?} {args:?}: {run:?}");
        assert_eq!(run.stderr, "", "{pass} {prefix:?} {args:?}");
        assert_cycles_found(args, &run);
        for name in CYCLES_STUBS {
            let marker = format!("{name}.ran");
            assert!(!bin.join(&marker).exists(), "{args:?} ran {marker}");
        }
    }
}

#[test]
fn cycles_escape_bidi_in_file_names_and_never_print_a_control_specifier() {
    let repo = SearchRepo::new();
    // `a.ts` names three files by specifier: `esc.ts` carries an ESC in its
    // name and can only be reached by a specifier that holds an ESC, which is
    // refused; the file with the bidi mark in its name has a valid specifier.
    let esc = "esc\u{1b}[2J";
    let bidi = "a\u{202e}z";
    repo.write(
        "a.ts",
        format!("import './b';\nimport './{esc}';\nimport './\u{202e}gone';\nimport './{bidi}';\n"),
    );
    repo.write("b.ts", CYCLE_B);
    repo.write(
        &format!("{esc}.ts"),
        "import './a';\nimport './a';\nimport './b';\nimport './bi';\nimport './a\u{202e}z';\n",
    );
    repo.write(&format!("{bidi}.ts"), "import './bi';\n");
    repo.write("bi.ts", format!("import './{bidi}';\n"));
    let quoted = r#""a\342\200\256z.ts""#;

    let run = repo.graph(CYCLES_TEXT);
    assert_eq!(
        run.stdout,
        format!(
            "group: 2 members, 2 edges; kinds: value; load_time: true\n  members: a.ts, b.ts\n  example: a.ts -> b.ts -> a.ts\n\
             group: 2 members, 2 edges; kinds: value; load_time: true\n  members: {quoted}, bi.ts\n  example: {quoted} -> bi.ts -> {quoted}\n\
             groups: 2; self-imports: 0\n\
             specifiers: 10 resolved, 1 unresolved, 1 refused, 0 dropped, 0 targets not parsed; out_of_scope: 0\n\
             complete: true\n"
        )
    );
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(run.stderr, "");

    let run = repo.graph(CYCLES_JSON);
    let value = run.json(0);
    assert_eq!(run.stderr, "");
    assert_eq!(value["groups"][0]["members"], json!(["a.ts", "b.ts"]));
    assert_eq!(value["groups"][1]["members"], json!([quoted, "bi.ts"]));
    assert_eq!(
        value["groups"][1]["pairs"][0],
        json!({"from": quoted, "to": "bi.ts", "kinds": ["value"]})
    );
    assert_eq!(value["groups"][1]["example"], json!([quoted, "bi.ts"]));
    assert_eq!(value["groups"][1]["path_lossy"], false);
    assert_eq!(value["counts"]["refused"], 1);
    assert_eq!(value["counts"]["unresolved"], 1);

    // The debug line names the file that has the most rows, quoted.
    let debug = repo
        .std_graph_command(CYCLES_TEXT)
        .env("SKIM_DEBUG", "1")
        .output()
        .unwrap();
    let debug = String::from_utf8(debug.stderr).unwrap();
    assert!(
        debug.contains(r#"specifier_rows_extracted_max_path="\"esc\\033[2J.ts\"""#),
        "{debug}"
    );
    for page in [&run.stdout, &debug] {
        assert!(!page.contains('\u{1b}'), "{page}");
        assert!(!page.contains('\u{202e}'), "{page}");
    }
}

#[test]
fn cycles_print_no_specifier_text_only_the_counts() {
    let repo = SearchRepo::new();
    let long = format!("./SENTINEL_{}", "L".repeat(260));
    repo.write(
        "a.ts",
        format!(
            "import './b';\nimport './no_SENTINEL_unresolved';\nimport '../SENTINEL_above_root';\n\
             import 'SENTINEL_bare';\nimport 'node:SENTINEL_colon';\nimport '/SENTINEL_absolute';\n\
             import './SENTINEL\ttab';\nimport '{long}';\n"
        ),
    );
    repo.write("b.ts", CYCLE_B);
    repo.write(
        "p.py",
        "import q\nimport SENTINEL_pymod\nfrom .SENTINEL_rel import y\n",
    );
    repo.write("q.py", "import p\n");
    let counts = "specifiers: 4 resolved, 5 unresolved, 3 refused, 1 dropped, 0 targets not parsed; out_of_scope: 0\n";
    let notice =
        "coverage: complete false; 1 long specifier dropped — use --root to narrow the graph";

    let text = repo.graph(CYCLES_TEXT);
    assert_eq!(text.code, 0, "{text:?}");
    assert!(text.stdout.contains(counts), "{text:?}");
    assert!(text.stdout.ends_with("complete: false\n"), "{text:?}");
    assert_eq!(text.stderr, format!("skim graph: {notice}\n"));
    let json = repo.graph(CYCLES_JSON);
    let value = json.json(0);
    assert_eq!(value["counts"]["resolved"], 4);
    assert_eq!(value["counts"]["unresolved"], 5);
    assert_eq!(value["counts"]["refused"], 3);
    assert_eq!(value["counts"]["dropped"], 1);
    assert_eq!(value["notices"], json!([notice]));
    let debug = repo
        .std_graph_command(CYCLES_TEXT)
        .env("SKIM_DEBUG", "1")
        .output()
        .unwrap();
    let debug = String::from_utf8(debug.stderr).unwrap();
    for page in [
        &text.stdout,
        &text.stderr,
        &json.stdout,
        &json.stderr,
        &debug,
    ] {
        assert!(!page.contains("SENTINEL"), "{page}");
    }
}
