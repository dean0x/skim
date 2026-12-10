//! Source contracts for the graph I/O boundary and the pool result.

use std::fs;
use std::path::Path;

use rskim_core::{Language, Parser};

use crate::cmd::test_utils::{
    blank_rust_source as blank, names_assignment_variant, rust_source_tokens as tokens,
};

fn has(tokens: &[&str], pattern: &[&str]) -> bool {
    tokens
        .windows(pattern.len())
        .any(|window| window == pattern)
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
                    && statement[start..]
                        .iter()
                        .any(|word| matches!(*word, "fs" | "process" | "gix" | "env"))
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
        "include_str",
        "include_bytes",
    ] {
        if has(source, &[name, "!"]) {
            violations.push(name);
        }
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

fn task_fields(source: &str) -> Vec<String> {
    let tree = Parser::new(Language::Rust).unwrap().parse(source).unwrap();
    let root = tree.root_node();
    let mut cursor = root.walk();
    let result: Vec<_> = root
        .named_children(&mut cursor)
        .filter(|node| {
            node.kind() == "struct_item"
                && node
                    .child_by_field_name("name")
                    .is_some_and(|name| &source[name.byte_range()] == "TaskResult")
        })
        .collect();
    assert_eq!(result.len(), 1, "one task result struct");
    let body = result[0]
        .child_by_field_name("body")
        .expect("task result fields");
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

/// Check every production module, even when a new module sits in a subfolder.
/// Only the read owner at the root has the current-directory exception.
fn production_modules(graph: &Path) -> impl Iterator<Item = std::path::PathBuf> {
    ignore::WalkBuilder::new(graph)
        .standard_filters(false)
        .follow_links(false)
        .build()
        .map(Result::unwrap)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "rs"))
        .filter(|entry| !entry.file_name().as_encoded_bytes().ends_with(b"_tests.rs"))
        .map(|entry| {
            assert!(
                entry.file_type().unwrap().is_file(),
                "expected a source file: {:?}",
                entry.path()
            );
            entry.into_path()
        })
}

fn check_graph_source(graph: &Path) {
    let mut has_build = false;
    let mut has_read = false;
    let mut has_complete = false;
    for path in production_modules(graph) {
        let name = path.strip_prefix(graph).unwrap();
        let source = blank(&fs::read_to_string(&path).unwrap());
        let tokens = tokens(&source);
        let read_owner = name == Path::new("read.rs");
        let violations = forbidden(&tokens, read_owner);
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
            for field in task_fields(&source) {
                assert!(
                    valid_field_type(&self::tokens(&field)),
                    "TaskResult field has forbidden type {field}"
                );
            }
        }
    }
    assert!(
        has_build && has_read && has_complete,
        "read.rs, build.rs and complete.rs must be checked"
    );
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
        }
    "####;
    let blanked = blank(source);
    let tokens = tokens(&blanked);
    for word in ["refs", "prefs", "exists_in", "environment"] {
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
