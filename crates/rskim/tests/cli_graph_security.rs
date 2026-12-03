//! Trust-boundary contracts for `skim graph callers`.

mod common;

use std::fs;
use std::path::Path;

use common::search_repo::{Run, SearchRepo, finish};
use serde_json::{Value, json};

const CALL: &str = "fn caller() { target(); }\n";
const EDGE: &str = "ok.rs:1: [caller] (name_only) fn caller() { target(); }";
const QUERY: &[&str] = &["callers", "target", "--json"];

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
    let text = repo.graph(&["callers", "target", "--root", "src"]);
    assert_eq!(text.code, 2, "{text:?}");
    assert!(text.stdout.is_empty(), "{text:?}");
    let error = text
        .stderr
        .strip_prefix("skim graph: cannot read the repository")
        .unwrap();
    assert!(
        error.contains("HEAD") && !error.contains("skim search"),
        "{text:?}"
    );
    let run = repo.graph(&["callers", "target", "--root", "src", "--json"]);
    assert_eq!(
        run.json(2),
        json!({"error": text.stderr.trim_end().strip_prefix("skim graph: ").unwrap()})
    );
    assert_eq!(run.stderr, text.stderr);
}

#[cfg(unix)]
#[test]
fn a_tracked_path_with_an_external_parent_or_final_link_is_not_read() {
    use std::os::unix::fs::symlink;

    let repo = SearchRepo::new();
    repo.write("ok.rs", CALL);
    repo.write("parent/held.rs", CALL);
    repo.write("last.rs", CALL);
    repo.track_all();
    let outside = tempfile::tempdir().unwrap();
    fs::write(
        outside.path().join("held.rs"),
        "fn outside_name() { target(); }\n",
    )
    .unwrap();
    fs::remove_dir_all(repo.root().join("parent")).unwrap();
    fs::remove_file(repo.root().join("last.rs")).unwrap();
    symlink(outside.path(), repo.root().join("parent")).unwrap();
    symlink(outside.path().join("held.rs"), repo.root().join("last.rs")).unwrap();

    let run = repo.graph(QUERY);
    let value = run.json(0);
    assert_eq!(paths(&value), ["ok.rs"]);
    assert_eq!(value["left_out"]["outside_root"], 1);
    assert_eq!(value["left_out"]["symlink"], 1);
    assert_eq!(value["complete"], true);
    assert!(!run.stdout.contains("outside_name") && !run.stderr.contains("outside_name"));
    assert!(
        run.stderr.contains("outside_root: 1 files left out"),
        "{run:?}"
    );
    assert!(run.stderr.contains("symlink: 1 files left out"), "{run:?}");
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
    let output = common::run_bounded(repo.std_graph_command(QUERY));
    let run = Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    };
    let value = run.json(0);
    assert_eq!(paths(&value), ["ok.rs"]);
    assert_eq!(value["left_out"]["unreadable"], 1);
    assert_eq!(value["complete"], true);
    assert_eq!(
        run.stderr,
        "skim graph: coverage: complete true; unreadable: 1 files left out — use --root to narrow the graph\n"
    );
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
            "skim graph: graphing {} (the repository that holds the current folder)\n",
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
        "skim graph: refusing to graph / implicitly; pass --root /\n"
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
        "GIT_CEILING_DIRECTORIES has 65 entries; the graph reads the first 64 and drops 1. It does not go above {}/src to find a repository, so the tracked files that the walk skips (hidden and ignored files) are not included in the graph",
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
        "skim graph: coverage: complete true; 1 long callees and 0 long imports ignored — use --root to narrow the graph\n"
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
        "skim graph: coverage: complete false; hop 1: 0 names not expanded; 1 edges hidden (names 0, nodes 0, edges 0, long holders 1); 1 long callees and 0 long imports ignored — use --root to narrow the graph\n"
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
            "skim graph: graphing \"{}/we\\nird\\033[31m\" (the repository that holds the current folder)\n",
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

#[test]
fn user_arguments_cannot_add_lines_or_control_bytes_to_diagnostics() {
    let repo = SearchRepo::new();
    let control = "\n\u{1b}[2J\r\u{202e}\u{7f}";
    let flag = format!("--bad{control}");
    let run = repo.graph(&["callers", "target", "--json", &flag]);
    let error = r#"unknown flag "--bad\n\u{1b}[2J\r\u{202e}\u{7f}"; run skim graph --help"#;
    assert_eq!(run.json(2), json!({"error":error}));
    assert_eq!(run.stderr, format!("skim graph: {error}\n"));
    let name = format!("target{control}");
    let run = repo.graph(&["callers", &name]);
    assert_eq!(run.code, 2, "{run:?}");
    assert_eq!(run.stdout, "");
    assert_eq!(
        run.stderr,
        "skim graph: NAME must be a bare identifier of at most 256 bytes\n"
    );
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
#[test]
fn graph_uses_no_external_git_or_graph_even_with_passthrough() {
    let repo = SearchRepo::new();
    repo.write("ok.rs", CALL);
    repo.track_all();
    let bin = tempfile::tempdir().unwrap();
    for name in ["git", "graph"] {
        marker_stub(bin.path(), name);
        let marker = bin.path().join(format!("{name}.ran"));
        let check = std::process::Command::new(bin.path().join(name))
            .env("GRAPH_PROBE_DIR", bin.path())
            .current_dir(bin.path())
            .output()
            .unwrap();
        assert_eq!(check.status.code(), Some(77));
        assert_eq!(check.stdout, b"unexpected stub output\n");
        fs::remove_file(marker).unwrap();
    }
    for (pass, args) in [
        ("0", &["graph", "callers", "target"][..]),
        ("0", &["graph", "callers", "target", "--json"][..]),
        ("1", &["graph", "callers", "target"][..]),
        ("0", &["--passthrough", "graph", "callers", "target"][..]),
    ] {
        let run = finish(
            repo.skim()
                .env("PATH", common::stub_path(bin.path()))
                .env("GRAPH_PROBE_DIR", bin.path())
                .env("SKIM_PASSTHROUGH", pass)
                .args(args),
        );
        assert_eq!(run.code, 0, "{args:?}: {run:?}");
        if args.contains(&"--json") {
            assert_eq!(paths(&run.json(0)), ["ok.rs"]);
        } else {
            assert_eq!(
                run.lines(),
                ["hop 1: rust fn target", EDGE, "complete: true"]
            );
        }
        assert!(run.stderr.is_empty(), "{run:?}");
        for name in ["git.ran", "graph.ran"] {
            assert!(!bin.path().join(name).exists(), "{args:?} ran {name}");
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
    let rows = || {
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM token_savings", [], |row| {
                row.get::<_, usize>(0)
            })
            .unwrap()
    };
    let before_rows = rows();
    assert!(before_rows > 0, "the control run did not enable analytics");
    let snapshot = || [tree(repo.root()), tree(repo.home())];
    let before = snapshot();
    let run = finish(analytics().arg("graph").args(QUERY));
    assert_eq!(paths(&run.json(0)), ["ok.rs"]);
    assert_eq!(snapshot(), before);
    assert_eq!(rows(), before_rows);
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
        assert!(stderr.contains("unreadable: 1 files left out"), "{stderr}");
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
}
