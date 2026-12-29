//! Tests for the scan engine: exact counts, the parse budget and its order, the
//! bounds, deterministic quotas and the second read.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::path::Path;

use tempfile::TempDir;

use super::*;
use crate::cmd::search::matcher::{CaseMode, MatcherSpec, PatternKind};
use crate::cmd::search::render::{Format, Layout, MatchMode, QueryInfo, Rendered, Report, render};
use crate::cmd::search::roles::ROLE_LOOKUPS;
use crate::cmd::search::universe::list_universe;

// ============================================================================
// Helpers
// ============================================================================

struct Tree {
    _dir: TempDir,
    root: PathBuf,
}

impl Tree {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        Tree { _dir: dir, root }
    }

    fn write(&self, rel: &str, content: impl AsRef<[u8]>) {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

fn matcher(pattern: &str) -> Matcher {
    Matcher::new(MatcherSpec {
        pattern,
        kind: PatternKind::Literal,
        case: CaseMode::Sensitive,
        word: false,
    })
    .unwrap()
}

fn pattern(p: &str, identifier: bool) -> ScanQuery {
    ScanQuery {
        plan: QueryPlan::Pattern(Box::new(matcher(p))),
        words: Vec::new(),
        identifier,
    }
}

fn words(ws: &[&str]) -> ScanQuery {
    ScanQuery {
        plan: QueryPlan::Words(ws.iter().map(|w| matcher(w)).collect()),
        words: ws.iter().map(|w| (*w).to_owned()).collect(),
        identifier: false,
    }
}

fn config<'a>(
    root: &'a Path,
    query: &'a ScanQuery,
    limits: Limits,
    context: usize,
) -> ScanConfig<'a> {
    ScanConfig {
        root,
        query,
        limits,
        context,
        definition_mode: DefinitionMode::Ordinary,
    }
}

fn scan(tree: &Tree, query: &ScanQuery, limits: Limits, context: usize) -> ScanOutput {
    let listing = list_universe(&tree.root).unwrap();
    let config = config(&tree.root, query, limits, context);
    count(&config, listing).unwrap().label()
}

fn file<'a>(out: &'a ScanOutput, rel: &str) -> &'a FileScan {
    out.files
        .iter()
        .find(|f| f.path == Path::new(rel))
        .unwrap_or_else(|| panic!("no matched file {rel}: {:?}", out.files))
}

/// The text view of a finished scan of the literal `needle`, as the user sees it.
fn rendered(out: &ScanOutput, needle: &str, limits: Limits, context: usize) -> Rendered {
    let query = QueryInfo {
        text: needle.to_owned(),
        words: Vec::new(),
        mode: MatchMode::Literal,
        ignore_case: false,
    };
    let layout = Layout {
        context,
        limits,
        ..Layout::default()
    };
    render(
        &Report {
            query: &query,
            scan: out,
            layout,
            duration_ms: 0,
        },
        Format::Text,
    )
}

#[test]
fn the_name_link_defaults_match_the_named_bounds() {
    let limits = Limits::default();
    assert_eq!(
        (
            limits.max_called_names_per_file,
            limits.max_word_defs_per_file,
            limits.max_word_defs,
            limits.max_name_bytes,
            limits.max_called_shown
        ),
        (32, 64, 5_000, 256, 10)
    );
}

#[test]
fn the_word_view_stores_called_names_of_source_files_up_to_the_per_file_cap() {
    let tree = Tree::new();
    let source = "fn run() {\n readLock(); readLock();\n readLock();\n writeLock();\n closeLock(); closeLock();\n}\n";
    for path in [
        "src/a.rs",
        "tests/a.rs",
        "docs/a.rs",
        "README.md",
        "data.json",
    ] {
        tree.write(path, source);
    }
    let limits = Limits {
        max_called_names_per_file: 2,
        max_stored_lines: 0,
        ..Limits::default()
    };
    let out = scan(&tree, &words(&["lock", "read"]), limits, 0);
    let links = &file(&out, "src/a.rs").links;
    assert_eq!(
        links
            .called
            .iter()
            .map(|c| (c.name.as_str(), c.line))
            .collect::<Vec<_>>(),
        [("readLock", 2), ("writeLock", 4)]
    );
    assert_eq!(links.called_dropped, 1);
    assert!(out.caps.called_names);
    for path in ["tests/a.rs", "docs/a.rs", "README.md", "data.json"] {
        assert!(file(&out, path).links.called.is_empty(), "{path}");
    }
}

#[test]
fn repeated_calls_of_one_name_do_not_fill_the_callee_cap() {
    let tree = Tree::new();
    tree.write(
        "a.rs",
        format!(
            "fn run() {{\n{}writeLock();\n}}",
            "readLock();\n".repeat(40)
        ),
    );
    let out = scan(
        &tree,
        &words(&["lock", "read"]),
        Limits {
            max_called_names_per_file: 2,
            ..Limits::default()
        },
        0,
    );
    let links = &file(&out, "a.rs").links;
    assert_eq!(
        links
            .called
            .iter()
            .map(|c| (c.name.as_str(), c.line))
            .collect::<Vec<_>>(),
        [("readLock", 2), ("writeLock", 42)]
    );
    assert_eq!(links.called_dropped, 0);
    assert!(!out.caps.called_names);
}

#[test]
fn the_word_view_stores_callable_definitions_up_to_the_per_file_and_all_files_caps() {
    let tree = Tree::new();
    tree.write(
        "src/a.rs",
        "fn lockOne() {}\nfn lockTwo() {}\nfn lockThree() {}\n",
    );
    tree.write(
        "src/lock.rs",
        "fn lockFour() {}\nfn lockFive() {}\nfn lockSix() {}\n",
    );
    tree.write("tests/b.rs", "fn lockSeven() {}\n");
    let limits = Limits {
        max_word_defs_per_file: 2,
        max_word_defs: 3,
        max_stored_lines: 0,
        ..Limits::default()
    };
    let out = scan(&tree, &words(&["lock", "none"]), limits, 0);
    // The name tier parses src/lock.rs before the path-earlier src/a.rs.
    assert_eq!(
        file(&out, "src/lock.rs")
            .links
            .defs
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>(),
        ["lockFour", "lockFive"]
    );
    assert_eq!(file(&out, "src/lock.rs").links.defs_dropped, 1);
    assert_eq!(
        file(&out, "src/a.rs")
            .links
            .defs
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>(),
        ["lockOne"]
    );
    assert_eq!(file(&out, "src/a.rs").links.defs_dropped, 2);
    assert_eq!(file(&out, "tests/b.rs").links.defs_dropped, 1);
    assert!(out.caps.file_word_defs);
    assert!(out.caps.all_word_defs);
    let mut no_cuts = limits;
    no_cuts.max_word_defs_per_file = 3;
    no_cuts.max_word_defs = 7;
    let out = scan(&tree, &words(&["lock", "none"]), no_cuts, 0);
    assert_eq!(file(&out, "tests/b.rs").links.defs[0].name, "lockSeven");
    assert!(!out.caps.file_word_defs);
    assert!(!out.caps.all_word_defs);
}

#[test]
fn a_local_function_does_not_spend_the_word_definition_quota() {
    let tree = Tree::new();
    tree.write(
        "src/a.ts",
        "function outer() { const lockLocal = () => {}; }\nexport const lockPublic = () => {};\n",
    );
    let limits = Limits {
        max_word_defs_per_file: 1,
        ..Limits::default()
    };
    let out = scan(&tree, &words(&["lock", "none"]), limits, 0);
    let links = &file(&out, "src/a.ts").links;
    assert_eq!(links.defs.len(), 1);
    assert_eq!(links.defs[0].name, "lockPublic");
    assert_eq!(links.defs_dropped, 0);
    assert!(!out.caps.file_word_defs);
}

#[test]
fn a_name_above_the_name_cap_is_counted_and_not_stored() {
    let tree = Tree::new();
    let long = format!("lock_{}", "x".repeat(1995));
    tree.write(
        "a.ts",
        format!("function {long}() {{}}\n{long}();\nlockOk();\nfunction lockOk() {{}}\n"),
    );
    let out = scan(
        &tree,
        &words(&["lock", "none"]),
        Limits {
            max_called_names_per_file: 1,
            max_word_defs_per_file: 1,
            ..Limits::default()
        },
        0,
    );
    let links = &file(&out, "a.ts").links;
    assert_eq!(
        links
            .called
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["lockOk"]
    );
    assert_eq!(
        links
            .defs
            .iter()
            .map(|d| d.name.as_str())
            .collect::<Vec<_>>(),
        ["lockOk"]
    );
    assert_eq!(links.long_names, 2);
    assert_eq!((links.called_dropped, links.defs_dropped), (0, 0));
    assert!(out.caps.name_bytes);
}

#[test]
fn an_overlong_type_name_without_query_words_counts_toward_the_name_cap() {
    let tree = Tree::new();
    tree.write("a.rs", "// lock data\nstruct VeryLongType;\n");
    let limits = Limits {
        max_name_bytes: 8,
        ..Limits::default()
    };

    let out = scan(&tree, &words(&["lock", "data"]), limits, 0);

    assert_eq!(file(&out, "a.rs").links.long_names, 1);
    assert!(out.caps.name_bytes);
}

#[test]
fn the_name_links_add_no_parse_and_no_read() {
    let tree = Tree::new();
    tree.write("a.ts", "function lockRun() {}\nlockRun();\n");
    tree.write("b.rs", "fn lockRead() {}\n");
    let query = words(&["lock", "none"]);
    let on = scan(&tree, &query, Limits::default(), 0);
    let off = scan(&tree, &pattern("lock", false), Limits::default(), 0);
    assert!(!file(&on, "a.ts").links.called.is_empty());
    assert!(!file(&on, "b.rs").links.defs.is_empty());
    assert!(off.files.iter().all(|f| f.links == NameLinks::default()));
    assert_eq!(on.cost, off.cost);
    assert_eq!(on.parse, off.parse);
    assert_eq!(on.cost.files_read, 2);
    assert_eq!(on.cost.files_parsed, 2);
}

#[test]
fn a_pattern_query_stores_no_name_links() {
    let tree = Tree::new();
    tree.write("a.rs", "fn lockRun() {}\nfn run() { lockRun(); }\n");
    let mut query = pattern("lock", true);
    // Test the query-plan gate itself, not the usual empty word list.
    query.words = vec!["lock".to_owned()];
    let out = scan(&tree, &query, Limits::default(), 0);
    assert_eq!(file(&out, "a.rs").links, NameLinks::default());
    assert!(
        !out.caps.called_names
            && !out.caps.file_word_defs
            && !out.caps.all_word_defs
            && !out.caps.name_bytes
    );
}

#[test]
fn unlabelled_and_non_code_files_keep_no_name_links() {
    let tree = Tree::new();
    tree.write("a.rs", "fn lockRun() {}\nfn run() { lockRun(); }\n");
    for (path, source) in [
        ("b.md", "# lock\nreadLock() lockRun\n"),
        ("c.json", r#"{"lock":"readLock()"}"#),
        ("d.yaml", "lock: readLock()\n"),
        ("e.toml", "lock = \"readLock()\"\n"),
        ("f.txt", "lock readLock() lockRun\n"),
    ] {
        tree.write(path, source);
    }
    let out = scan(
        &tree,
        &words(&["lock", "read"]),
        Limits {
            parse_files: 0,
            ..Limits::default()
        },
        0,
    );
    assert!(file(&out, "a.rs").unlabelled.is_some());
    assert!(out.files.iter().all(|f| f.links == NameLinks::default()));
    let out = scan(&tree, &words(&["lock", "read"]), Limits::default(), 0);
    assert!(
        out.files
            .iter()
            .filter(|f| f.path != Path::new("a.rs"))
            .all(|f| f.links == NameLinks::default())
    );
}

#[test]
fn a_call_fits_only_with_the_right_shape_and_import_rule() {
    use CallShape::{Other, OwnMember, Plain};

    for (is_method, imports, expected) in [
        (false, 0, [true, false, false]),
        (false, 1, [false, false, false]),
        (false, 2, [false, false, false]),
        (true, 0, [false, true, false]),
        (true, 1, [false, true, false]),
        (true, 2, [false, true, false]),
    ] {
        for (shape, fits) in [Plain, OwnMember, Other].into_iter().zip(expected) {
            assert_eq!(
                call_fits_definition(shape, is_method, imports),
                fits,
                "{shape:?}, is_method={is_method}, imports={imports}"
            );
        }
    }
}

fn assignments(file: &FileScan) -> Vec<(u32, Option<u32>)> {
    file.records
        .iter()
        .filter(|r| r.role == Role::Call)
        .map(|r| (r.line, r.call_def))
        .collect()
}

#[test]
fn a_self_call_goes_to_the_one_method_and_a_plain_call_with_an_import_stays_not_split() {
    let tree = Tree::new();
    tree.write("a.rs", "use other::ping;\nimpl T {\n fn ping(&self) {}\n fn run(&self) {\n  self.ping();\n  self.ping();\n  self.ping();\n  self.ping();\n  ping();\n  ping();\n }\n}\n");
    let out = scan(&tree, &pattern("ping", true), Limits::default(), 0);
    let f = file(&out, "a.rs");
    assert_eq!(
        assignments(f),
        [
            (5, Some(3)),
            (6, Some(3)),
            (7, Some(3)),
            (8, Some(3)),
            (9, None),
            (10, None)
        ]
    );
    assert_eq!(f.assigned_calls, 4);
    tree.write(
        "a.rs",
        "fn ping() {}\nfn run() {\n ping();\n}\nuse other::ping;\n",
    );
    let out = scan(&tree, &pattern("ping", true), Limits::default(), 0);
    assert_eq!(assignments(file(&out, "a.rs")), [(3, None)]);
}

#[test]
fn a_typescript_this_call_goes_to_the_method_and_a_plain_call_stays_not_split() {
    let tree = Tree::new();
    tree.write(
        "a.ts",
        "class T {\n ping() {}\n run() {\n  this.ping();\n  ping();\n }\n}\n",
    );
    let out = scan(&tree, &pattern("ping", true), Limits::default(), 0);
    let f = file(&out, "a.ts");
    assert_eq!(assignments(f), [(4, Some(2)), (5, None)]);
    assert_eq!(f.assigned_calls, 1);
}

#[test]
fn a_javascript_this_call_goes_to_the_method_and_a_plain_call_stays_not_split() {
    let tree = Tree::new();
    tree.write(
        "a.js",
        "class T {\n ping() {}\n run() {\n  this.ping();\n  ping();\n }\n}\n",
    );
    let out = scan(&tree, &pattern("ping", true), Limits::default(), 0);
    let f = file(&out, "a.js");
    assert_eq!(assignments(f), [(4, Some(2)), (5, None)]);
    assert_eq!(f.assigned_calls, 1);
}

#[test]
fn a_python_self_call_goes_to_the_method_and_a_plain_call_stays_not_split() {
    let tree = Tree::new();
    tree.write(
        "a.py",
        "class T:\n def ping(self): pass\n def run(self):\n  self.ping()\n  ping()\n",
    );
    let out = scan(&tree, &pattern("ping", true), Limits::default(), 0);
    let f = file(&out, "a.py");
    assert_eq!(assignments(f), [(4, Some(2)), (5, None)]);
    assert_eq!(f.assigned_calls, 1);
}

#[test]
fn a_plain_call_goes_to_the_one_free_function_of_its_file() {
    let tree = Tree::new();
    for (path, source, line) in [
        ("a.rs", "fn\nping() {}\nfn run() { ping(); }\n", 2),
        ("a.ts", "const ping = () => 1;\nping();\n", 1),
        ("a.js", "function ping() {}\nping();\n", 1),
        (
            "global.ts",
            "declare global {\n  function ping(): void;\n}\nexport function run() {\n  ping();\n}\n",
            2,
        ),
        (
            "global_export.ts",
            "export {};\ndeclare global {\n  export function ping(): void;\n}\nping();\n",
            3,
        ),
        ("a.py", "def ping(): pass\nping()\n", 1),
        (
            "a.go",
            "package p\nfunc ping() {}\nfunc run() { ping() }\n",
            2,
        ),
    ] {
        tree.write(path, source);
        let out = scan(&tree, &pattern("ping", true), Limits::default(), 0);
        let f = file(&out, path);
        assert_eq!(f.assigned_calls, 1, "{path}");
        assert_eq!(assignments(f)[0].1, Some(line), "{path}");
    }
    let out = scan(&tree, &pattern("ping", false), Limits::default(), 0);
    assert!(
        out.files
            .iter()
            .all(|f| f.assigned_calls == 0 && f.records.iter().all(|r| r.call_def.is_none()))
    );
    let out = scan(&tree, &words(&["ping", "run"]), Limits::default(), 0);
    assert!(
        out.files
            .iter()
            .all(|f| f.assigned_calls == 0 && f.records.iter().all(|r| r.call_def.is_none()))
    );
}

#[test]
fn qualified_receiver_macro_generic_and_two_definition_calls_stay_not_split() {
    let tree = Tree::new();
    tree.write("a.rs", "fn ping() {}\nfn run() {\n Type::ping();\n other.ping();\n ping!();\n ping::<u8>();\n wrap!(ping());\n}\n");
    tree.write("b.rs", "fn ping() {}\nfn ping() {}\nfn run() { ping(); }\n");
    tree.write("c.rs", "fn ping() {} fn ping() {}\nfn run() { ping(); }\n");
    tree.write("d.rs", "type ping = u8;\nfn run() { ping(); }\n");
    let out = scan(&tree, &pattern("ping", true), Limits::default(), 0);
    assert!(out.files.iter().all(|f| f.roles.get(Role::Call) > 0
        && f.assigned_calls == 0
        && f.records.iter().all(|r| r.call_def.is_none())));
}

#[test]
fn a_call_in_another_case_under_ignore_case_is_not_assigned() {
    let tree = Tree::new();
    tree.write("a.rs", "fn ping() {}\nfn run() {\n PING();\n ping();\n}\n");
    let query = ScanQuery {
        plan: QueryPlan::Pattern(Box::new(
            Matcher::new(MatcherSpec {
                pattern: "ping",
                kind: PatternKind::Literal,
                case: CaseMode::Insensitive,
                word: false,
            })
            .unwrap(),
        )),
        words: Vec::new(),
        identifier: true,
    };
    let out = scan(&tree, &query, Limits::default(), 0);
    assert_eq!(assignments(file(&out, "a.rs")), [(3, None), (4, Some(1))]);
}

#[test]
fn the_assigned_count_is_exact_past_the_stored_line_cap() {
    let tree = Tree::new();
    tree.write(
        "a.rs",
        "fn ping() {}\nfn run() {\n ping(); ping();\n ping(); other.ping();\n ping();\n other.ping();\n}\n",
    );
    let out = scan(
        &tree,
        &pattern("ping", true),
        Limits {
            max_stored_lines: 2,
            ..Limits::default()
        },
        0,
    );
    let f = file(&out, "a.rs");
    assert_eq!(
        (f.records.len(), f.assigned_calls, f.roles.get(Role::Call)),
        (2, 2, 4)
    );
    assert_eq!(assignments(f), [(3, Some(1)), (4, None)]);
}

#[test]
fn an_unsupported_language_is_never_assigned() {
    let tree = Tree::new();
    tree.write(
        "a.java",
        "class T {\n void ping() {}\n void run() { ping(); }\n}\n",
    );
    let out = scan(&tree, &pattern("ping", true), Limits::default(), 0);
    let f = file(&out, "a.java");
    assert_eq!(f.roles.get(Role::Def), 1);
    assert_eq!(assignments(f), [(3, None)]);
    assert_eq!(f.assigned_calls, 0);
}

#[test]
fn a_line_with_a_second_call_of_another_shape_stays_not_split() {
    let tree = Tree::new();
    tree.write("a.rs", "impl T {\n fn ping(&self) {}\n fn run(&self) {\n  self.ping() == other.ping();\n  self.ping() == self.ping();\n }\n}\n");
    let out = scan(&tree, &pattern("ping", true), Limits::default(), 0);
    let f = file(&out, "a.rs");
    assert_eq!(assignments(f), [(4, None), (5, Some(2))]);
    assert_eq!(f.assigned_calls, 1);
}

#[test]
fn only_calls_inside_a_nested_functions_block_get_a_mark() {
    let tree = Tree::new();
    tree.write(
        "a.ts",
        "ping();\nfunction outer(a = ping()) {\n  const ping = () => {};\n  ping();\n}ping();\n",
    );
    tree.write("b.ts", "function ping() {}\n");
    let limits = Limits::default();
    let out = scan(&tree, &pattern("ping", true), limits, 0);

    assert_eq!(
        assignments(file(&out, "a.ts")),
        [(1, None), (2, None), (4, Some(3)), (5, None)]
    );
    let shown = rendered(&out, "ping", limits, 0);
    assert!(shown.stdout.contains(
        "note: 2 definitions of ping; call lines assigned to the one definition in their file: 1; \
         call lines not split by definition: 3\n"
    ));
}

#[test]
fn a_line_with_calls_inside_and_outside_the_block_gets_no_mark() {
    let tree = Tree::new();
    tree.write(
        "a.ts",
        "function run() {\n  function ping() {}\n  ping(); ping();\n  ping(); } ping();\n",
    );
    let out = scan(&tree, &pattern("ping", true), Limits::default(), 0);
    let f = file(&out, "a.ts");

    assert_eq!(assignments(f), [(3, Some(2)), (4, None)]);
    assert_eq!(f.assigned_calls, 1);
}

#[test]
fn an_import_stops_the_mark_even_inside_the_nested_functions_block() {
    let tree = Tree::new();
    tree.write(
        "a.ts",
        "function run() {\n  function ping() {}\n  ping();\n}\nimport { ping } from './other';\n",
    );
    let out = scan(&tree, &pattern("ping", true), Limits::default(), 0);
    let f = file(&out, "a.ts");

    assert_eq!(f.roles.get(Role::Import), 1);
    assert_eq!(assignments(f), [(3, None)]);
    assert_eq!(f.assigned_calls, 0);
}

#[test]
fn the_all_files_definition_cap_clears_an_assignment_it_cuts() {
    let tree = Tree::new();
    for path in ["a.rs", "b.rs"] {
        tree.write(path, "fn ping() {}\nfn run() { ping(); }\n");
    }
    let out = scan(
        &tree,
        &pattern("ping", true),
        Limits {
            max_def_sites: 1,
            ..Limits::default()
        },
        0,
    );
    assert_eq!(assignments(file(&out, "a.rs")), [(2, Some(1))]);
    assert_eq!(file(&out, "a.rs").assigned_calls, 1);
    assert!(file(&out, "b.rs").defs.is_empty());
    assert_eq!(assignments(file(&out, "b.rs")), [(2, None)]);
    assert_eq!(file(&out, "b.rs").assigned_calls, 0);
    let out = scan(
        &tree,
        &pattern("ping", true),
        Limits {
            max_def_sites_per_file: 0,
            ..Limits::default()
        },
        0,
    );
    assert!(out.files.iter().all(|f| f.defs.is_empty()
        && f.assigned_calls == 0
        && f.records.iter().all(|r| r.call_def.is_none())));
}

// ============================================================================
// Lines and clipping
// ============================================================================

#[test]
fn lines_split_on_newline_only_and_a_final_newline_starts_no_line() {
    let lines = |t| {
        numbered_lines(t)
            .map(|(n, s, l)| (n, s, l.to_string()))
            .collect::<Vec<_>>()
    };
    assert!(lines("").is_empty());
    assert_eq!(lines("a"), [(1, 0, "a".to_string())]);
    assert_eq!(lines("a\n"), [(1, 0, "a".to_string())]);
    assert_eq!(
        lines("a\n\nb\r\n"),
        [
            (1, 0, "a".to_string()),
            (2, 2, String::new()),
            (3, 3, "b\r".to_string())
        ]
    );
}

#[test]
fn a_long_line_is_clipped_at_a_character_boundary_with_the_hidden_byte_count() {
    let (text, hidden) = clip_line(&"x".repeat(1000), LINE_WIDTH_CAP);
    assert_eq!((text.len(), hidden), (300, 700));

    // A two-byte character straddles the cap: the cut moves back to its start.
    let line = format!("{}é{}", "x".repeat(299), "y".repeat(10));
    let (text, hidden) = clip_line(&line, LINE_WIDTH_CAP);
    assert_eq!(text.len(), 299);
    assert_eq!(hidden, 12);

    assert_eq!(
        clip_line("short\r", LINE_WIDTH_CAP),
        ("short".to_string(), 0)
    );
}

#[test]
fn the_scan_pool_has_four_threads_and_two_on_a_busy_machine() {
    for (available, load, expected) in [
        (10, None, 4),
        (10, Some(0.0), 4),
        (10, Some(9.99), 4),
        (10, Some(10.0), 2),
        (10, Some(49.0), 2),
        (10, Some(f64::NAN), 4),
        (3, Some(1.0), 3),
        (3, Some(3.0), 2),
        (1, Some(0.0), 1),
        (1, Some(8.0), 1),
        (0, None, 1),
    ] {
        assert_eq!(
            bounded_threads(available, load, None),
            expected,
            "{available} hardware threads, load {load:?}"
        );
    }
}

#[test]
fn the_scan_pool_takes_the_smallest_of_the_cap_the_machine_and_the_user_limit() {
    for (available, limit, expected) in [
        (10, "1", 1),
        (10, "3", 3),
        (2, "3", 2),
        (64, "16", 8),
        (0, "3", 1),
        (10, "8", 8),
    ] {
        for load in [None, Some(0.0), Some(99.0)] {
            assert_eq!(
                bounded_threads(available, load, Some(limit)),
                expected,
                "{available} hardware threads, load {load:?}, limit {limit:?}"
            );
        }
    }
    for not_set in ["0", "", "-1", "two"] {
        assert_eq!(bounded_threads(10, None, Some(not_set)), 4, "{not_set:?}");
        assert_eq!(
            bounded_threads(10, Some(10.0), Some(not_set)),
            2,
            "{not_set:?}"
        );
    }
}

// ============================================================================
// Phase A: exact counts
// ============================================================================

#[test]
fn every_matching_line_is_counted_and_every_file_is_accounted() {
    let tree = Tree::new();
    tree.write("a.rs", "needle one\nplain\nneedle two\nneedle three\n");
    tree.write("b.txt", "a needle\n");
    tree.write("none.txt", "nothing here\n");
    tree.write("bin.dat", b"needle\0needle");
    tree.write("latin.txt", b"needle caf\xe9\n");

    let out = scan(&tree, &pattern("needle", false), Limits::default(), 0);

    assert_eq!(out.files.len(), 2);
    assert_eq!(file(&out, "a.rs").lines, 3);
    assert_eq!(file(&out, "b.txt").lines, 1);
    assert_eq!(out.total_lines(), 4);
    assert_eq!(out.searched_files, 3, "a.rs, b.txt and none.txt");
    assert_eq!(out.left_out.get(LeftOut::Binary), 1);
    assert_eq!(out.left_out.get(LeftOut::NotUtf8), 1);
    assert_eq!(out.left_out.total(), 2);
    assert_eq!(out.cost.files_read, 3);
}

#[test]
fn a_word_query_counts_the_matching_lines_of_each_word_and_the_union() {
    let tree = Tree::new();
    tree.write("a.txt", "alpha\nbeta\nalpha beta\ngamma\nalpha\n");
    tree.write("b.txt", "beta only\n");

    let out = scan(
        &tree,
        &words(&["alpha", "beta", "delta"]),
        Limits::default(),
        0,
    );

    let a = file(&out, "a.txt");
    assert_eq!(a.word_lines, [3, 2, 0]);
    assert_eq!(a.lines, 4, "lines that hold any word");
    assert_eq!(file(&out, "b.txt").word_lines, [0, 1, 0]);
}

#[test]
fn a_counts_only_scan_has_counts_and_no_labels_or_lines() {
    let tree = Tree::new();
    tree.write("a.rs", "fn needle() {}\nneedle();\n");
    let query = pattern("needle", true);
    let listing = list_universe(&tree.root).unwrap();
    let config = config(&tree.root, &query, Limits::default(), 0);

    let out = count(&config, listing).unwrap().into_counts();

    let a = file(&out, "a.rs");
    assert_eq!(a.lines, 2);
    assert_eq!(a.roles.total(), 0);
    assert!(a.records.is_empty() && a.defs.is_empty());
    assert_eq!(out.cost.files_parsed, 0);
}

// ============================================================================
// Phase B: roles, records, holders
// ============================================================================

#[test]
fn the_definition_is_kept_apart_and_calls_carry_their_holder() {
    let tree = Tree::new();
    tree.write(
        "src/lib.rs",
        "pub fn launch() {}\n\nfn run() {\n    launch();\n}\n// launch\n",
    );

    let out = scan(&tree, &pattern("launch", true), Limits::default(), 0);

    let f = file(&out, "src/lib.rs");
    assert_eq!(f.unlabelled, None);
    assert_eq!(f.defs.len(), 1);
    assert_eq!(f.defs[0].line, 1);
    assert_eq!(f.defs[0].def_lines, Some((1, 1)));
    assert_eq!(f.defs[0].column, 8);
    let call = f.records.iter().find(|r| r.role == Role::Call).unwrap();
    assert_eq!(call.line, 4);
    assert_eq!(call.holder.as_ref().unwrap().name, "run");
    assert_eq!(f.roles.get(Role::Def), 1);
    assert_eq!(f.roles.get(Role::Call), 1);
    assert_eq!(f.roles.get(Role::Comment), 1);
    assert_eq!(f.roles.total(), f.lines);
}

#[test]
fn a_hit_in_a_longer_identifier_is_partial_in_an_identifier_query_only() {
    let tree = Tree::new();
    tree.write("a.rs", "fn launch_pool() {}\nlet x = launch;\n");

    let ident = scan(&tree, &pattern("launch", true), Limits::default(), 0);
    let f = file(&ident, "a.rs");
    assert_eq!(f.roles.get(Role::Partial), 1);
    assert_eq!(f.roles.get(Role::Ref), 1);

    let plain = scan(&tree, &pattern("launch", false), Limits::default(), 0);
    assert_eq!(file(&plain, "a.rs").roles.get(Role::Partial), 0);
}

#[test]
fn a_file_with_no_grammar_gives_text_and_costs_no_parse() {
    let tree = Tree::new();
    tree.write("notes.txt", "launch the worker\n");
    tree.write("Makefile", "launch:\n\techo launch\n");

    let out = scan(&tree, &pattern("launch", true), Limits::default(), 0);

    assert_eq!(file(&out, "notes.txt").roles.get(Role::Text), 1);
    assert_eq!(file(&out, "Makefile").roles.get(Role::Text), 2);
    assert_eq!(out.cost.files_parsed, 0);
    assert_eq!(out.parse.unlabelled_files, 0);
}

#[test]
fn a_tsx_file_is_parsed_with_the_tsx_grammar() {
    let tree = Tree::new();
    tree.write(
        "Page.tsx",
        "function Page() {\n  return <Card title=\"x\" />;\n}\nconst top = Card();\n",
    );

    let out = scan(&tree, &pattern("Card", true), Limits::default(), 0);

    let f = file(&out, "Page.tsx");
    assert_eq!(f.unlabelled, None);
    assert_eq!(f.roles.get(Role::Call), 1);
    assert_eq!(f.roles.get(Role::Ref), 1, "the JSX element");
}

// ============================================================================
// Bounds
// ============================================================================

#[test]
fn the_stored_line_cap_keeps_the_first_lines_and_counts_the_rest() {
    let tree = Tree::new();
    let body: String = (0..20).map(|i| format!("// needle {i}\n")).collect();
    tree.write("a.rs", &body);
    let limits = Limits {
        max_stored_lines: 5,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("needle", false), limits, 0);

    let f = file(&out, "a.rs");
    assert_eq!(f.lines, 20);
    assert_eq!(f.roles.get(Role::Comment), 20, "roles count every line");
    assert_eq!(
        f.records.iter().map(|r| r.line).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5]
    );
    assert_eq!(out.total_lines(), 20);
    assert_eq!(out.listed_lines(), 5);
}

#[test]
fn the_stored_line_quota_is_assigned_in_parse_order_across_files() {
    let tree = Tree::new();
    tree.write("src/a.rs", "needle\nneedle\nneedle\n");
    tree.write("docs/b.md", "needle\nneedle\nneedle\n");
    tree.write("tests/c.rs", "needle\nneedle\nneedle\n");
    let limits = Limits {
        max_stored_lines: 4,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("needle", false), limits, 0);

    // Parse order: source, then test, then docs.
    assert_eq!(file(&out, "src/a.rs").records.len(), 3);
    assert_eq!(file(&out, "tests/c.rs").records.len(), 1);
    assert_eq!(file(&out, "docs/b.md").records.len(), 0);
    assert_eq!(out.listed_lines(), 4);
    assert_eq!(out.total_lines(), 9);
}

#[test]
fn the_definition_cap_keeps_the_first_definitions_in_parse_order_and_counts_the_rest() {
    let tree = Tree::new();
    tree.write(
        "src/a.rs",
        "fn needle() {}\nfn needle() {}\nfn needle() {}\n",
    );
    tree.write("src/b.rs", "fn needle() {}\n");
    tree.write("src/c.rs", "fn needle() {}\n");
    let limits = Limits {
        max_def_sites: 3,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("needle", true), limits, 0);

    let defs = |rel: &str| {
        file(&out, rel)
            .defs
            .iter()
            .map(|r| r.line)
            .collect::<Vec<_>>()
    };
    assert_eq!(defs("src/a.rs"), [1, 2, 3]);
    assert_eq!(defs("src/b.rs"), Vec::<u32>::new());
    assert_eq!(defs("src/c.rs"), Vec::<u32>::new());
    for rel in ["src/a.rs", "src/b.rs", "src/c.rs"] {
        let expected = if rel == "src/a.rs" { 3 } else { 1 };
        assert_eq!(
            file(&out, rel).roles.get(Role::Def),
            expected,
            "roles count every definition line: {rel}"
        );
    }
    assert_eq!(out.total_lines(), 5);
}

#[test]
fn the_definition_cap_stops_inside_a_file_and_gives_the_same_result_twice() {
    let tree = Tree::new();
    tree.write(
        "src/a.rs",
        "fn needle() {}\nfn needle() {}\nfn needle() {}\n",
    );
    let limits = Limits {
        max_def_sites: 2,
        ..Limits::default()
    };

    let first = scan(&tree, &pattern("needle", true), limits, 0);
    let second = scan(&tree, &pattern("needle", true), limits, 0);

    let lines = |out: &ScanOutput| {
        file(out, "src/a.rs")
            .defs
            .iter()
            .map(|r| r.line)
            .collect::<Vec<_>>()
    };
    assert_eq!(lines(&first), [1, 2]);
    assert_eq!(lines(&first), lines(&second));
    assert_eq!(file(&first, "src/a.rs").roles.get(Role::Def), 3);
}

#[test]
fn two_scans_of_one_tree_give_equal_results_and_cost_counters() {
    let tree = Tree::new();
    for i in 0..30 {
        tree.write(
            &format!("src/m{i}.rs"),
            format!("fn needle{i}() {{}}\nfn run() {{ needle{i}(); needle(); }}\n"),
        );
    }
    let limits = Limits {
        max_stored_lines: 7,
        parse_files: 10,
        ..Limits::default()
    };

    let first = scan(&tree, &pattern("needle", true), limits, 0);
    let second = scan(&tree, &pattern("needle", true), limits, 0);

    assert_eq!(first, second);
    assert_eq!(first.cost, second.cost);
}

#[test]
fn a_file_over_the_per_file_parse_cap_is_unlabelled_with_its_lines_counted() {
    let tree = Tree::new();
    let big = format!("fn needle() {{}}\n{}", "// pad\n".repeat(200));
    tree.write("big.rs", &big);
    let limits = Limits {
        per_file_parse_cap: 1000,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("needle", false), limits, 0);

    let f = file(&out, "big.rs");
    assert_eq!(f.unlabelled, Some(Unlabelled::ParseCap));
    assert_eq!(f.roles.get(Role::Unlabelled), 1);
    assert_eq!(
        f.records.len(),
        1,
        "the line is still listed, as unlabelled"
    );
    assert_eq!(out.parse.unlabelled_files, 1);
    assert_eq!(out.parse.by_reason[&Unlabelled::ParseCap], 1);
    assert!(!out.parse.budget_hit, "the cap is not the budget");
    assert_eq!(out.cost.files_parsed, 0);
}

#[test]
fn a_matched_file_above_the_walk_node_cap_is_unlabelled_with_walk_cap() {
    let tree = Tree::new();
    // Three syntax nodes per statement: more than the 100,000 node cap.
    let source = format!("needle;\n{}", "x;\n".repeat(60_000));
    tree.write("wide.js", &source);

    let out = scan(&tree, &pattern("needle", true), Limits::default(), 0);

    let f = file(&out, "wide.js");
    assert_eq!(f.unlabelled, Some(Unlabelled::WalkCap));
    assert_eq!(f.roles.get(Role::Unlabelled), 1);
    assert_eq!(out.parse.unlabelled_files, 1);
}

#[test]
fn the_parse_budget_labels_files_in_parse_order_and_names_the_rest() {
    let tree = Tree::new();
    // Both match. The file with a declaration keyword before the match is
    // parsed first.
    tree.write("a_calls.rs", "fn run() {\n    target();\n}\n");
    tree.write("z_defines.rs", "fn target() {}\n");
    let limits = Limits {
        parse_files: 1,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("target", true), limits, 0);

    assert_eq!(file(&out, "z_defines.rs").unlabelled, None);
    assert_eq!(file(&out, "z_defines.rs").roles.get(Role::Def), 1);
    assert_eq!(
        file(&out, "a_calls.rs").unlabelled,
        Some(Unlabelled::Budget)
    );
    assert_eq!(file(&out, "a_calls.rs").roles.get(Role::Unlabelled), 1);
    assert!(out.parse.budget_hit);
    assert_eq!(out.parse.unlabelled_files, 1);
    assert_eq!(out.cost.files_parsed, 1);
}

#[test]
fn the_parse_byte_budget_skips_a_file_it_cannot_fit_and_keeps_a_smaller_one() {
    let tree = Tree::new();
    tree.write(
        "src/big.rs",
        format!("fn needle() {{}}\n{}", "// x\n".repeat(100)),
    );
    tree.write("src/small.rs", "fn needle() {}\n");
    let limits = Limits {
        parse_bytes: 200,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("needle", true), limits, 0);

    assert_eq!(
        file(&out, "src/big.rs").unlabelled,
        Some(Unlabelled::Budget)
    );
    assert_eq!(file(&out, "src/small.rs").unlabelled, None);
    assert!(out.parse.budget_hit);
}

#[test]
fn macro_block_extra_bytes_count_as_cost_but_not_as_budget() {
    let tree = Tree::new();
    let body = " fn needle() {} ";
    let wrapped = format!("wrap! {{{body}}}\n");
    let plain = "fn other() { needle(); }\n";
    tree.write("a.rs", &wrapped);
    tree.write("b.rs", plain);
    let limits = Limits {
        parse_bytes: wrapped.len() + plain.len(),
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("needle", true), limits, 0);
    assert!(!out.parse.budget_hit);
    assert_eq!(out.cost.files_parsed, 2);
    assert_eq!(
        out.cost.bytes_parsed,
        (2 * wrapped.len() + plain.len() + body.len()) as u64
    );
    assert_eq!(file(&out, "b.rs").roles.get(Role::Call), 1);
}

#[test]
fn macro_block_metadata_counts_files_and_keeps_the_innermost_origin() {
    let tree = Tree::new();
    tree.write("a.rs", "outer! {\n    fn other() {}\n    inner! { fn needle() {} }\n    bad! { needle => needle }\n    bad! { needle_extra => ignored }\n}\n");
    tree.write(
        "b.rs",
        "bad! { needle => nothing }\nbad! { needle => nothing }\n",
    );
    let out = scan(&tree, &pattern("needle", true), Limits::default(), 0);

    assert_eq!(
        (
            file(&out, "a.rs")
                .defs
                .first()
                .and_then(|def| def.def_macro.as_deref()),
            out.files
                .iter()
                .map(|f| f.macro_blocks_not_read)
                .collect::<Vec<_>>(),
        ),
        (Some("inner"), vec![1, 2]),
    );
}

#[test]
fn macro_block_records_and_definition_body_keep_original_source() {
    let tree = Tree::new();
    let source = "cfg_rt! { fn needle() {\r\n    std::hint::black_box(1);\r\n} }\r\n";
    tree.write("a.rs", source);
    let query = pattern("needle", true);
    let mut config = config(&tree.root, &query, Limits::default(), 0);
    config.definition_mode = DefinitionMode::Unique;
    let out = count(&config, list_universe(&tree.root).unwrap())
        .unwrap()
        .label();
    let file = file(&out, "a.rs");

    assert_eq!(
        file.defs.first().map(|r| r.text.as_str()),
        source.lines().next()
    );
    assert_eq!(
        file.def_body.as_ref().map(|b| b.text.as_str()),
        Some(source)
    );
}

// ============================================================================
// Caps reach the output: the scan names the cap that cut lines
// ============================================================================

#[test]
fn a_definition_in_the_first_file_does_not_hide_the_stored_line_cap_from_the_output() {
    let tree = Tree::new();
    // First in parse order (a declaration keyword before the match). Six
    // matching lines: one definition and five calls. All six hold quota.
    tree.write(
        "src/a.rs",
        "fn foo() {}\nfn run() {\n    foo();\n    foo();\n    foo();\n    foo();\n    foo();\n}\n",
    );
    tree.write(
        "src/b.rs",
        "fn other() {\n    foo();\n    foo();\n    foo();\n    foo();\n}\n",
    );
    let limits = Limits {
        max_stored_lines: 6,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("foo", true), limits, 0);

    assert_eq!(file(&out, "src/a.rs").defs.len(), 1);
    assert_eq!(file(&out, "src/a.rs").records.len(), 5);
    assert!(file(&out, "src/b.rs").records.is_empty());
    let shown = rendered(&out, "foo", limits, 0);
    assert!(
        shown
            .stdout
            .contains("note: 4 lines in 1 file are counted, not listed (stored-line cap 6)\n"),
        "{}",
        shown.stdout
    );
    assert_eq!(
        shown.stderr,
        ["[skim] lines elided beyond 6 of 10 — use -c or -l for every file, or narrow the pattern"]
    );
}

#[test]
fn a_definition_that_holds_a_quota_slot_does_not_make_the_stored_line_cap_a_cut() {
    let tree = Tree::new();
    // Two lines match: a definition and a call. The quota is 1, the call is
    // stored and the definition is kept apart: no line is cut.
    tree.write("src/a.rs", "fn foo() {}\nfn run() {\n    foo();\n}\n");
    let limits = Limits {
        max_stored_lines: 1,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("foo", true), limits, 0);

    assert_eq!(out.caps, CapsHit::default());
    let shown = rendered(&out, "foo", limits, 0);
    assert!(
        !shown.stdout.contains("counted, not listed"),
        "{}",
        shown.stdout
    );
    assert!(shown.stderr.is_empty(), "{:?}", shown.stderr);
}

#[test]
fn the_per_file_definition_cap_is_named_in_the_note_and_the_marker() {
    let tree = Tree::new();
    let body = format!(
        "{}fn run() {{\n    foo();\n}}\n",
        "fn foo() {}\n".repeat(150)
    );
    tree.write("src/a.rs", body);

    let out = scan(&tree, &pattern("foo", true), Limits::default(), 0);

    let f = file(&out, "src/a.rs");
    assert_eq!(f.defs.len(), 100, "the per-file cap keeps 100 definitions");
    assert_eq!(f.roles.get(Role::Def), 150, "roles count every definition");
    let shown = rendered(&out, "foo", Limits::default(), 0);
    assert!(
        shown.stdout.contains(
            "note: 50 lines in 1 file are counted, not listed (per-file definition cap 100)\n"
        ),
        "{}",
        shown.stdout
    );
    assert_eq!(
        shown.stderr,
        ["[skim] lines elided beyond 101 of 151 — \
             read the file with skim FILE --mode=signatures, or narrow the pattern"]
    );
}

#[test]
fn the_per_file_definition_cap_comes_from_the_limits() {
    let tree = Tree::new();
    tree.write("src/a.rs", "fn foo() {}\nfn foo() {}\nfn foo() {}\n");
    tree.write("src/b.rs", "fn foo() {}\n");
    let limits = Limits {
        max_def_sites_per_file: 2,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("foo", true), limits, 0);

    assert_eq!(file(&out, "src/a.rs").defs.len(), 2);
    assert_eq!(file(&out, "src/b.rs").defs.len(), 1);
    assert_eq!(
        out.caps,
        CapsHit {
            file_defs: true,
            ..CapsHit::default()
        }
    );
}

#[test]
fn the_per_file_quota_keeps_file_level_definitions_before_scoped_ones() {
    let tree = Tree::new();
    tree.write(
        "a.ts",
        "function first() {\n  function foo() {}\n}\n\
         function second() {\n  function foo() {}\n}\n\
         export function foo() {}\n",
    );
    let limits = Limits {
        max_def_sites_per_file: 2,
        ..Limits::default()
    };
    let out = scan(&tree, &pattern("foo", true), limits, 0);
    let f = file(&out, "a.ts");

    assert_eq!(f.roles.get(Role::Def), 3);
    let lines: Vec<_> = f.defs.iter().map(|record| record.line).collect();
    assert_eq!(lines, [2, 7]);
    let shown = rendered(&out, "foo", limits, 0);
    assert!(
        shown.stdout.contains(
            "note: 1 line in 1 file is counted, not listed (per-file definition cap 2)\n"
        ),
        "{}",
        shown.stdout
    );
}

#[test]
fn the_whole_result_definition_cap_is_recorded_where_it_cuts() {
    let tree = Tree::new();
    tree.write("src/a.rs", "fn foo() {}\nfn foo() {}\n");
    tree.write("src/b.rs", "fn foo() {}\n");
    let limits = Limits {
        max_def_sites: 2,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("foo", true), limits, 0);

    assert_eq!(
        out.caps,
        CapsHit {
            all_defs: true,
            ..CapsHit::default()
        }
    );
    let shown = rendered(&out, "foo", limits, 0);
    assert!(
        shown
            .stdout
            .contains("note: 1 line in 1 file is counted, not listed (definition cap 2)\n"),
        "{}",
        shown.stdout
    );
}

#[test]
fn definitions_exactly_at_the_whole_result_cap_record_no_cut() {
    let tree = Tree::new();
    tree.write("src/a.rs", "fn foo() {}\nfn foo() {}\n");
    let limits = Limits {
        max_def_sites: 2,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("foo", true), limits, 0);

    assert_eq!(out.caps, CapsHit::default());
}

#[test]
fn a_dense_file_does_not_take_the_context_budget_of_the_next_file() {
    let tree = Tree::new();
    // 40 records in a row: only the one line after them can be context.
    tree.write("a.txt", format!("{}pad\n", "foo\n".repeat(40)));
    // Three records ten lines apart: 12 context lines with -C 2.
    let gap = "pad\n".repeat(10);
    tree.write("b.txt", format!("{gap}foo\n{gap}foo\n{gap}foo\n{gap}"));
    let limits = Limits {
        max_context_lines: 20,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("foo", false), limits, 2);

    assert_eq!(file(&out, "a.txt").context.len(), 1);
    assert_eq!(file(&out, "b.txt").context.len(), 12);
    assert_eq!(out.context_hidden, 0);
    let shown = rendered(&out, "foo", limits, 2);
    assert!(
        !shown.stdout.contains("context cap"),
        "no note: {}",
        shown.stdout
    );
    assert!(shown.stderr.is_empty(), "{:?}", shown.stderr);
}

#[test]
fn the_context_budget_is_spent_in_parse_order_on_the_lines_each_file_needs() {
    let tree = Tree::new();
    // Parse order: the file with more matching lines first. Needs: 12 and 8.
    let gap = "pad\n".repeat(10);
    tree.write("a.txt", format!("{gap}foo\n{gap}foo\n{gap}foo\n{gap}"));
    tree.write("b.txt", format!("{gap}foo\n{gap}foo\n{gap}"));
    let limits = Limits {
        max_context_lines: 15,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("foo", false), limits, 2);

    assert_eq!(file(&out, "a.txt").context.len(), 12);
    assert_eq!(file(&out, "b.txt").context.len(), 3);
    assert_eq!(out.context_hidden, 8 - 3);
}

#[test]
fn the_context_budget_gives_equal_results_over_many_files_and_runs() {
    let tree = Tree::new();
    for i in 0..30 {
        tree.write(
            &format!("src/f{i:02}.txt"),
            format!("pad\nfoo\npad\npad\nfoo\npad\n{i}\n"),
        );
    }
    let limits = Limits {
        max_context_lines: 50,
        ..Limits::default()
    };

    let first = scan(&tree, &pattern("foo", false), limits, 1);
    let second = scan(&tree, &pattern("foo", false), limits, 1);

    assert_eq!(first, second);
    let kept: usize = first.files.iter().map(|f| f.context.len()).sum();
    assert_eq!(kept, 50);
    // Each file needs lines 1, 3, 4 and 6 as context.
    assert_eq!(first.context_hidden, 30 * 4 - 50);
}

// ============================================================================
// Definition text and the second read
// ============================================================================

fn count_definition<'a>(tree: &Tree, config: &'a ScanConfig<'a>) -> Counted<'a> {
    count(config, list_universe(&tree.root).unwrap()).unwrap()
}

#[test]
fn definition_text_keeps_the_exact_inclusive_lines() {
    let tree = Tree::new();
    let definition = "fn needle() {\r\n    let _ = \"Größe\";\r\n}";
    tree.write("a.rs", format!("// before\r\n{definition}"));
    let query = pattern("needle", true);
    let config = ScanConfig {
        definition_mode: DefinitionMode::Unique,
        ..config(&tree.root, &query, Limits::default(), 0)
    };

    let out = count_definition(&tree, &config).label();

    let body = file(&out, "a.rs").def_body.as_ref().unwrap();
    assert_eq!((body.text.as_str(), body.lines_hidden), (definition, 0));
}

#[test]
fn definition_text_reserves_a_marker_line_only_when_the_line_cap_cuts() {
    let tree = Tree::new();
    let query = pattern("needle", true);
    let config = ScanConfig {
        definition_mode: DefinitionMode::Unique,
        ..config(&tree.root, &query, Limits::default(), 0)
    };

    for (total, kept) in [(200, 200), (450, 199)] {
        let source = format!("fn needle() {{\n{}}}\n", "    step();\n".repeat(total - 2));
        tree.write("a.rs", &source);

        let out = count_definition(&tree, &config).label();

        let expected: String = source.split_inclusive('\n').take(kept).collect();
        let body = file(&out, "a.rs").def_body.as_ref().unwrap();
        assert_eq!(
            (body.text.as_str(), body.lines_hidden),
            (expected.as_str(), total - kept)
        );
    }
}

#[test]
fn definition_text_keeps_the_exact_byte_cap_but_drops_a_line_one_byte_over() {
    let tree = Tree::new();
    let exact = "fn needle() {}\r\n";
    let limits = Limits {
        def_text_max_bytes: exact.len(),
        ..Limits::default()
    };
    let query = pattern("needle", true);
    let config = ScanConfig {
        definition_mode: DefinitionMode::Unique,
        ..config(&tree.root, &query, limits, 0)
    };

    for (source, expected, hidden) in [(exact, exact, 0), ("fn needle() { }\r\n", "", 1)] {
        tree.write("a.rs", source);

        let out = count_definition(&tree, &config).label();

        let body = file(&out, "a.rs").def_body.as_ref().unwrap();
        assert_eq!(
            (body.text.as_bytes(), body.lines_hidden),
            (expected.as_bytes(), hidden)
        );
    }
}

#[test]
fn definition_text_keeps_no_partial_line_when_the_first_line_exceeds_the_byte_cap() {
    let tree = Tree::new();
    let source = format!("fn needle() {{ /* {} */ }}\n", "é".repeat(15_000));
    tree.write("a.rs", &source);
    let query = pattern("needle", true);
    let config = ScanConfig {
        definition_mode: DefinitionMode::Unique,
        ..config(&tree.root, &query, Limits::default(), 0)
    };

    let out = count_definition(&tree, &config).label();

    let body = file(&out, "a.rs").def_body.as_ref().unwrap();
    assert_eq!((body.text.as_str(), body.lines_hidden), ("", 1));
}

#[test]
fn definition_text_requires_one_exact_role_and_one_retained_site() {
    let tree = Tree::new();
    tree.write("a.rs", "fn needle() {}\nfn needle() {}\n");
    tree.write("b.rs", "fn needle() {}\n");
    let query = pattern("needle", true);
    let limits = Limits {
        max_def_sites_per_file: 1,
        max_def_sites: 1,
        ..Limits::default()
    };
    let config = ScanConfig {
        definition_mode: DefinitionMode::Unique,
        ..config(&tree.root, &query, limits, 0)
    };

    let out = count_definition(&tree, &config).label();

    let multiple = file(&out, "a.rs");
    assert_eq!(multiple.roles.get(Role::Def), 2);
    assert_eq!(multiple.defs.len(), 1);
    assert!(multiple.def_body.is_none());
    let cut = file(&out, "b.rs");
    assert_eq!(cut.roles.get(Role::Def), 1);
    assert!(cut.defs.is_empty());
    assert!(cut.def_body.is_none());
}

#[test]
fn definition_text_rejects_two_declarations_on_one_line() {
    let tree = Tree::new();
    tree.write("probe.js", "class A { view() {} } class B { view() {} }\n");
    let query = pattern("view", true);
    let config = ScanConfig {
        definition_mode: DefinitionMode::Unique,
        ..config(&tree.root, &query, Limits::default(), 0)
    };

    let out = count_definition(&tree, &config).label();
    let probe = file(&out, "probe.js");

    assert_eq!(probe.roles.get(Role::Def), 1);
    assert_eq!(probe.defs.len(), 1);
    assert!(probe.def_body.is_none(), "two declarations share the line");
    assert_eq!(probe.def_declarations, 2);
}

#[test]
fn definition_text_ignores_longer_declaration_names() {
    let tree = Tree::new();
    tree.write("a.rs", "fn lookup() {}\nfn lookup_extra() {}\n");
    let query = pattern("lookup", true);
    let config = ScanConfig {
        definition_mode: DefinitionMode::Unique,
        ..config(&tree.root, &query, Limits::default(), 0)
    };

    let out = count_definition(&tree, &config).label();

    assert_eq!(file(&out, "a.rs").def_declarations, 1);
    let report = Report {
        query: &QueryInfo {
            text: "lookup".into(),
            words: Vec::new(),
            mode: MatchMode::Literal,
            ignore_case: false,
        },
        scan: &out,
        layout: Layout {
            def: true,
            ..Layout::default()
        },
        duration_ms: 0,
    };
    let text = render(&report, Format::Text);
    assert!(
        text.stdout.starts_with("def a.rs:1-1:\nfn lookup() {}\n"),
        "stdout: {}",
        text.stdout
    );
}

#[test]
fn definition_text_is_absent_without_the_flag_even_if_a_site_is_retained() {
    let tree = Tree::new();
    tree.write("a.rs", "fn needle() {}\n");
    tree.write("b.rs", "fn needle() { step(); }\n");

    let out = scan(&tree, &pattern("needle", true), Limits::default(), 0);

    assert_eq!(out.files.len(), 2);
    for file in out.files {
        assert_eq!(file.defs.len(), 1);
        assert!(file.def_body.is_none());
    }
}

#[test]
fn definition_text_uses_the_verified_read_and_refuses_changed_files() {
    let tree = Tree::new();
    let original = "fn needle() { one(); }\n";
    let replacement = "fn needle() { two(); }\n";
    tree.write("a.rs", original);
    tree.write("b.rs", original);
    let query = pattern("needle", true);
    let limits = Limits::default();
    let config = ScanConfig {
        definition_mode: DefinitionMode::Unique,
        ..config(&tree.root, &query, limits, 0)
    };
    let counted = count_definition(&tree, &config);
    tree.write("a.rs", replacement);

    let out = counted.label_with_read(|containment, candidate| {
        let read = containment.read(candidate);
        // A later read of b.rs would see the replacement, not the verified buffer.
        if candidate.rel == Path::new("b.rs") {
            tree.write("b.rs", replacement);
        }
        read
    });

    let changed = file(&out, "a.rs");
    assert_eq!(changed.unlabelled, Some(Unlabelled::Changed));
    assert!(changed.def_body.is_none());
    assert!(
        rendered(&out, "needle", limits, 0)
            .stdout
            .contains("changed during the search")
    );
    assert_eq!(file(&out, "b.rs").def_body.as_ref().unwrap().text, original);
}

#[test]
fn a_file_that_changes_between_the_reads_is_counted_as_changed_and_not_listed() {
    let tree = Tree::new();
    tree.write("a.rs", "fn needle() {}\nneedle();\n");
    tree.write("b.rs", "fn needle() {}\n");
    let query = pattern("needle", true);
    let listing = list_universe(&tree.root).unwrap();
    let config = config(&tree.root, &query, Limits::default(), 0);

    let counted = count(&config, listing).unwrap();
    // The change happens between phase A and phase B.
    tree.write("a.rs", "fn something_else() {}\n// and more text\n");
    let out = counted.label();

    let a = file(&out, "a.rs");
    assert_eq!(a.unlabelled, Some(Unlabelled::Changed));
    assert_eq!(a.lines, 2, "the count of phase A stands");
    assert_eq!(a.roles.get(Role::Unlabelled), 2);
    assert!(a.records.is_empty() && a.defs.is_empty());
    assert_eq!(file(&out, "b.rs").unlabelled, None);
    // The totals still add up: every matching line is listed or counted.
    assert_eq!(out.total_lines(), 3);
    assert_eq!(out.listed_lines(), 1);
    assert_eq!(out.parse.by_reason[&Unlabelled::Changed], 1);
}

#[test]
fn a_file_that_changes_to_the_same_length_is_counted_as_changed() {
    let tree = Tree::new();
    tree.write("a.rs", "fn needle() {}\nneedle();\n");
    let query = pattern("needle", true);
    let listing = list_universe(&tree.root).unwrap();
    let config = config(&tree.root, &query, Limits::default(), 0);

    let counted = count(&config, listing).unwrap();
    // One letter moves: the text has the same length and no longer matches.
    tree.write("a.rs", "fn needle() {}\nneedel();\n");
    let out = counted.label();

    let a = file(&out, "a.rs");
    assert_eq!(a.unlabelled, Some(Unlabelled::Changed));
    assert_eq!(a.lines, 2);
    assert!(a.records.is_empty() && a.defs.is_empty());
}

#[test]
fn a_file_that_is_deleted_between_the_reads_is_counted_as_changed() {
    let tree = Tree::new();
    tree.write("a.rs", "fn needle() {}\n");
    let query = pattern("needle", true);
    let listing = list_universe(&tree.root).unwrap();
    let config = config(&tree.root, &query, Limits::default(), 0);

    let counted = count(&config, listing).unwrap();
    fs::remove_file(tree.root.join("a.rs")).unwrap();
    let out = counted.label();

    assert_eq!(file(&out, "a.rs").unlabelled, Some(Unlabelled::Changed));
    assert_eq!(out.total_lines(), 1);
}

// ============================================================================
// Word view: the best lines
// ============================================================================

#[test]
fn the_word_view_keeps_the_best_declaration_over_earlier_stronger_lines() {
    let tree = Tree::new();
    tree.write(
        "a.rs",
        "// fetch data lock\n// fetch data lock\nfn fetch_data() {}\n// fetch data lock\n",
    );

    let query = words(&["fetch", "data", "lock"]);
    let out = scan(&tree, &query, Limits::default(), 0);
    let file = file(&out, "a.rs");
    assert_eq!(
        file.records.iter().map(|r| r.line).collect::<Vec<_>>(),
        [1, 3]
    );
    assert_eq!(file.lines, 4);
}

#[test]
fn the_word_view_shows_the_best_markdown_heading_without_pinning_its_line() {
    let tree = Tree::new();
    tree.write("a.md", "fetch data lock\n".repeat(4));
    tree.write(
        "b.md",
        "fetch data lock\n\nfetch data lock\n\n# fetch data lock\n",
    );
    let query = words(&["fetch", "data", "lock"]);
    let out = scan(&tree, &query, Limits::default(), 0);
    let markdown = file(&out, "b.md");
    let best = markdown.best_declaration.as_ref().expect("best heading");
    assert_eq!(best.site.name, "fetch data lock");
    assert_eq!(markdown.rank_name_words, 0);
    assert!(best.doc_words.is_empty());
    assert_eq!(
        markdown.records.iter().map(|r| r.line).collect::<Vec<_>>(),
        [1, 3]
    );

    let output = render(
        &Report {
            query: &QueryInfo {
                text: "fetch data lock".to_owned(),
                words: query.words,
                mode: MatchMode::Words,
                ignore_case: false,
            },
            scan: &out,
            layout: Layout::default(),
            duration_ms: 0,
        },
        Format::Json,
    );
    let value: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    assert_eq!(value["files"][0]["path"], "a.md");
    assert_eq!(value["files"][1]["path"], "b.md");
}

#[test]
fn a_markdown_section_cut_counts_the_file_but_keeps_its_labels() {
    let tree = Tree::new();
    let headings = "# Part\n".repeat(10_000);
    tree.write("a.md", format!("{headings}\nfetch data\n"));
    tree.write("b.md", format!("{headings}# Extra\n\nfetch data\n"));

    for query in [pattern("fetch", true), words(&["fetch", "data"])] {
        let out = scan(&tree, &query, Limits::default(), 0);
        assert!(!file(&out, "a.md").markdown_sections_not_shown);
        assert!(file(&out, "b.md").markdown_sections_not_shown);
        assert_eq!(out.parse.unlabelled_files, 0);
        assert_eq!(
            file(&out, "a.md").records[0].holder.as_ref().unwrap().name,
            "Part"
        );
        let hit = &file(&out, "b.md").records[0];
        assert_eq!(hit.role, Role::Text);
        assert!(hit.holder.is_none());
    }
}

#[test]
fn the_word_view_budget_keeps_a_two_word_code_body_beside_a_three_word_heading() {
    let tree = Tree::new();
    tree.write("a.rs", "fn fetch_data() {}\n");
    tree.write("guide.md", "# fetch data lock\n\nMarkdown body.\n");
    let query = words(&["fetch", "data", "lock"]);
    let config = ScanConfig {
        definition_mode: DefinitionMode::Budgeted,
        ..config(&tree.root, &query, Limits::default(), 0)
    };
    let out = count(&config, list_universe(&tree.root).unwrap())
        .unwrap()
        .label();
    let store = &out.budget_definitions;
    assert_eq!(store.weaker_sites, 0);
    assert_eq!(store.sites.len(), 1);
    assert_eq!(store.sites[0].name, "fetch_data");
    assert!(store.sites[0].body.is_ok());
    let heading = file(&out, "guide.md")
        .best_declaration
        .as_ref()
        .expect("best heading beside the body");
    assert_eq!(heading.site.name, "fetch data lock");
}

#[test]
fn the_word_view_needs_a_verified_code_parse_for_its_best_declaration() {
    let tree = Tree::new();
    let source = "fn fetch_data() {}\n";
    tree.write("a.rs", source);
    tree.write("b.txt", source);
    let query = words(&["fetch", "data"]);

    let out = scan(&tree, &query, Limits::default(), 0);
    let best = file(&out, "a.rs").best_declaration.as_ref().unwrap();
    assert_eq!(
        (best.site.name.as_str(), file(&out, "a.rs").rank_name_words),
        ("fetch_data", 2)
    );
    assert!(file(&out, "b.txt").best_declaration.is_none());

    let limits = Limits {
        parse_files: 0,
        ..Limits::default()
    };
    let out = scan(&tree, &query, limits, 0);
    assert_eq!(file(&out, "a.rs").unlabelled, Some(Unlabelled::Budget));
    assert!(file(&out, "a.rs").best_declaration.is_none());

    let config = config(&tree.root, &query, Limits::default(), 0);
    let counted = count(&config, list_universe(&tree.root).unwrap()).unwrap();
    tree.write("a.rs", "fn data_fetch() {}\n");
    let out = counted.label();
    let changed = file(&out, "a.rs");
    assert_eq!(changed.unlabelled, Some(Unlabelled::Changed));
    assert!(changed.best_declaration.is_none());
}

#[test]
fn the_word_view_keeps_the_best_exact_definition_within_definition_caps() {
    let tree = Tree::new();
    tree.write("a.rs", "fn dummy() {}\nfn fetch_data() {}\n");
    let query = words(&["dummy", "fetch", "data", "fetch_data"]);
    for (per_file, all) in [(1, 2), (2, 1)] {
        let limits = Limits {
            max_def_sites_per_file: per_file,
            max_def_sites: all,
            ..Limits::default()
        };
        let out = scan(&tree, &query, limits, 0);
        let file = file(&out, "a.rs");
        assert_eq!(file.defs.iter().map(|r| r.line).collect::<Vec<_>>(), [2]);
        assert_eq!(file.roles.get(Role::Def), 2);
    }
}

#[test]
fn the_word_view_keeps_no_definition_sites_after_the_global_cap() {
    let tree = Tree::new();
    for path in ["a.rs", "b.rs"] {
        tree.write(path, "fn fetch_data() {}\n");
    }
    let limits = Limits {
        max_def_sites: 1,
        ..Limits::default()
    };

    let out = scan(&tree, &words(&["fetch", "data", "fetch_data"]), limits, 0);

    assert_eq!(file(&out, "a.rs").defs.len(), 1);
    assert!(file(&out, "b.rs").defs.is_empty());
    assert!(file(&out, "b.rs").best_declaration.is_some());
    assert!(out.caps.all_defs);
}

#[test]
fn a_pinned_definition_replaces_a_scoped_definition_before_a_file_level_one() {
    let tree = Tree::new();
    tree.write(
        "a.ts",
        "function run() { const dummy = () => 1; }\nfunction other() {}\nfunction fetchData() {}\n",
    );
    let query = words(&["dummy", "other", "fetch", "data", "fetchData"]);
    let limits = Limits {
        max_def_sites_per_file: 2,
        ..Limits::default()
    };

    let out = scan(&tree, &query, limits, 0);

    let file = file(&out, "a.ts");
    assert_eq!(file.roles.get(Role::Def), 3);
    assert_eq!(file.defs.iter().map(|r| r.line).collect::<Vec<_>>(), [2, 3]);
}

#[test]
fn a_pinned_scoped_definition_stays_when_a_file_level_definition_follows() {
    let tree = Tree::new();
    tree.write(
        "a.ts",
        "function run() { const fetchData = () => 1; }\nfunction dummy() {}\n",
    );
    let query = words(&["dummy", "fetch", "data", "fetchData"]);
    let limits = Limits {
        max_def_sites_per_file: 1,
        ..Limits::default()
    };

    let out = scan(&tree, &query, limits, 0);

    let file = file(&out, "a.ts");
    assert_eq!(file.roles.get(Role::Def), 2);
    assert_eq!(file.defs.iter().map(|r| r.line).collect::<Vec<_>>(), [1]);
}

#[test]
fn the_word_view_keeps_the_lines_with_the_most_distinct_words_then_the_earliest() {
    let tree = Tree::new();
    tree.write(
        "a.txt",
        "alpha\nalpha beta\nbeta\nalpha beta gamma\nalpha beta\n",
    );

    let out = scan(
        &tree,
        &words(&["alpha", "beta", "gamma"]),
        Limits::default(),
        0,
    );

    let f = file(&out, "a.txt");
    assert_eq!(
        f.records
            .iter()
            .map(|r| (r.line, r.distinct_words))
            .collect::<Vec<_>>(),
        [(2, 2), (4, 3)],
        "line 4 holds three words; line 2 is the earliest with two"
    );
    assert_eq!(f.lines, 5);
}

#[test]
fn a_better_line_pushes_out_the_latest_of_the_equal_worst_lines() {
    let tree = Tree::new();
    tree.write("a.txt", "alpha\nalpha\nalpha beta\n");

    let out = scan(&tree, &words(&["alpha", "beta"]), Limits::default(), 0);

    let f = file(&out, "a.txt");
    assert_eq!(
        f.records.iter().map(|r| r.line).collect::<Vec<_>>(),
        [1, 3],
        "of the two one-word lines, the earlier stays"
    );
}

#[test]
fn the_word_view_stores_two_lines_per_file_in_rank_order_up_to_the_cap() {
    let tree = Tree::new();
    tree.write("src/a.rs", "alpha beta\nalpha\nbeta\n");
    tree.write("docs/b.md", "alpha beta\nalpha\nbeta\n");
    let limits = Limits {
        max_stored_lines: 3,
        ..Limits::default()
    };

    let out = scan(&tree, &words(&["alpha", "beta"]), limits, 0);

    assert_eq!(file(&out, "src/a.rs").records.len(), 2);
    assert_eq!(file(&out, "docs/b.md").records.len(), 1);
}

#[test]
fn the_word_view_parses_with_the_name_tier_but_lists_with_the_definition_tier() {
    use crate::cmd::search::args::{SearchAction, parse_flags};
    use crate::cmd::search::build_query;

    let tree = Tree::new();
    tree.write("a.rs", "// alpha beta\n// alpha beta\nfn alpha_beta() {}\n");
    tree.write("z_alpha.rs", "// alpha beta\n");
    tree.write("docs/beta.md", "alpha beta\n".repeat(5));
    tree.write("beta.rs", "// unrelated\n");
    let SearchAction::Query(flags) = parse_flags(&["alpha beta".into()]).unwrap() else {
        panic!("expected a word query");
    };
    let (query, info) = build_query(&flags).unwrap();
    let limits = Limits {
        parse_files: 1,
        max_stored_lines: 2,
        new_places: 0,
        ..Limits::default()
    };
    let config = config(&tree.root, &query, limits, 0);
    let counted = count(&config, list_universe(&tree.root).unwrap()).unwrap();
    let (jobs, _) = plan_jobs(&counted);
    let parse_order: Vec<_> = jobs
        .iter()
        .map(|job| {
            counted.candidates[counted.matched[job.matched].candidate]
                .rel
                .clone()
        })
        .collect();
    assert_eq!(
        parse_order,
        ["z_alpha.rs", "a.rs", "docs/beta.md"].map(PathBuf::from)
    );

    let out = counted.label();
    assert_eq!(out.searched_files, 4);
    assert_eq!(out.files.len(), 3, "a name alone admits no file");
    assert_eq!(file(&out, "z_alpha.rs").unlabelled, None);
    assert_eq!(file(&out, "a.rs").unlabelled, Some(Unlabelled::Budget));
    assert_eq!(file(&out, "z_alpha.rs").word_lines, [1, 1]);
    assert_eq!(file(&out, "a.rs").word_lines, [3, 3]);
    assert_eq!(file(&out, "z_alpha.rs").records.len(), 1);
    assert_eq!(file(&out, "a.rs").records.len(), 1);
    assert!(file(&out, "docs/beta.md").records.is_empty());
    let list_order = |out: &ScanOutput, limits| {
        let output = render(
            &Report {
                query: &info,
                scan: out,
                layout: Layout {
                    limits,
                    ..Layout::default()
                },
                duration_ms: 0,
            },
            Format::Json,
        );
        let value: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
        assert_eq!(value["files_with_all_words"], 3);
        value["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| PathBuf::from(file["path"].as_str().unwrap()))
            .collect::<Vec<_>>()
    };
    assert_eq!(list_order(&out, limits), parse_order);

    let limits = Limits {
        parse_files: 2,
        ..limits
    };
    let out = scan(&tree, &query, limits, 0);
    assert_eq!(
        list_order(&out, limits),
        ["a.rs", "z_alpha.rs", "docs/beta.md"].map(PathBuf::from)
    );
}

// ============================================================================
// Context
// ============================================================================

#[test]
fn context_lines_surround_stored_records_and_merge_where_they_touch() {
    let tree = Tree::new();
    tree.write("a.txt", "l1\nl2\nneedle\nl4\nl5\nl6\nneedle\nl8\n");

    let out = scan(&tree, &pattern("needle", false), Limits::default(), 1);

    let f = file(&out, "a.txt");
    assert_eq!(
        f.context.iter().map(|c| c.line).collect::<Vec<_>>(),
        [2, 4, 6, 8]
    );
    assert_eq!(f.text_of(3), Some(("needle", 0)));
    assert_eq!(f.text_of(2), Some(("l2", 0)));
    assert_eq!(f.text_of(5), None);
    assert_eq!(out.context_hidden, 0);
}

#[test]
fn a_context_line_that_is_a_record_is_not_repeated_as_context() {
    let tree = Tree::new();
    tree.write("a.txt", "needle\nneedle\nl3\n");

    let out = scan(&tree, &pattern("needle", false), Limits::default(), 1);

    let f = file(&out, "a.txt");
    assert_eq!(f.context.iter().map(|c| c.line).collect::<Vec<_>>(), [3]);
}

#[test]
fn context_stops_at_the_cap_and_counts_the_hidden_lines() {
    let tree = Tree::new();
    let mut body = String::new();
    for _ in 0..10 {
        body.push_str("needle\n");
        body.push_str(&"pad\n".repeat(50));
    }
    tree.write("a.txt", &body);
    let limits = Limits {
        max_context_lines: 30,
        ..Limits::default()
    };

    let out = scan(&tree, &pattern("needle", false), limits, 5);

    let f = file(&out, "a.txt");
    assert_eq!(f.context.len(), 30, "context stops at the cap");
    // 10 records, each with up to 5 lines above and 5 below, clipped at the
    // file start: 9 * 10 + 5 = 95 wanted lines.
    assert_eq!(out.context_hidden, 95 - 30);
}

#[test]
fn no_context_is_kept_without_the_flag() {
    let tree = Tree::new();
    tree.write("a.txt", "l1\nneedle\nl3\n");

    let out = scan(&tree, &pattern("needle", false), Limits::default(), 0);

    assert!(file(&out, "a.txt").context.is_empty());
}

// ============================================================================
// Lines that are long
// ============================================================================

#[test]
fn a_stored_line_is_clipped_and_keeps_the_hidden_byte_count() {
    let tree = Tree::new();
    tree.write("a.txt", format!("needle {}\n", "x".repeat(1000)));

    let out = scan(&tree, &pattern("needle", false), Limits::default(), 0);

    let record = &file(&out, "a.txt").records[0];
    assert_eq!(record.text.len(), LINE_WIDTH_CAP);
    assert_eq!(record.truncated_bytes, 1007 - 300);
}

// ============================================================================
// Budgeted definition bodies
// ============================================================================

fn budgeted_scan(tree: &Tree, query: &ScanQuery, limits: Limits) -> ScanOutput {
    let config = ScanConfig {
        definition_mode: DefinitionMode::Budgeted,
        ..config(&tree.root, query, limits, 0)
    };
    count_definition(tree, &config).label()
}

fn word_tail_tree() -> Tree {
    let tree = Tree::new();
    for i in 0..5 {
        tree.write(
            &format!("alpha_head_{i}.rs"),
            "// alpha beta\n// alpha beta\n// alpha beta\nfn alpha_beta() {}\n",
        );
    }
    tree.write("alpha_sparse.rs", "fn alpha_beta() {}\n");
    tree.write("dense.rs", "// alpha beta\nfn alpha_beta() {}\n");
    tree
}

#[test]
fn the_word_tail_lists_the_dense_file_first_but_parses_the_sparse_file() {
    let tree = word_tail_tree();
    let query = words(&["alpha", "beta"]);
    let limits = Limits {
        parse_files: 6,
        ..Limits::default()
    };
    let out = budgeted_scan(&tree, &query, limits);

    assert_eq!(out.budget_definitions.sites.len(), 6);
    assert_eq!(file(&out, "alpha_sparse.rs").unlabelled, None);
    assert_eq!(file(&out, "dense.rs").unlabelled, Some(Unlabelled::Budget));
    let rendered = render(
        &Report {
            query: &QueryInfo {
                text: "alpha beta".into(),
                words: query.words.clone(),
                mode: MatchMode::Words,
                ignore_case: false,
            },
            scan: &out,
            layout: Layout::default(),
            duration_ms: 0,
        },
        Format::Json,
    );
    let value: serde_json::Value = serde_json::from_str(&rendered.stdout).unwrap();
    assert_eq!(value["files"][5]["path"], "dense.rs");
    assert_eq!(value["files"][6]["path"], "alpha_sparse.rs");
}

#[test]
fn budgeted_name_sites_keep_the_base_order_once_both_files_are_parsed() {
    let tree = word_tail_tree();
    let limits = Limits {
        parse_files: 7,
        ..Limits::default()
    };
    let out = budgeted_scan(&tree, &words(&["alpha", "beta"]), limits);

    let tail: Vec<_> = out.budget_definitions.sites[5..]
        .iter()
        .map(|site| site.path.as_path())
        .collect();
    assert_eq!(tail, [Path::new("alpha_sparse.rs"), Path::new("dense.rs")]);
}

#[test]
fn budgeted_sites_find_the_highest_score_before_either_site_cap() {
    let tree = Tree::new();
    tree.write(
        "a.rs",
        format!(
            "{}fn pack_item_a() {{}}\nfn pack_item_b() {{}}\n",
            "// pack item now\n".repeat(8)
        ),
    );
    tree.write(
        "z.rs",
        "fn pack_item_c() {}\nfn pack_item_d() {}\nfn pack_item_now_e() {}\nfn pack_item_now_f() {}\n",
    );
    let query = words(&["pack", "item", "now", "PACK"]);
    let limits = Limits {
        max_word_defs_per_file: 1,
        max_word_defs: 1,
        ..Limits::default()
    };

    let out = budgeted_scan(&tree, &query, limits);
    assert_eq!(out.budget_definitions.sites.len(), 1);
    let [site] = out.budget_definitions.sites.as_slice() else {
        panic!("expected one site");
    };
    assert_eq!(
        (&*site.name, site.first_line, site.word_count),
        ("pack_item_now_e", 3, 3)
    );
    assert_eq!(out.budget_definitions.weaker_sites, 0);
    assert_eq!(out.budget_definitions.file_site_cap, 4);
    assert_eq!(out.budget_definitions.global_site_cap, 1);
}

#[test]
fn budgeted_sites_apply_the_global_cap_after_prior_and_file_rank() {
    let tree = Tree::new();
    tree.write("a.rs", "fn collect_item_a() {}\n");
    tree.write(
        "collect.rs",
        "fn collect_item_b() {}\nfn collect_item_c() {}\n",
    );
    tree.write("tests/late.rs", "fn collect_item_d() {}\n// now\n");
    let limits = Limits {
        max_word_defs: 2,
        ..Limits::default()
    };

    let out = budgeted_scan(&tree, &words(&["collect", "item", "now"]), limits);
    let kept: Vec<_> = out
        .budget_definitions
        .sites
        .iter()
        .map(|site| (site.path.as_path(), site.first_line))
        .collect();
    assert_eq!(
        kept,
        [(Path::new("collect.rs"), 1), (Path::new("collect.rs"), 2)]
    );
    assert_eq!(out.budget_definitions.global_site_cap, 2);
    assert_eq!(out.budget_definitions.weaker_sites, 0);
}

#[test]
fn budgeted_sites_keep_equal_class_method_and_struct_declarations() {
    let tree = Tree::new();
    tree.write("a.ts", "class PackItem {\n  pack_item() {}\n}\n");
    tree.write("b.rs", "struct pack_item;\n");

    let out = budgeted_scan(&tree, &words(&["pack", "item"]), Limits::default());
    let kept: Vec<_> = out
        .budget_definitions
        .sites
        .iter()
        .map(|site| {
            (
                &*site.name,
                site.first_line,
                site.last_line,
                site.word_count,
            )
        })
        .collect();
    assert_eq!(
        kept,
        [
            ("PackItem", 1, 3, 2),
            ("pack_item", 2, 2, 2),
            ("pack_item", 1, 1, 2)
        ]
    );
}

#[test]
fn budgeted_sites_match_the_whole_identifier_with_the_query_case_rule() {
    let tree = Tree::new();
    tree.write("a.rs", "fn Attach() {}\nfn attach() {}\nfn reattach() {}\n");
    let query = ScanQuery {
        plan: QueryPlan::Pattern(Box::new(
            Matcher::new(MatcherSpec {
                pattern: "attach",
                kind: PatternKind::Literal,
                case: CaseMode::Insensitive,
                word: false,
            })
            .unwrap(),
        )),
        ..pattern("attach", true)
    };

    let out = budgeted_scan(&tree, &query, Limits::default());
    let kept: Vec<_> = out
        .budget_definitions
        .sites
        .iter()
        .map(|site| &*site.name)
        .collect();
    assert_eq!(kept, ["Attach", "attach"]);
    assert!(file(&out, "a.rs").def_body.is_none());
}

#[test]
fn budgeted_sites_share_text_when_two_declarations_start_on_one_line() {
    let tree = Tree::new();
    let source = "class PackItem { packItem() {\n  step();\n} }\n";
    // The closing braces have the same line. Both sites use that whole line.
    tree.write("a.ts", source);
    let limits = Limits {
        def_text_max_bytes: source.len(),
        ..Limits::default()
    };

    let out = budgeted_scan(&tree, &words(&["pack", "item"]), limits);
    let [class, method] = out.budget_definitions.sites.as_slice() else {
        panic!("expected a class and a method");
    };
    assert_eq!((&*class.name, &*method.name), ("PackItem", "packItem"));
    assert_eq!(class.body.as_ref().unwrap().as_str(), source);
    assert_eq!(method.body.as_ref().map(WholeDefText::as_str), Ok(source));

    let source = "class PackItem { packItem() {}\n}\n";
    tree.write("a.ts", source);
    let limits = Limits {
        def_text_max_bytes: source.len(),
        ..limits
    };
    let out = budgeted_scan(&tree, &words(&["pack", "item"]), limits);
    let [class, method] = out.budget_definitions.sites.as_slice() else {
        panic!("expected a class and a method");
    };
    assert_eq!(class.body.as_ref().unwrap().as_str(), source);
    assert_eq!(
        method.body.as_ref().unwrap().as_str(),
        "class PackItem { packItem() {}\n"
    );
}

#[test]
fn budgeted_sites_skip_a_body_that_does_not_fit_and_try_the_next() {
    let tree = Tree::new();
    let first = "fn pack_item_a() {}\n";
    let last = "fn pack_item_c() {}\n";
    tree.write(
        "a.rs",
        format!("{first}fn pack_item_b() {{ step(); }}\n{last}"),
    );
    let limits = Limits {
        def_text_max_bytes: first.len() + last.len(),
        ..Limits::default()
    };

    let out = budgeted_scan(&tree, &words(&["pack", "item"]), limits);
    let [a, b, c] = out.budget_definitions.sites.as_slice() else {
        panic!("expected three sites");
    };
    assert_eq!(a.body.as_ref().unwrap().as_str(), first);
    assert_eq!(b.body, Err(BodyOmission::FileCap));
    assert_eq!(c.body.as_ref().unwrap().as_str(), last);
}

#[test]
fn budgeted_sites_keep_the_matching_lines_of_each_stored_body() {
    let tree = Tree::new();
    tree.write(
        "a.rs",
        "// pack\nfn pack_item_a() {\n  step(); // PACK\n  // item\n} fn pack_item_b() {\n  step();\n}\n",
    );
    tree.write("b.rs", "fn pack_item_c() {\n  a();\n  b();\n  c();\n}\n");
    let limits = Limits {
        def_text_max_lines: 4,
        ..Limits::default()
    };
    let lines = |query: &ScanQuery| -> Vec<Vec<u32>> {
        budgeted_scan(&tree, query, limits)
            .budget_definitions
            .sites
            .into_iter()
            .map(|site| site.match_lines)
            .collect()
    };

    // `pack_item_c` has no stored body, so its range has no lines to compare.
    assert_eq!(
        lines(&words(&["pack", "item"])),
        [vec![2, 4, 5], vec![5], vec![]]
    );
    assert_eq!(lines(&pattern("pack_item_a", true)), [Vec::<u32>::new()]);
}

#[test]
fn budgeted_sites_bound_whole_bodies_by_lines_and_escaped_bytes() {
    let tree = Tree::new();
    let escaped = "fn pack_item_b() { /* \\x1B */ }\n";
    tree.write(
        "a.rs",
        "fn pack_item_a() {\n  step();\n}\nfn pack_item_b() { /* \x1b */ }\r\n",
    );
    let limits = Limits {
        def_text_max_lines: 2,
        def_text_max_bytes: escaped.len(),
        ..Limits::default()
    };
    let query = words(&["pack", "item"]);

    let out = budgeted_scan(&tree, &query, limits);
    let [a, b] = out.budget_definitions.sites.as_slice() else {
        panic!("expected two sites");
    };
    assert_eq!(a.body, Err(BodyOmission::TooManyLines));
    let body = b.body.as_ref().unwrap();
    assert_eq!(body.as_str(), escaped);
    assert_eq!(body.lines_escaped, 1);

    let smaller = Limits {
        def_text_max_bytes: escaped.len() - 1,
        ..limits
    };
    let out = budgeted_scan(&tree, &query, smaller);
    assert_eq!(
        out.budget_definitions.sites[1].body,
        Err(BodyOmission::TooManyBytes)
    );
}

#[test]
fn budgeted_sites_reject_bodies_one_line_or_byte_above_the_default_caps() {
    let tree = Tree::new();
    let tall = format!("fn pack_item_a() {{\n{}}}\n", "    one();\n".repeat(199));
    let head = "fn pack_item_b() { /*";
    let tail = "*/ }\n";
    let wide = format!(
        "{head}{}{tail}",
        "w".repeat(24_001 - head.len() - tail.len())
    );
    tree.write("a.rs", &tall);
    tree.write("b.rs", &wide);
    let out = budgeted_scan(&tree, &words(&["pack", "item"]), Limits::default());
    assert_eq!(out.budget_definitions.sites.len(), 2);
    for (path, reason) in [
        ("a.rs", BodyOmission::TooManyLines),
        ("b.rs", BodyOmission::TooManyBytes),
    ] {
        assert!(
            out.budget_definitions
                .sites
                .iter()
                .any(|site| site.path == Path::new(path) && site.body == Err(reason))
        );
    }
}

#[test]
fn budgeted_sites_use_verified_text_and_count_changed_and_unparsed_files_apart() {
    let tree = Tree::new();
    let original = "fn submit() { one(); }\n";
    let replacement = "fn submit() { two(); }\n";
    for path in ["a.rs", "b.rs", "c.rs"] {
        tree.write(path, original);
    }
    let query = pattern("submit", true);
    let config = ScanConfig {
        definition_mode: DefinitionMode::Budgeted,
        ..config(
            &tree.root,
            &query,
            Limits {
                parse_files: 2,
                ..Limits::default()
            },
            0,
        )
    };
    let counted = count_definition(&tree, &config);
    tree.write("a.rs", replacement);
    let out = counted.label_with_read(|containment, candidate| {
        let read = containment.read(candidate);
        if candidate.rel == Path::new("b.rs") {
            tree.write("b.rs", replacement);
        }
        read
    });
    assert_eq!(out.budget_definitions.sites.len(), 1);
    let [site] = out.budget_definitions.sites.as_slice() else {
        panic!("expected one verified site");
    };
    assert_eq!(site.path, Path::new("b.rs"));
    assert_eq!(site.body.as_ref().unwrap().as_str(), original);
    assert_eq!(out.parse.by_reason[&Unlabelled::Changed], 1);
    assert_eq!(out.parse.by_reason[&Unlabelled::Budget], 1);
}

#[test]
fn comment_selection_budget_names_only_the_best_pairs_over_all_files() {
    let tree = Tree::new();
    tree.write("a.rs", "// pack item now soon\nfn a() {}\n");
    tree.write("b.rs", "// now soon pack\nfn pack_item() {}\n");
    tree.write("c.rs", "// pack item soon\nfn now_first() {}\n");
    tree.write("d.rs", "// now soon\nfn pack_item_next() {}\n");
    let query = words(&["Soon", "now", "pack", "item", "soon"]);
    let out = budgeted_scan(&tree, &query, Limits::default());
    let info = QueryInfo {
        text: "Soon now pack item soon".into(),
        words: query.words,
        mode: MatchMode::Words,
        ignore_case: false,
    };
    let report = Report {
        query: &info,
        scan: &out,
        layout: Layout {
            def: true,
            ..Layout::default()
        },
        duration_ms: 0,
    };
    let text = super::super::budget::render(&report, 800, || true, str::len).stdout;

    assert_eq!(out.budget_definitions.weaker_sites, 2);
    assert!(
        text.starts_with(concat!(
            "bodies: 2 of 2; 2 weaker\n",
            "  b.rs:2-2 pack_item, doc: Soon, now\n",
            "  d.rs:2-2 pack_item_next, doc: Soon, now\n",
            "def b.rs:2-2: doc: Soon, now\n",
            "fn pack_item() {}\n",
            "def d.rs:2-2: doc: Soon, now\n",
            "fn pack_item_next() {}\n",
        )),
        "{text}"
    );
}

#[test]
fn comment_selection_keeps_rank_evidence_from_other_names_only() {
    let tree = Tree::new();
    tree.write("a.rs", "// pack item now\nfn a() {}\n\nfn pack_item() {}\n");
    tree.write("b.rs", "// pack item now\nfn b() {}\n");
    let out = scan(
        &tree,
        &words(&["pack", "item", "now"]),
        Limits::default(),
        0,
    );
    for (path, name, count) in [("a.rs", "a", 2), ("b.rs", "b", 0)] {
        let best = file(&out, path).best_declaration.as_ref().unwrap();
        assert_eq!(
            (&*best.site.name, file(&out, path).rank_name_words),
            (name, count)
        );
    }
}

#[test]
fn first_word_page_keeps_its_lines_before_lower_ranked_files() {
    let tree = Tree::new();
    for i in 0..20 {
        tree.write(&format!("src/{i:02}.rs"), "// alpha beta\n// alpha beta\n");
    }
    tree.write("tests/dense.rs", "// alpha beta\n".repeat(7));
    let limits = Limits {
        max_stored_lines: 20,
        ..Limits::default()
    };
    let out = scan(&tree, &words(&["alpha", "beta"]), limits, 0);
    assert_eq!(file(&out, "tests/dense.rs").records.len(), 2);
    assert_eq!(
        out.files
            .iter()
            .map(|file| file.records.len())
            .sum::<usize>(),
        20
    );
}

fn default_query(phrase: &str) -> ScanQuery {
    use super::super::args::{SearchAction, parse_flags};
    let SearchAction::Query(flags) = parse_flags(&[phrase.to_owned()]).unwrap() else {
        panic!("expected a query");
    };
    super::super::build_query(&flags).unwrap().0
}

#[test]
fn counted_words_use_a_separate_parse_reserve() {
    let tree = Tree::new();
    let old = "fn CacheBuffer() {}\n";
    tree.write("z.rs", old);
    for index in 0..12 {
        tree.write(&format!("new{index:02}.rs"), "fn cache_buffer() {}\n");
    }
    let query = default_query("Cache Buffer");
    for limits in [
        Limits {
            parse_files: 1,
            ..Limits::default()
        },
        Limits {
            parse_bytes: old.len(),
            ..Limits::default()
        },
    ] {
        let out = scan(&tree, &query, limits, 0);
        assert_eq!(file(&out, "z.rs").unlabelled, None);
        assert_eq!(out.cost.files_parsed, 11);
        assert_eq!(out.parse.unlabelled_files, 2);
    }
}

#[test]
fn counted_words_without_an_exact_group_use_the_normal_parse_budget() {
    let tree = Tree::new();
    for index in 0..12 {
        tree.write(&format!("new{index:02}.rs"), "fn cache_buffer() {}\n");
    }
    let limits = Limits::default();
    let phrase = "Cache Buffer a an the is are was were be been do does did can could will";
    let without_exact_group = scan(&tree, &default_query(phrase), limits, 0);
    assert_eq!(without_exact_group.cost.files_parsed, 12);
    assert_eq!(without_exact_group.parse.unlabelled_files, 0);

    let without_exact_hits = scan(&tree, &default_query("Cache Buffer"), limits, 0);
    assert_eq!(without_exact_hits.cost.files_parsed, 10);
    assert_eq!(without_exact_hits.parse.unlabelled_files, 2);
}

#[test]
fn extra_hits_do_not_take_later_exact_records_or_definitions() {
    let tree = Tree::new();
    tree.write(
        "a.rs",
        "fn Cache() {}\nfn buffer() {}\n// cache buffer cache\n",
    );
    tree.write("z.rs", "fn Buffer() {}\n// Buffer\n// Buffer again\n");
    let limits = Limits {
        max_stored_lines: 3,
        max_def_sites: 2,
        ..Limits::default()
    };
    let out = scan(&tree, &default_query("Cache Buffer"), limits, 0);
    assert_eq!(file(&out, "z.rs").defs[0].line, 1);
    assert_eq!(
        file(&out, "z.rs")
            .records
            .iter()
            .map(|r| r.line)
            .collect::<Vec<_>>(),
        [2, 3]
    );
    assert_eq!(
        file(&out, "a.rs")
            .defs
            .iter()
            .map(|def| def.line)
            .collect::<Vec<_>>(),
        [1]
    );
}

#[test]
fn an_ignored_word_gives_no_called_name_and_no_declaration() {
    let tree = Tree::new();
    tree.write("caller.rs", "fn CacheBuffer() { with_helper(); }\n");
    tree.write("def.rs", "fn with_helper() {}\n");
    let out = scan(
        &tree,
        &default_query("Cache Buffer with"),
        Limits::default(),
        0,
    );
    assert_eq!(out.total_lines(), 1);
    let links = &file(&out, "caller.rs").links;
    assert_eq!(links.called, []);
    assert_eq!(links.defs[0].name, "CacheBuffer");
    assert!(
        out.files
            .iter()
            .all(|file| file.path != Path::new("def.rs"))
    );
    assert_eq!(out.link_only.len(), 1);
    assert_eq!(out.link_only[0].links.defs, []);
}

#[test]
fn a_base_definition_line_stays_beside_the_best_counted_line() {
    let tree = Tree::new();
    tree.write(
        "a.rs",
        "// with Cache\n// Buffer\nfn Cache() {} // with\n// cache buffer\n// cache buffer\n",
    );
    let out = scan(
        &tree,
        &default_query("with Cache Buffer"),
        Limits::default(),
        0,
    );
    let file = file(&out, "a.rs");
    let records: Vec<_> = best_word_lines(file)
        .iter()
        .map(|record| record.line)
        .collect();
    assert_eq!(records, [3, 4]);
}

#[test]
fn the_combined_pattern_accepts_all_single_matcher_hits() {
    let query = default_query("With Cache+ Key");
    let QueryPlan::Counted(words) = query.plan else {
        panic!("expected counted words")
    };
    assert!(words.prefilter.is_some());
    let exact = words.exact.as_ref().unwrap();
    for line in [
        "With",
        "Cache+",
        "cache+",
        "Key",
        "key",
        "KEY",
        "x CACHE+\r",
        "Caché+",
    ] {
        if exact
            .matchers
            .iter()
            .chain(&words.matchers)
            .any(|m| m.is_match(line))
        {
            assert!(
                words.may_match(line),
                "the combined pattern missed {line:?}"
            );
        }
    }
    assert!(!words.may_match("Cache"));
}

/// One search of the whole text must give the lines of the per-line rule.
#[test]
fn the_jump_over_the_text_gives_the_lines_of_the_per_line_rule() {
    let query = default_query("With Cache+ Key");
    let QueryPlan::Counted(words) = query.plan else {
        panic!("expected counted words")
    };
    let pattern = words.prefilter.as_ref();
    assert_eq!(
        matching_lines("a\nKEY key\n\nb\nwith", pattern).collect::<Vec<_>>(),
        [(2, 2, "KEY key"), (5, 13, "with")]
    );
    for text in [
        "",
        "\n",
        "none\nat all\n",
        "cache+",
        "cache+\n",
        "\n\nkey\n\n",
        "KEY\r\nx\r\n\u{212a}ey\r\n",
        "with\nwith\n\nCach\u{e9}\ncache+ key",
    ] {
        let per_line: Vec<_> = numbered_lines(text)
            .filter(|&(_, _, line)| words.may_match(line))
            .collect();
        let jumped: Vec<_> = matching_lines(text, pattern).collect();
        assert_eq!(jumped, per_line, "{text:?}");
    }
    let all: Vec<_> = matching_lines("a\n\nb\n", None).collect();
    assert_eq!(all, [(1, 0, "a"), (2, 2, ""), (3, 3, "b")]);
}

#[test]
fn a_name_line_that_the_combined_pattern_skips_is_kept() {
    let tree = Tree::new();
    let text = "fn other() {}\nfn cache_buffer() {}\n";
    tree.write("a.rs", text);
    let query = default_query("Cache Buffer");
    let QueryPlan::Counted(words) = &query.plan else {
        panic!("expected counted words")
    };
    let mut file = scan(&tree, &query, Limits::default(), 0).files.remove(0);
    file.best_name.as_mut().unwrap().site.line = 1;
    file.records.clear();
    file.defs.clear();

    collect_lines(
        text,
        &Labelling::Unlabelled(Unlabelled::Budget),
        LinePlan::Words(&words.matchers),
        Some(CountedPass { words, added: None }),
        false,
        LineQuota {
            records: 10,
            defs: 10,
        },
        &mut file,
    );

    assert_eq!(
        file.unmatched_name_line,
        Some(("fn other() {}".to_owned(), 0))
    );
}

/// The name of the added place of `path`.
fn added_name<'a>(out: &'a ScanOutput, path: &str) -> Option<&'a str> {
    file(out, path)
        .added_place
        .as_ref()
        .map(|place| place.site.name.as_str())
}

#[test]
fn a_counted_scan_stores_the_added_place_and_keeps_the_winners_and_lines() {
    let tree = Tree::new();
    let winner = "fn fetch_data() {}\n";
    let rival = "fn fetch_all() {\n    let data = 1;\n}\n";
    tree.write("a.rs", format!("{winner}{rival}"));
    tree.write("b.rs", winner);
    let out = scan(&tree, &default_query("fetch data"), Limits::default(), 0);
    assert_eq!(added_name(&out, "a.rs"), Some("fetch_all"));
    assert_eq!(added_name(&out, "b.rs"), None);
    let a = file(&out, "a.rs");
    for winner in [&a.best_declaration, &a.best_name] {
        assert_eq!(winner.as_ref().unwrap().site.name, "fetch_data");
    }
    assert_eq!(a.records.iter().map(|r| r.line).collect::<Vec<_>>(), [1, 2]);
}

#[test]
fn a_body_line_past_the_stored_line_quota_still_gives_its_words() {
    let tree = Tree::new();
    tree.write("a.rs", "fn fetch_all() {\n    let data = 1;\n}\n");
    let limits = Limits {
        max_stored_lines: 0,
        new_places: 0,
        ..Limits::default()
    };
    let out = scan(&tree, &default_query("fetch data"), limits, 0);
    assert!(file(&out, "a.rs").records.is_empty());
    assert_eq!(added_name(&out, "a.rs"), Some("fetch_all"));
}

#[test]
fn a_second_scan_and_its_merge_give_the_added_place_of_a_single_scan() {
    let tree = Tree::new();
    let text = "fn fetch_data() {}\nfn fetch_all() {\n    let data = 1;\n}\n";
    tree.write("single.rs", text);
    // A line with a word in the typed case puts the file in the exact group.
    tree.write("twice.rs", format!("{text}// the Fetch\n"));
    let query = default_query("Fetch the Data");
    let out = scan(&tree, &query, Limits::default(), 0);
    assert!(file(&out, "single.rs").exact.is_none());
    assert!(file(&out, "twice.rs").exact.is_some());
    let single = file(&out, "single.rs").added_place.clone();
    assert_eq!(single.as_ref().unwrap().site.name, "fetch_all");
    assert_eq!(file(&out, "twice.rs").added_place, single);
}

#[test]
fn a_merged_file_keeps_the_added_place_clear_of_the_shown_winners() {
    let tree = Tree::new();
    // The typed words match case, so this file has a second, counted scan.
    // The shown name winner holds the rival, so none is added.
    tree.write(
        "a.rs",
        "// the\nfn Fetch_Data() {\n    fn fetch_inner() {\n        let data = 1;\n    }\n}\n",
    );
    let out = scan(
        &tree,
        &default_query("the fetch data"),
        Limits::default(),
        0,
    );
    let a = file(&out, "a.rs");
    assert!(a.exact.is_some());
    assert_eq!(a.best_name.as_ref().unwrap().site.name, "Fetch_Data");
    assert_eq!(added_name(&out, "a.rs"), None);
    assert_eq!(extra_name(&out, "a.rs"), None);
}

#[test]
fn a_legacy_word_rule_and_a_pattern_give_no_added_place() {
    let tree = Tree::new();
    // The rival has its two words in name and comment, so it needs no line pass.
    tree.write(
        "a.rs",
        "fn fetch_data_lock() {}\n// data\nfn fetch_all() {}\n",
    );
    let legacy = words(&["fetch", "data", "lock"]);
    for query in [legacy, pattern("fetch_all", true)] {
        let out = scan(&tree, &query, Limits::default(), 0);
        assert_eq!(added_name(&out, "a.rs"), None);
    }
    let query = default_query("fetch data lock");
    let out = scan(&tree, &query, Limits::default(), 0);
    assert_eq!(added_name(&out, "a.rs"), Some("fetch_all"));
}

/// The name of the extra place of `path`.
fn extra_name<'a>(out: &'a ScanOutput, path: &str) -> Option<&'a str> {
    file(out, path)
        .extra_place
        .as_ref()
        .map(|place| place.site.name.as_str())
}

/// The query of `phrase` after one flag.
fn flag_query(flag: &str, phrase: &str) -> ScanQuery {
    use super::super::args::{SearchAction, parse_flags};
    let args = [flag.to_owned(), phrase.to_owned()];
    let SearchAction::Query(flags) = parse_flags(&args).unwrap() else {
        panic!("expected a query");
    };
    super::super::build_query(&flags).unwrap().0
}

/// A winner, an added place and a stronger definition without a name word.
const THREE_PLACES: &str = "fn fetch_data() {}\nfn fetch_all() {\n    let data = 1;\n}\n\
    fn run() {\n    fetch(data);\n}\n";

#[test]
fn a_counted_scan_stores_the_extra_place_as_the_third_place_of_a_file() {
    let tree = Tree::new();
    tree.write("a.rs", THREE_PLACES);
    let out = scan(&tree, &default_query("fetch data"), Limits::default(), 0);
    let a = file(&out, "a.rs");
    assert_eq!(a.best_name.as_ref().unwrap().site.name, "fetch_data");
    assert_eq!(added_name(&out, "a.rs"), Some("fetch_all"));
    assert_eq!(extra_name(&out, "a.rs"), Some("run"));
}

#[test]
fn a_second_scan_and_its_merge_give_the_extra_place_of_a_single_scan() {
    let tree = Tree::new();
    tree.write("single.rs", THREE_PLACES);
    // A line with a word in the typed case puts the file in the exact group.
    tree.write("twice.rs", format!("{THREE_PLACES}// the Fetch\n"));
    let query = default_query("Fetch the Data");
    let out = scan(&tree, &query, Limits::default(), 0);
    assert!(file(&out, "single.rs").exact.is_none());
    assert!(file(&out, "twice.rs").exact.is_some());
    let single = file(&out, "single.rs").extra_place.clone();
    assert_eq!(single.as_ref().unwrap().site.name, "run");
    assert_eq!(file(&out, "twice.rs").extra_place, single);
}

#[test]
fn an_ignored_word_does_not_count_for_the_extra_place() {
    let tree = Tree::new();
    tree.write("one.rs", "fn run() {\n    the(fetch);\n}\n");
    tree.write("two.rs", "fn run() {\n    the(fetch, data);\n}\n");
    let query = default_query("fetch the data");
    let out = scan(&tree, &query, Limits::default(), 0);
    assert_eq!(extra_name(&out, "one.rs"), None);
    assert_eq!(extra_name(&out, "two.rs"), Some("run"));
}

#[test]
fn no_extra_place_with_a_legacy_word_rule_one_word_or_markdown() {
    let tree = Tree::new();
    // The words are in comments, so the second definition needs no line pass.
    tree.write(
        "a.rs",
        "// fetch data lock\nfn one() {}\n// fetch data\nfn two() {}\n",
    );
    tree.write("b.md", "# fetch\n\n# run\n\nfetch data lock\n");
    let query = default_query("fetch data lock");
    let out = scan(&tree, &query, Limits::default(), 0);
    assert_eq!(extra_name(&out, "a.rs"), Some("two"));
    assert_eq!(extra_name(&out, "b.md"), None);
    let queries = [
        flag_query("-i", "fetch data lock"),
        flag_query("-S", "fetch data lock"),
        flag_query("-w", "fetch data lock"),
        default_query("fetch"),
    ];
    for query in queries {
        let out = scan(&tree, &query, Limits::default(), 0);
        assert_eq!(extra_name(&out, "a.rs"), None, "{:?}", query.words);
    }
}

// ============================================================================
// The first pass of a file of the exact group
// ============================================================================

fn line_numbers(records: &[Record]) -> Vec<u32> {
    records.iter().map(|record| record.line).collect()
}

/// The values of a file that its first pass writes or that the merge reads.
fn first_pass_evidence(file: &FileScan) -> String {
    let lines = |records: &[Record]| {
        records
            .iter()
            .map(|r| {
                let holder = r.holder.as_ref().map_or("-", |h| h.name.as_str());
                let role = r.role.key();
                format!(
                    "{}:{}:{role}:{}:{holder}",
                    r.line, r.column, r.distinct_words
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let roles = Role::ALL
        .iter()
        .filter(|&&role| file.roles.get(role) > 0)
        .map(|&role| format!("{}={}", role.key(), file.roles.get(role)))
        .collect::<Vec<_>>()
        .join(" ");
    let unmatched = file.unmatched_name_line.as_ref().map(|(text, _)| text);
    format!(
        "{} {} | {roles} | defs {} | records {} | {:?} {:?} {:?} {unmatched:?}",
        file.path.display(),
        file.lines,
        lines(&file.defs),
        lines(&file.records),
        file.protected_defs,
        file.uncounted_defs,
        file.ignored_only,
    )
}

#[test]
fn the_first_pass_of_an_exact_file_asks_roles_only_for_definition_and_stored_lines() {
    let tree = Tree::new();
    // Only an ignored word: the file is in the exact group and has no second pass.
    tree.write(
        "a.rs",
        "fn the() {}\n// the one\n// the two\n// the three\n// the four\n",
    );
    let query = default_query("the zebra crossing");
    let config = config(&tree.root, &query, Limits::default(), 0);
    let counted = count_definition(&tree, &config);
    let (jobs, _) = plan_jobs(&counted);

    // The job runs on this thread, so the counter sees its work.
    ROLE_LOOKUPS.with(|lookups| lookups.set(0));
    let out = phase_b_file(&jobs[0], &counted, &Containment::read);

    // One definition line and two stored lines, each with one hit.
    assert_eq!(ROLE_LOOKUPS.with(std::cell::Cell::get), 3);
    assert_eq!(line_numbers(&out.file.defs), [1]);
    assert_eq!(line_numbers(&out.file.records), [2, 3]);
    assert_eq!(out.file.roles, RoleCounts::default());
}

#[test]
fn a_line_with_no_stored_place_still_counts_toward_the_stored_line_cap() {
    let tree = Tree::new();
    tree.write("a.rs", "fn the() {}\n// the one\n// the two\n");
    let limits = Limits {
        max_stored_lines: 0,
        ..Limits::default()
    };

    let out = scan(&tree, &default_query("the zebra crossing"), limits, 0);

    assert_eq!(line_numbers(&out.link_only[0].defs), [1]);
    assert!(out.link_only[0].records.is_empty());
    assert!(out.caps.stored_lines);
}

#[test]
fn an_exact_file_keeps_its_lines_and_the_caps_that_cut_them() {
    let tree = Tree::new();
    tree.write(
        "mixed.rs",
        "// the cache buffer\nfn cache() {}\nmod a {\n    fn the() {}\n}\n\
         fn buffer() { cache(); }\nfn run() {\n    // the Buffer\n    cache();\n    \
         let s = \"the\";\n}\nfn CacheBuffer() {}\n// the end\n",
    );
    // Only an ignored word, in code that has a definition of that name.
    tree.write(
        "ignored.rs",
        "// the one\nfn the() {}\n// the two\n// the three\nfn other() { the(); }\n",
    );
    tree.write("notes.txt", "the cache note\nthe end\nthe buffer\n");
    tree.write(
        "data.json",
        "{\"the\": \"cache\",\n \"x\": \"the buffer\"}\n",
    );
    let limits = Limits {
        max_stored_lines: 7,
        max_def_sites_per_file: 2,
        max_def_sites: 2,
        ..Limits::default()
    };

    let out = scan(&tree, &default_query("the cache buffer"), limits, 0);

    let evidence: Vec<String> = out
        .files
        .iter()
        .chain(&out.link_only)
        .map(first_pass_evidence)
        .collect();
    // In each line: path and counted lines, role counts, definition lines, other
    // lines, then protected, uncounted and ignored-only definition lines. A file
    // with no counted line is not listed, and it keeps no role counts.
    assert_eq!(
        evidence,
        [
            "data.json 2 | string=2 | defs  | records 1:10:string:1:- 2:8:string:1:- | \
             [] [] [] None",
            "mixed.rs 6 | def=2 call=1 ref=1 comment=2 | defs 2:4:def:1:cache 4:8:def:0:the | \
             records 1:4:comment:2:- 12:4:ref:2:CacheBuffer | [2] [4] [4] None",
            "notes.txt 2 | text=2 | defs  | records 1:1:text:1:- 3:1:text:1:- | [] [] [] None",
            "ignored.rs 0 |  | defs  | records 1:4:comment:1:- | [] [] [] None",
        ]
    );
    assert_eq!(
        out.caps,
        CapsHit {
            stored_lines: true,
            file_defs: true,
            all_defs: true,
            ..CapsHit::default()
        }
    );
}

// ============================================================================
// The new order and its reserve
// ============================================================================

/// The limits of a scan with no place in the new order: the scan then does
/// what it did before the reserve.
fn without_new_order(limits: Limits) -> Limits {
    Limits {
        new_places: 0,
        ..limits
    }
}

fn new_ten(out: &ScanOutput) -> Vec<&str> {
    let mut marked: Vec<_> = out
        .files
        .iter()
        .filter_map(|f| Some((f.new_place?, f.path.to_str().unwrap())))
        .collect();
    marked.sort_unstable();
    marked.into_iter().map(|(_, path)| path).collect()
}

fn shown_lines(file: &FileScan) -> Vec<u32> {
    best_word_lines(file).iter().map(|r| r.line).collect()
}

fn today_order(out: &ScanOutput) -> Vec<PathBuf> {
    let counted: Vec<_> = out.files.iter().map(FileScan::word_input).collect();
    let exact = out
        .files
        .iter()
        .chain(&out.link_only)
        .enumerate()
        .filter_map(|(i, f)| Some((i, f.exact.as_ref()?.input(&f.path, f.prior))));
    super::super::rank::rank_counted_view(exact, &counted)
        .0
        .iter()
        .map(|r| out.files[r.index].path.clone())
        .collect()
}

/// The text of the word view.
fn word_page(out: &ScanOutput, phrase: &str, limits: Limits) -> String {
    use super::super::args::{SearchAction, parse_flags};
    let SearchAction::Query(flags) = parse_flags(&[phrase.to_owned()]).unwrap() else {
        panic!("expected a query");
    };
    let info = super::super::build_query(&flags).unwrap().1;
    let layout = Layout {
        limits,
        ..Layout::default()
    };
    let report = Report {
        query: &info,
        scan: out,
        layout,
        duration_ms: 0,
    };
    render(&report, Format::Text).stdout
}

/// Files that today's budgets take, with hits inside words, and files that
/// they leave out, with fewer hits at the start of a word part.
fn reserve_tree() -> Tree {
    let tree = Tree::new();
    // The exact group: one parse in today's budget.
    tree.write(
        "a.rs",
        "fn CacheBuffer() { helper_cache(); deep_cache(); deep_buffer(); }\nstruct CacheBufferKey;\n",
    );
    tree.write("late.rs", "fn lateCacheBuffer() { only_late(); }\n");
    // Added files: hits inside words, more of them. The first also holds two
    // definitions that today's page calls.
    let inside =
        "fn xcache_of() { xbuffer(); }\nfn xbuffer() {}\n// xcache xbuffer\n// xcache xbuffer\n";
    tree.write(
        "in00.rs",
        format!("{inside}\nfn deep_cache() {{}}\n\nfn deep_buffer() {{}}\n"),
    );
    for index in 1..10 {
        tree.write(&format!("in{index:02}.rs"), inside);
    }
    for name in ["start0.rs", "start1.rs"] {
        tree.write(name, "fn cache_buffer() { called_by_start(); }\n");
    }
    tree.write("helpers.rs", "fn helper_cache() {}\n");
    tree
}

fn reserve_limits() -> Limits {
    Limits {
        parse_files: 1,
        max_stored_lines: 4,
        max_word_defs: 2,
        ..Limits::default()
    }
}

#[test]
fn each_file_of_the_new_ten_gets_a_parse_and_lines_that_take_nothing_from_today() {
    let tree = reserve_tree();
    for limits in [
        reserve_limits(),
        Limits {
            parse_bytes: 150,
            parse_files: 500,
            ..reserve_limits()
        },
    ] {
        let today = scan(
            &tree,
            &default_query("Cache Buffer"),
            without_new_order(limits),
            0,
        );
        let out = scan(&tree, &default_query("Cache Buffer"), limits, 0);

        let mut marked = new_ten(&out);
        marked.sort_unstable();
        assert_eq!(
            marked,
            [
                "a.rs",
                "helpers.rs",
                "in00.rs",
                "late.rs",
                "start0.rs",
                "start1.rs"
            ]
        );
        let left_out = |scan: &ScanOutput| {
            new_ten(&out)
                .iter()
                .filter(|path| file(scan, path).unlabelled.is_some())
                .count()
        };
        assert!(left_out(&today) >= 3, "{}", left_out(&today));
        assert_eq!(left_out(&out), 0);
        for found in &out.files {
            let path = found.path.to_str().unwrap();
            let before = file(&today, path);
            if found.new_place.is_some() {
                assert!(
                    !shown_lines(found).is_empty() || !found.defs.is_empty(),
                    "{path}"
                );
                if before.unlabelled.is_some() {
                    assert!(found.reserved_parse, "{path}");
                    continue;
                }
            }
            assert_eq!(found.unlabelled, before.unlabelled, "{path}");
            if found.new_place.is_some() {
                // The reserve can add a line, and takes none away.
                assert!(
                    before.records.iter().all(|r| found.records.contains(r)),
                    "{path}"
                );
            } else {
                assert_eq!(found.records, before.records, "{path}");
            }
            assert_eq!(found.defs, before.defs, "{path}");
            assert_eq!(found.links, before.links, "{path}");
            assert!(!found.reserved_parse, "{path}");
        }
        assert!(out.cost.files_parsed <= today.cost.files_parsed + 10);
        assert_eq!(
            out.cost.files_parsed as usize,
            out.files.len() - out.parse.unlabelled_files as usize
        );
    }
}

#[test]
fn a_file_labelled_from_the_reserve_keeps_its_place_and_gives_no_link_of_today() {
    let tree = reserve_tree();
    let limits = Limits {
        max_word_defs: MAX_WORD_DEFS,
        max_stored_lines: MAX_STORED_LINES,
        ..reserve_limits()
    };
    // The global definition cap is full after the files of today.
    let uncapped = scan(
        &tree,
        &default_query("Cache Buffer"),
        without_new_order(limits),
        0,
    );
    let limits = Limits {
        max_def_sites: uncapped.files.iter().map(|f| f.defs.len()).sum(),
        ..limits
    };
    let today = scan(
        &tree,
        &default_query("Cache Buffer"),
        without_new_order(limits),
        0,
    );
    let out = scan(&tree, &default_query("Cache Buffer"), limits, 0);

    assert_eq!(today_order(&out), today_order(&today));
    for path in ["late.rs", "start0.rs", "start1.rs"] {
        let found = file(&out, path);
        assert!(found.reserved_parse, "{path}");
        assert_eq!(found.rank_name_words, 0, "{path}");
        if let Some(exact) = &found.exact {
            assert_eq!(
                (exact.def_words, exact.called, exact.defs),
                (0, 0, 0),
                "{path}"
            );
        }
    }
    // The reserve takes no definition slot of today.
    for found in out.files.iter().filter(|f| !f.reserved_parse) {
        assert_eq!(found.defs, file(&today, found.path.to_str().unwrap()).defs);
    }
    let called = |scan: &ScanOutput| {
        word_page(scan, "Cache Buffer", limits)
            .lines()
            .skip_while(|line| !line.starts_with("called:"))
            .take_while(|line| line.starts_with("called:") || line.starts_with("def "))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert!(!called(&today).is_empty());
    assert_eq!(called(&out), called(&today));
}

#[test]
fn a_reserve_that_parses_the_only_file_left_out_leaves_no_budget_hit() {
    let tree = Tree::new();
    tree.write("a.rs", "fn CacheBuffer() {}\n");
    tree.write("b.rs", "fn CacheBuffer() {}\n");
    let limits = Limits {
        parse_files: 1,
        ..Limits::default()
    };
    let out = scan(&tree, &default_query("Cache Buffer"), limits, 0);
    assert_eq!(out.cost.files_parsed, 2);
    assert_eq!(out.parse.unlabelled_files, 0);
    assert!(!out.parse.budget_hit);
}

#[test]
fn the_context_of_a_file_with_reserved_lines_comes_after_that_of_today() {
    let tree = Tree::new();
    for name in ["a.rs", "b.rs"] {
        tree.write(name, "one\nxcache xbuffer\nxcache xbuffer\ntwo\n");
    }
    tree.write("z.rs", "one\n// cache buffer\ntwo\n");
    let limits = Limits {
        max_stored_lines: 4,
        max_context_lines: 4,
        ..Limits::default()
    };
    let today = scan(
        &tree,
        &default_query("Cache Buffer"),
        without_new_order(limits),
        1,
    );
    let out = scan(&tree, &default_query("Cache Buffer"), limits, 1);
    for name in ["a.rs", "b.rs"] {
        assert_eq!(
            file(&out, name).context,
            file(&today, name).context,
            "{name}"
        );
    }
    assert!(shown_lines(file(&today, "z.rs")).is_empty());
    assert_eq!(shown_lines(file(&out, "z.rs")), [2]);
    assert_eq!(out.context_hidden, today.context_hidden + 2);
}

#[test]
fn files_of_the_first_pages_have_lines_past_the_stored_line_cap() {
    let tree = Tree::new();
    // Two lines each: more lines than the cap, and more than 5,000 files.
    let filler = 5_005;
    for index in 0..filler {
        tree.write(
            &format!("in{index:04}.rs"),
            "// xcache xbuffer\n// xcache xbuffer\n",
        );
    }
    for name in ["start0.rs", "start1.rs"] {
        tree.write(name, "// cache buffer\n");
    }
    tree.write(
        "big.rs",
        format!("// cache buffer\n//{}\n", "x".repeat(PER_FILE_PARSE_CAP)),
    );
    assert!(2 * filler > MAX_STORED_LINES);
    let limits = Limits::default();
    let today = scan(
        &tree,
        &default_query("Cache Buffer"),
        without_new_order(limits),
        0,
    );
    let out = scan(&tree, &default_query("Cache Buffer"), limits, 0);

    assert_eq!(new_ten(&out), ["big.rs", "start0.rs", "start1.rs"]);
    for path in new_ten(&out) {
        assert!(shown_lines(file(&today, path)).is_empty(), "{path}");
        assert_eq!(shown_lines(file(&out, path)), [1], "{path}");
    }
    for path in today_order(&out).iter().take(WORD_VIEW_DEFAULT_LIMIT) {
        let path = path.to_str().unwrap();
        assert_eq!(shown_lines(file(&out, path)).len(), 2, "{path}");
    }
    assert_eq!(file(&out, "big.rs").unlabelled, Some(Unlabelled::ParseCap));
    assert_eq!(out.parse.by_reason.get(&Unlabelled::ParseCap), Some(&1));
    assert!(
        rendered(&out, "Cache Buffer", limits, 0)
            .stdout
            .contains("per-file parse cap")
    );
}

#[test]
fn the_flag_i_gives_no_extra_place_and_no_new_order() {
    use super::super::args::{SearchAction, parse_flags};

    let tree = Tree::new();
    tree.write(
        "a.rs",
        "// fetch data lock\nfn fetch_data() {}\nfn fetch_all() {\n    let data = 1;\n}\n\
         fn run() {\n    fetch(data);\n}\n",
    );
    tree.write("z.rs", "// fetch\n");
    let scanned = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let SearchAction::Query(flags) = parse_flags(&args).unwrap() else {
            panic!("expected a query");
        };
        let query = super::super::build_query(&flags).unwrap().0;
        scan(&tree, &query, Limits::default(), 0)
    };

    let counted = scanned(&["fetch data lock"]);
    assert!(!new_ten(&counted).is_empty());
    assert!(file(&counted, "a.rs").extra_place.is_some());

    let plain = scanned(&["-i", "fetch data lock"]);
    assert!(new_ten(&plain).is_empty());
    for found in &plain.files {
        assert!(found.extra_place.is_none(), "{found:?}");
        assert!(!found.reserved_parse, "{found:?}");
    }
}

#[test]
fn the_new_order_takes_no_file_of_today_from_a_short_list() {
    let tree = Tree::new();
    tree.write("full.rs", "// xfetch xdata\n");
    tree.write("part.rs", "// fetch\n");
    let rest: Vec<String> = (1..=14).map(|i| format!("w{i:02}")).collect();
    let many = format!("Fetch fetch data {}", rest.join(" "));
    for (phrase, marked) in [
        (many.as_str(), &["part.rs"][..]),
        ("the fetch", &["part.rs"][..]),
        ("data zzz", &[][..]),
    ] {
        let query = default_query(phrase);
        let today = scan(&tree, &query, without_new_order(Limits::default()), 0);
        let out = scan(&tree, &query, Limits::default(), 0);
        assert_eq!(new_ten(&out), marked, "{phrase}");
        assert_eq!(today_order(&out), today_order(&today), "{phrase}");
        assert!(!today_order(&out).is_empty(), "{phrase}");
    }
}
