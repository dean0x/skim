//! Source contracts for graph modules, the I/O boundary and the pool result.
//! Production code must not redirect modules, include source, probe paths or
//! use `dirs`, `libc`, `ignore` or `tempfile` paths or imports.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use tree_sitter::Node;

use rskim_core::{Language, Parser};

use crate::cmd::test_utils::{
    blank_rust_source as blank, names_assignment_variant, rust_source_tokens as tokens,
};

fn has(tokens: &[&str], pattern: &[&str]) -> bool {
    tokens
        .windows(pattern.len())
        .any(|window| window == pattern)
}

const IO_CRATES: &[&str] = &["dirs", "libc", "ignore", "tempfile"];

fn has_path_attribute(source: &[&str]) -> bool {
    let mut brackets = 0;
    for (index, &token) in source.iter().enumerate() {
        if brackets == 0 {
            let before = &source[..index];
            if token == "[" && (before.ends_with(&["#"]) || before.ends_with(&["#", "!"])) {
                brackets = 1;
            }
            continue;
        }
        match token {
            "[" => brackets += 1,
            "]" => brackets -= 1,
            "path" if source.get(index + 1) == Some(&"=") => return true,
            _ => {}
        }
    }
    false
}

fn forbidden(source: &[&str], read_owner: bool) -> Vec<&'static str> {
    let mut violations = Vec::new();
    for word in [
        "File",
        "OpenOptions",
        "read_dir",
        "Command",
        "WalkBuilder",
        "safe_fs",
        "exists",
        "try_exists",
        "is_file",
        "is_dir",
        "is_symlink",
        "metadata",
        "symlink_metadata",
        "read_link",
        "absolute",
    ] {
        if source.contains(&word) {
            violations.push(word);
        }
    }
    if !read_owner {
        for word in [
            "Containment",
            "list_universe_with",
            "canonicalize",
            "current_dir",
        ] {
            if source.contains(&word) {
                violations.push(word);
            }
        }
    }
    for word in ["fs", "process", "gix"] {
        if has(source, &[word, "::"]) || has(source, &["std", "::", word]) {
            violations.push(word);
        }
    }
    for &name in IO_CRATES {
        if has(source, &[name, "::"])
            || has(source, &["use", name])
            || has(source, &["use", "::", name])
            || has(source, &["extern", "crate", name])
        {
            violations.push(name);
        }
    }
    for (index, word) in source.iter().enumerate() {
        if *word != "env" {
            continue;
        }
        let (prefix, from_env) = source.split_at(index);
        if prefix.ends_with(&["std", "::"]) {
            // Exempt this occurrence only, not other env paths in read.rs.
            if !read_owner || !from_env.starts_with(&["env", "::", "current_dir"]) {
                violations.push("std :: env");
            }
        } else if from_env.starts_with(&["env", "::"]) {
            violations.push("env ::");
        }
    }
    if source.split(|token| *token == ";").any(|statement| {
        statement
            .iter()
            .position(|token| *token == "use")
            .is_some_and(|start| {
                statement[start..].contains(&"{")
                    && statement[start..].iter().any(|word| {
                        matches!(*word, "fs" | "process" | "gix" | "env")
                            || IO_CRATES.contains(word)
                    })
            })
    }) {
        violations.push("grouped I/O import");
    }
    for name in [
        "eprint",
        "eprintln",
        "print",
        "println",
        "dbg",
        "debug_log",
        "include",
        "include_str",
        "include_bytes",
    ] {
        if has(source, &[name, "!"]) {
            violations.push(name);
        }
    }
    if has_path_attribute(source) {
        violations.push("path attribute outside a verified local test module");
    }
    if source
        .windows(3)
        .any(|window| matches!(window, ["mod", name, ";"] if name.ends_with("_tests")))
    {
        violations.push("test target in production");
    }
    if names_assignment_variant(source) {
        violations.push("duplicate assignment rule");
    }
    violations
}

fn valid_field_type(source: &[&str]) -> bool {
    let mut inner = source;
    // Strip any enclosing Vec; the type's token count bounds the descent.
    for _ in 0..source.len() {
        match inner {
            ["Vec", "<", rest @ .., ">"] => inner = rest,
            ["Range", "<", number, ">"] | [number]
                if matches!(
                    *number,
                    "u8" | "u16"
                        | "u32"
                        | "u64"
                        | "u128"
                        | "usize"
                        | "i8"
                        | "i16"
                        | "i32"
                        | "i64"
                        | "i128"
                        | "isize"
                ) =>
            {
                return true;
            }
            ["Name" | "Reason"] => return true,
            _ => return false,
        }
    }
    false
}

fn struct_fields(source: &str, name: &str) -> Vec<String> {
    let tree = Parser::new(Language::Rust).unwrap().parse(source).unwrap();
    let root = tree.root_node();
    let mut cursor = root.walk();
    let result: Vec<_> = root
        .named_children(&mut cursor)
        .filter(|node| {
            node.kind() == "struct_item"
                && node
                    .child_by_field_name("name")
                    .is_some_and(|id| &source[id.byte_range()] == name)
        })
        .collect();
    assert_eq!(result.len(), 1, "one {name} struct");
    let body = result[0]
        .child_by_field_name("body")
        .expect("result fields");
    assert_eq!(body.kind(), "field_declaration_list");
    let fields: Vec<_> = body
        .named_children(&mut body.walk())
        .filter(|field| field.kind() == "field_declaration")
        .map(|field| {
            let kind = field.child_by_field_name("type").expect("task field type");
            source[kind.byte_range()].to_owned()
        })
        .collect();
    assert!(!fields.is_empty(), "task result must have named fields");
    fields
}

fn rust_files(graph: &Path) -> BTreeSet<PathBuf> {
    const MAX_ENTRIES: usize = 4096;
    ignore::WalkBuilder::new(graph)
        .standard_filters(false)
        .follow_links(false)
        .build()
        .take(MAX_ENTRIES + 1)
        .enumerate()
        .filter_map(|(index, entry)| {
            assert!(index < MAX_ENTRIES, "too many graph source entries");
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            assert!(
                kind.is_file() || kind.is_dir(),
                "expected a regular file or folder: {:?}",
                entry.path()
            );
            (kind.is_file() && entry.path().extension().is_some_and(|ext| ext == "rs"))
                .then(|| entry.into_path())
        })
        .collect()
}

fn test_file(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.as_encoded_bytes().ends_with(b"_tests.rs"))
}

/// Resolve only top-level external modules with their own exact `cfg(test)`.
/// A literal redirect is relative to the declaring file's folder. An implicit
/// target of `mod.rs` is a sibling; other files own a folder named for their stem.
fn test_module_target<'tree>(
    file: &Path,
    source: &str,
    blanked: &str,
    module: Node<'tree>,
) -> Option<(PathBuf, Option<Node<'tree>>)> {
    if module.kind() != "mod_item" || module.child_by_field_name("body").is_some() {
        return None;
    }
    let mut test_only = false;
    let mut redirect = None;
    for sibling in std::iter::successors(module.prev_named_sibling(), Node::prev_named_sibling)
        .take(module.start_byte())
    {
        match sibling.kind() {
            "line_comment" | "block_comment" => continue,
            "attribute_item" => match tokens(&blanked[sibling.byte_range()]).as_slice() {
                ["#", "[", "cfg", "(", "test", ")", "]"] => test_only = true,
                ["#", "[", "path", "=", "]"] if redirect.is_none() => redirect = Some(sibling),
                _ => {}
            },
            _ => break,
        }
    }
    if !test_only {
        return None;
    }
    let folder = file.parent()?;
    let target = if let Some(redirect) = redirect {
        let literal = redirect.named_child(0)?.child_by_field_name("value")?;
        let name = source[literal.byte_range()]
            .strip_prefix('"')?
            .strip_suffix('"')?;
        let relative = Path::new(name);
        if name.contains('\\')
            || !relative
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
        {
            return None;
        }
        folder.join(relative)
    } else {
        let dir = if file.file_name()? == "mod.rs" {
            folder.to_path_buf()
        } else {
            folder.join(file.file_stem()?)
        };
        let name = module.child_by_field_name("name")?;
        let name = &source[name.byte_range()];
        dir.join(format!("{}.rs", name.strip_prefix("r#").unwrap_or(name)))
    };
    Some((target, redirect))
}

/// Remove only verified test declarations from the token check. Keep their
/// other attributes visible, including any `cfg_attr` with a second redirect.
fn blank_test_modules(
    file: &Path,
    source: &str,
    blanked: String,
    files: &BTreeSet<PathBuf>,
    test_targets: &mut BTreeSet<PathBuf>,
) -> String {
    let tree = Parser::new(Language::Rust).unwrap().parse(source).unwrap();
    let root = tree.root_node();
    let mut checked = blanked.as_bytes().to_vec();
    for module in root.named_children(&mut root.walk()) {
        let Some((target, redirect)) = test_module_target(file, source, &blanked, module) else {
            continue;
        };
        if test_file(&target) && files.contains(&target) {
            test_targets.insert(target);
            checked[module.byte_range()].fill(b' ');
            if let Some(redirect) = redirect {
                checked[redirect.byte_range()].fill(b' ');
            }
        }
    }
    String::from_utf8(checked).unwrap()
}

/// The suffix permits a file to be a test target; only a verified declaration
/// excludes it from the scan. Check source in subfolders as well as at the root.
fn check_production_modules(graph: &Path, mut check: impl FnMut(&Path, &str)) {
    let files = rust_files(graph);
    let mut test_targets = BTreeSet::new();
    for test_files in [false, true] {
        for file in &files {
            if test_file(file) != test_files || test_targets.contains(file) {
                continue;
            }
            let source = fs::read_to_string(file).unwrap();
            let mut blanked = blank(&source);
            if !test_files {
                blanked = blank_test_modules(file, &source, blanked, &files, &mut test_targets);
            }
            check(file.strip_prefix(graph).unwrap(), &blanked);
        }
    }
}

fn check_graph_source(graph: &Path) {
    let mut has_build = false;
    let mut has_read = false;
    let mut has_complete = false;
    check_production_modules(graph, |name, source| {
        let tokens = tokens(source);
        let read_owner = name == Path::new("read.rs");
        let mut violations = forbidden(&tokens, read_owner);
        if name == Path::new("cycles.rs") {
            // The resolver may probe only text keys supplied by the build.
            violations.extend(
                ["join", "Path", "PathBuf", "components"]
                    .into_iter()
                    .filter(|word| tokens.contains(word)),
            );
        }
        assert!(violations.is_empty(), "{name:?}: {violations:?}");
        has_read |= read_owner;
        has_complete |= name == Path::new("complete.rs");
        if name == Path::new("build.rs") {
            has_build = true;
            assert!(
                has(&tokens, &["call_fits_definition", "("]),
                "build.rs must call the shared predicate"
            );
            assert!(
                !has(&tokens, &["fn", "call_fits_definition"]),
                "build.rs must not own a second predicate"
            );
            for field in struct_fields(source, "TaskResult") {
                assert!(
                    valid_field_type(&self::tokens(&field)),
                    "TaskResult field has forbidden type {field}"
                );
            }
        }
    });
    assert!(
        has_build && has_read && has_complete,
        "read.rs, build.rs and complete.rs must be checked"
    );
}

#[test]
fn cycles_contract_rejects_native_path_tokens() {
    for (source, token) in [
        ("fn probe() { path.r#join(arg); }", "join"),
        ("fn probe(_: &std::path::Path) {}", "Path"),
        ("use std::path::PathBuf as Key;", "PathBuf"),
        ("fn probe() { path.components(); }", "components"),
    ] {
        let (_parent, graph) = graph_fixture();
        fs::write(graph.join("cycles.rs"), source).unwrap();
        let failure = std::panic::catch_unwind(|| check_graph_source(&graph)).unwrap_err();
        let message = failure.downcast_ref::<String>().unwrap();
        assert!(
            message.contains(&format!("\"cycles.rs\": [\"{token}\"]")),
            "{message}"
        );
    }
}

#[test]
fn seed_results_cannot_carry_source_text_paths_or_trees() {
    let graph = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cmd/graph");
    let mut checked = false;
    check_production_modules(&graph, |path, source| {
        if path != Path::new("seeds.rs") {
            return;
        }
        checked = true;
        for name in ["SeedScan", "SeedLoss"] {
            for field in struct_fields(source, name) {
                assert!(
                    valid_seed_field_type(&tokens(&field)),
                    "{name} field has forbidden type {field}"
                );
            }
        }
    });
    assert!(checked, "seeds.rs must be checked");
}

#[test]
fn seed_field_contract_rejects_text_and_tree_fields() {
    let source = "struct SeedScan { text: Vec<String>, path: PathBuf, tree: Tree, slice: &'a str }";
    for field in struct_fields(source, "SeedScan") {
        assert!(!valid_seed_field_type(&tokens(&field)), "{field}");
    }
    let source = "struct SeedScan { names: Vec<Name>, stamp: Stamp, bytes: usize, cut: bool }";
    for field in struct_fields(source, "SeedScan") {
        assert!(valid_seed_field_type(&tokens(&field)), "{field}");
    }
}

fn valid_seed_field_type(source: &[&str]) -> bool {
    match source {
        ["Vec", "<", "Name", ">"] | ["Stamp" | "bool" | "Name"] => true,
        [_] if source != ["Reason"] => valid_field_type(source),
        _ => false,
    }
}

#[test]
fn graph_source_enforces_the_read_owner_and_shared_assignment() {
    check_graph_source(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cmd/graph"));
}

#[test]
#[should_panic(expected = "std :: env")]
fn a_nested_module_named_read_is_not_the_read_owner() {
    let root = tempfile::tempdir().unwrap();
    let module = root.path().join("nested");
    fs::create_dir(&module).unwrap();
    fs::write(
        module.join("read.rs"),
        "fn check() { std::env::current_dir(); }",
    )
    .unwrap();
    check_graph_source(root.path());
}

fn graph_fixture() -> (tempfile::TempDir, PathBuf) {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("graph");
    fs::create_dir(&root).unwrap();
    for (name, source) in [
        (
            "build.rs",
            "struct TaskResult { n: u64 } fn check() { call_fits_definition(); }",
        ),
        ("complete.rs", ""),
        ("read.rs", ""),
    ] {
        fs::write(root.join(name), source).unwrap();
    }
    (parent, root)
}

#[test]
#[should_panic(expected = "path attribute")]
fn production_module_cannot_redirect_to_a_file_outside_graph() {
    let (parent, graph) = graph_fixture();
    fs::write(
        parent.path().join("outside.rs"),
        "fn check() { path.exists(); }",
    )
    .unwrap();
    fs::write(
        graph.join("mod.rs"),
        "#[path = \"../outside.rs\"] mod outside;",
    )
    .unwrap();
    check_graph_source(&graph);
}

#[test]
#[should_panic(expected = "path attribute")]
fn a_test_module_cannot_redirect_outside_graph() {
    let (parent, graph) = graph_fixture();
    fs::write(
        parent.path().join("outside_tests.rs"),
        "fn check() { path.exists(); }",
    )
    .unwrap();
    fs::write(
        graph.join("mod.rs"),
        "#[cfg(test)] #[path = \"../outside_tests.rs\"] mod tests;",
    )
    .unwrap();
    check_graph_source(&graph);
}

#[test]
#[should_panic(expected = "path attribute")]
fn a_production_redirect_cannot_load_a_local_test_file() {
    let (_parent, graph) = graph_fixture();
    fs::write(
        graph.join("mod.rs"),
        "#[path = \"read_tests.rs\"] mod tests;",
    )
    .unwrap();
    fs::write(graph.join("read_tests.rs"), "").unwrap();
    check_graph_source(&graph);
}

#[test]
#[should_panic(expected = "path attribute")]
fn a_test_redirect_must_have_a_verified_target() {
    let (_parent, graph) = graph_fixture();
    fs::write(
        graph.join("mod.rs"),
        "#[cfg(test)] #[path = \"missing_tests.rs\"] mod tests;",
    )
    .unwrap();
    check_graph_source(&graph);
}

#[test]
#[should_panic(expected = "path attribute")]
fn a_conditional_path_attribute_cannot_redirect_production_source() {
    let (_parent, graph) = graph_fixture();
    fs::write(
        graph.join("mod.rs"),
        "#[cfg_attr(not(test), path = \"../outside.rs\")] mod outside;",
    )
    .unwrap();
    check_graph_source(&graph);
}

#[test]
#[should_panic(expected = "[\"include\"]")]
fn a_production_module_cannot_include_source() {
    let (_parent, graph) = graph_fixture();
    fs::write(graph.join("mod.rs"), "include!(\"../outside.rs\");").unwrap();
    check_graph_source(&graph);
}

#[cfg(unix)]
#[test]
#[should_panic(expected = "expected a regular file or folder")]
fn a_symlinked_subfolder_is_not_graph_source() {
    let (parent, graph) = graph_fixture();
    let outside = parent.path().join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(outside, graph.join("nested")).unwrap();
    check_graph_source(&graph);
}

#[test]
#[should_panic(expected = "test target in production")]
fn an_unguarded_module_cannot_load_a_verified_test_file() {
    let (_parent, graph) = graph_fixture();
    fs::write(
        graph.join("mod.rs"),
        "#[cfg(test)] #[path = \"read_tests.rs\"] mod tests; mod read_tests;",
    )
    .unwrap();
    fs::write(graph.join("read_tests.rs"), "fn check() { path.exists(); }").unwrap();
    check_graph_source(&graph);
}

#[test]
#[should_panic(expected = "[\"exists\"]")]
fn a_test_suffix_without_a_verified_declaration_does_not_skip_the_scan() {
    let (_parent, graph) = graph_fixture();
    fs::write(
        graph.join("unused_tests.rs"),
        "fn check() { path.exists(); }",
    )
    .unwrap();
    check_graph_source(&graph);
}

#[test]
fn graph_scan_permits_verified_local_test_modules() {
    let (_parent, graph) = graph_fixture();
    fs::write(
        graph.join("mod.rs"),
        "#[path = \"read_tests.rs\"] #[cfg(/* test only */ test)] mod tests; #[cfg(test)] mod other_tests;",
    )
    .unwrap();
    for name in ["read_tests.rs", "other_tests.rs"] {
        fs::write(graph.join(name), "fn check() { path.exists(); }").unwrap();
    }
    check_graph_source(&graph);
}

#[test]
fn source_contract_ignores_comments_strings_and_look_alike_names() {
    let source = r####"
        // std::fs; CallShape::Plain; use std::{env}; exists; try_exists
        /* outer /* std::process */ File OwnMember is_file is_dir is_symlink */
        fn prefs(refs: &str) {
            let text = "use std::fs; File; std::env; metadata; symlink_metadata";
            let raw = br###"std::fs; OpenOptions; env::args_os(); read_link"###;
            let other = r#"std::process; debug_log!(); CallShape::OwnMember"#;
            let quoted = '\'';
            call_fits_definition(shape, method, imports);
            path.exists_in(root);
            std::environment::inspect();
            let build = env!("BUILD_ID");
            let optional = option_env!("BUILD_ID");
            let traversal = Walk::new();
        }
    "####;
    let blanked = blank(source);
    let tokens = tokens(&blanked);
    for word in [
        "refs",
        "prefs",
        "exists_in",
        "environment",
        "env",
        "option_env",
        "Walk",
    ] {
        assert!(tokens.contains(&word), "{word} must survive blanking");
    }
    assert!(forbidden(&tokens, false).is_empty());
}

fn assert_forbidden(source: &str, violation: &str) {
    let blanked = blank(source);
    let tokens = tokens(&blanked);
    for read_owner in [false, true] {
        assert_eq!(
            forbidden(&tokens, read_owner),
            [violation],
            "{source} (read owner: {read_owner})"
        );
    }
}

#[test]
fn source_contract_rejects_exists() {
    assert_forbidden("fn probe() { path.r#exists(); }", "exists");
}

#[test]
fn source_contract_rejects_try_exists() {
    assert_forbidden("fn probe() { path.try_exists(); }", "try_exists");
}

#[test]
fn source_contract_rejects_is_file() {
    assert_forbidden("fn probe() { path.is_file(); }", "is_file");
}

#[test]
fn source_contract_rejects_is_dir() {
    assert_forbidden("fn probe() { path.is_dir(); }", "is_dir");
}

#[test]
fn source_contract_rejects_is_symlink() {
    assert_forbidden("fn probe() { path.is_symlink(); }", "is_symlink");
}

#[test]
fn source_contract_rejects_metadata() {
    assert_forbidden("fn probe() { path.metadata(); }", "metadata");
}

#[test]
fn source_contract_rejects_symlink_metadata() {
    assert_forbidden(
        "fn probe() { path.symlink_metadata(); }",
        "symlink_metadata",
    );
}

#[test]
fn source_contract_rejects_read_link() {
    assert_forbidden("fn probe() { path.read_link(); }", "read_link");
}

#[test]
fn source_contract_rejects_absolute() {
    for source in [
        "fn probe() { std::path::absolute(input); }",
        "use std::path::absolute as full;",
        "use std::{io, path::{absolute as full}};",
    ] {
        assert_forbidden(source, "absolute");
    }
}

#[test]
fn source_contract_rejects_dirs() {
    assert_forbidden("fn probe() { dirs /* path */ :: home_dir(); }", "dirs");
    assert_forbidden("use dirs as local_dirs;", "dirs");
    assert_forbidden("use ::{dirs as local_dirs};", "grouped I/O import");
}

#[test]
fn source_contract_rejects_libc() {
    assert_forbidden(
        "fn probe() { unsafe { libc :: open(input, flags); } }",
        "libc",
    );
    assert_forbidden("use ::libc as ffi;", "libc");
    assert_forbidden("use {libc as ffi};", "grouped I/O import");
}

#[test]
fn source_contract_rejects_ignore() {
    assert_forbidden("fn probe() { ignore :: Walk :: new(root); }", "ignore");
    assert_forbidden("use ignore::Walk;", "ignore");
    assert_forbidden("use {ignore as walk};", "grouped I/O import");
    assert_forbidden("extern crate ignore as walk;", "ignore");
}

#[test]
fn source_contract_rejects_tempfile() {
    assert_forbidden("fn probe() { tempfile :: tempfile(); }", "tempfile");
    assert_forbidden("use tempfile as scratch;", "tempfile");
    assert_forbidden("use {tempfile as scratch};", "grouped I/O import");
}

#[test]
fn source_contract_rejects_env_path() {
    assert_forbidden("fn probe() { env /* path */ :: args_os(); }", "env ::");
}

#[test]
fn source_contract_rejects_std_env_import() {
    assert_forbidden("use std :: env as local_env;", "std :: env");
}

#[test]
fn source_contract_rejects_grouped_env_import() {
    assert_forbidden("use std::{io, env as local_env};", "grouped I/O import");
}

#[test]
fn source_contract_allows_current_dir_only_with_std_env_in_read_owner() {
    let qualified = blank("fn root() { std::env::current_dir(); }");
    let qualified = tokens(&qualified);
    assert!(forbidden(&qualified, true).is_empty());
    assert_eq!(forbidden(&qualified, false), ["current_dir", "std :: env"]);

    let mixed =
        blank("fn root() { std::env::current_dir(); env::current_dir(); std::env::args_os(); }");
    assert_eq!(forbidden(&tokens(&mixed), true), ["env ::", "std :: env"]);
}

#[test]
fn source_contract_rejects_assignment_variant_references() {
    for source in [
        "fn fits() { shape == CallShape::Plain && !method && imports == 0; }",
        "fn fits() { shape == CallShape /* path */ :: r#OwnMember && method; }",
        "use CallShape::{Other, Plain as Free};",
        "fn fits() { shape == OwnMember; }",
    ] {
        assert_eq!(
            forbidden(&tokens(&blank(source)), false),
            ["duplicate assignment rule"],
            "{source}"
        );
    }
}

#[test]
fn source_contract_rejects_grouped_imports_and_unapproved_task_types() {
    for source in [
        "use std::{io, fs};",
        "use std::{fs as disk, io};",
        "use std::{io, process as proc};",
    ] {
        assert!(
            !forbidden(&tokens(&blank(source)), true).is_empty(),
            "{source}"
        );
    }
    for kind in [
        "String",
        "&str",
        "Tree",
        "Read",
        "Labels",
        "Box<str>",
        "Vec<Vec<Box<str>>>",
        "Vec<other::Name>",
    ] {
        assert!(!valid_field_type(&tokens(kind)), "{kind}");
    }
    for kind in ["Name", "u64", "Reason", "Vec<Name>", "Vec<Range<usize>>"] {
        assert!(valid_field_type(&tokens(kind)), "{kind}");
    }
}
