//! Source contracts for the graph I/O boundary and the pool result.

use std::fs;
use std::path::Path;

use regex::Regex;
use rskim_core::{Language, Parser};

/// Use the Rust grammar for nested comments, escaped strings and raw strings.
/// Preserve offsets so the type check can still read the original field node.
fn blank(source: &str) -> String {
    let tree = Parser::new(Language::Rust).unwrap().parse(source).unwrap();
    let mut bytes = source.as_bytes().to_vec();
    let root = tree.root_node();
    let mut cursor = root.walk();
    let mut descend = true;
    for _ in 0..=2 * root.descendant_count() {
        if descend {
            let node = cursor.node();
            let skip = matches!(
                node.kind(),
                "line_comment"
                    | "block_comment"
                    | "string_literal"
                    | "raw_string_literal"
                    | "char_literal"
            );
            if skip {
                bytes[node.byte_range()].fill(b' ');
            } else if cursor.goto_first_child() {
                continue;
            }
        }
        if cursor.goto_next_sibling() {
            descend = true;
        } else if cursor.goto_parent() {
            descend = false;
        } else {
            return String::from_utf8(bytes).unwrap();
        }
    }
    panic!("Rust source cursor did not finish");
}

fn tokens(source: &str) -> Vec<&str> {
    let token = std::sync::LazyLock::force(&TOKEN);
    token.find_iter(source).map(|m| m.as_str()).collect()
}

static TOKEN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
    Regex::new(r"(?:r#)?[\p{XID_Start}_][\p{XID_Continue}]*|::|[^\s]").unwrap()
});

fn has(tokens: &[&str], pattern: &[&str]) -> bool {
    tokens
        .windows(pattern.len())
        .any(|window| window == pattern)
}

fn forbidden(source: &[&str], read_owner: bool) -> Vec<&'static str> {
    let mut violations = Vec::new();
    let normalized: Vec<_> = source
        .iter()
        .map(|token| token.strip_prefix("r#").unwrap_or(token))
        .collect();
    let source = normalized.as_slice();
    for word in [
        "File",
        "OpenOptions",
        "read_dir",
        "Command",
        "WalkBuilder",
        "safe_fs",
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
    if source.split(|token| *token == ";").any(|statement| {
        statement
            .iter()
            .position(|token| *token == "use")
            .is_some_and(|start| {
                statement[start..].contains(&"{")
                    && statement[start..]
                        .iter()
                        .any(|word| matches!(*word, "fs" | "process" | "gix"))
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
    if has(source, &["(", "CallShape", "::", "Plain", ",", "false"]) {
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

#[test]
fn graph_source_enforces_the_read_owner_and_shared_assignment() {
    let graph = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cmd/graph");
    let mut has_build = false;
    let mut has_read = false;
    let mut has_complete = false;
    for entry in fs::read_dir(graph).unwrap() {
        let path = entry.unwrap().path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.ends_with(".rs") || name.ends_with("_tests.rs") {
            continue;
        }
        let source = blank(&fs::read_to_string(&path).unwrap());
        let tokens = tokens(&source);
        let violations = forbidden(&tokens, name == "read.rs");
        assert!(violations.is_empty(), "{name}: {violations:?}");
        if name == "read.rs" {
            has_read = true;
        }
        if name == "complete.rs" {
            has_complete = true;
        }
        if name == "build.rs" {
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
fn source_contract_ignores_comments_strings_and_look_alike_names() {
    let source = r####"
        // std::fs
        /* outer /* std::process */ File */
        fn prefs(refs: &str) {
            let text = "use std::fs; File";
            let raw = br###"std::fs; OpenOptions"###;
            let other = r#"std::process; debug_log!()"#;
            let quoted = '\'';
        }
    "####;
    let blanked = blank(source);
    let tokens = tokens(&blanked);
    assert!(tokens.contains(&"refs") && tokens.contains(&"prefs"));
    assert!(forbidden(&tokens, false).is_empty());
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
