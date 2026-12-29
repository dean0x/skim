//! Tests of the role rules: the agreement with the role oracle of the
//! scoreboard, and the rules one by one.
//!
//! The oracle (`rskim_oracle::roles`) restates, from the grammars alone, the
//! lines where a name is defined, called and imported. The agreement test reads
//! every word of one fixture per oracle language and compares the oracle with
//! the role the engine gives each occurrence ([`Labels::role`]): the lines with
//! a `def`, a `call` and an `import` role must be the oracle's lines.
//!
//! The two must agree line for line. Ruby is not an oracle language: its calls
//! have a test of their own, as have the languages the oracle does not cover.
//!
//! Run with `--nocapture` to print the agreement per language.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};

use rskim_core::{AstWalkConfig, Language};
use rskim_oracle::roles::{RoleSites, role_sites};
use rskim_oracle::structural::OracleLang;

use crate::cmd::test_utils::{blank_rust_source, names_assignment_variant, rust_source_tokens};

use super::{
    CallShape, CallSite, CallSites, Holder, Labelling, Labels, NameCap, Parts, Role, Unlabelled,
    UseRole, declaration_keywords, has_declaration_keyword, is_callee, is_identifier,
    is_import_node, is_macro_argument_callee, is_partial, node_at,
};

fn below_import(node: tree_sitter::Node<'_>, lang: Language) -> bool {
    std::iter::successors(Some(node), |node| node.parent())
        .take(super::MAX_IMPORT_HOPS)
        .any(|node| is_import_node(node, lang))
}

#[test]
fn called_names_keep_every_callee_shape_whose_name_holds_a_word() {
    let cases = [
        (
            Language::Rust,
            "rs",
            "fn run() { readLock(); self.readLock(); Self::readLock(); Type::readLock(); other.readLock(); readLock!(); readLock::<u8>(); }",
        ),
        (
            Language::TypeScript,
            "ts",
            "readLock(); this.readLock(); other.readLock(); new readLock(); readLock<string>();",
        ),
        (
            Language::JavaScript,
            "js",
            "readLock(); this.readLock(); other.readLock(); new readLock();",
        ),
        (
            Language::Python,
            "py",
            "readLock()\nself.readLock()\nother.readLock()\n",
        ),
        (
            Language::Go,
            "go",
            "package p\nfunc run() { readLock(); self.readLock(); other.readLock() }",
        ),
        (Language::C, "c", "void run() { readLock(); }"),
    ];
    for (lang, ext, source) in cases {
        // Select each shape in isolation, so deduplication cannot hide a miss.
        let starts: Vec<_> = source.match_indices("readLock").map(|(i, _)| i).collect();
        for start in starts {
            let mut one = source.to_owned();
            for (i, _) in source
                .match_indices("readLock")
                .filter(|(i, _)| *i != start)
            {
                one.replace_range(i..i + 8, "readElse");
            }
            let labels = Labels::new(&one, lang, ext).unwrap();
            let names = labels.called_names(
                &one,
                |n| super::super::matcher::name_holds_word(n, "lock"),
                super::NameCap {
                    count: 32,
                    bytes: 256,
                },
            );
            assert_eq!(
                names.kept,
                [super::CalledName {
                    name: "readLock".into(),
                    line: 1 + source[..start].bytes().filter(|b| *b == b'\n').count() as u32
                }],
                "{lang:?}: {one}"
            );
        }
    }
    let source = "const readLock = 1; readLock; holder.readLock; readLockArg(readLock); // readLock()\n\"readLock()\";";
    let labels = Labels::new(source, Language::JavaScript, "js").unwrap();
    assert!(
        labels
            .called_names(
                source,
                |n| n == "readLock",
                super::NameCap {
                    count: 32,
                    bytes: 256
                }
            )
            .kept
            .is_empty()
    );
}

#[test]
fn qualified_calls_share_the_bare_name_quota_and_ignore_scope_words() {
    let scope = "A".repeat(300);
    let source = format!(
        "fn run() {{\n Self::readLock();\n Type::readLock();\n Type::readLock();\n readLock();\n Module::Type::readLock();\n {scope}::readLock();\n Other::writeLock();\n Lock::unrelated();\n}}"
    );
    let labels = Labels::new(&source, Language::Rust, "rs").unwrap();
    let names = labels.called_names(
        &source,
        |n| super::super::matcher::name_holds_word(n, "lock"),
        super::NameCap {
            count: 2,
            bytes: 256,
        },
    );
    assert_eq!(
        names
            .kept
            .iter()
            .map(|name| (name.name.as_str(), name.line))
            .collect::<Vec<_>>(),
        [("readLock", 2), ("writeLock", 8)]
    );
    assert_eq!(names.dropped, 0);
    assert_eq!(names.long_names, 0);
}

#[test]
fn comment_evidence_uses_pinned_tree_shapes() {
    assert_rust_comment_tree();
    assert_python_docstring_tree();
    assert_typescript_comment_tree();
    assert_go_comment_tree();
}

fn comment_tree_declaration<'a>(labels: &'a Labels, name: &str) -> tree_sitter::Node<'a> {
    let Parts::Code { tree, decls, .. } = &labels.parts else {
        panic!("expected code declarations");
    };
    assert!(!tree.root_node().has_error(), "fixture for {name}");
    let decl = decls.iter().find(|decl| decl.name == name).expect(name);
    super::declaration_node(decl, tree).expect(name)
}

fn assert_rust_comment_tree() {
    let source = "//! inner line
/*! inner block */
/** outer block */
/// first
/// second
#[cfg(
    test
)]
fn sample() {}
";
    let labels = Labels::new(source, Language::Rust, "rs").unwrap();
    let function = comment_tree_declaration(&labels, "sample");
    assert_eq!(function.kind(), "function_item");

    let root = function.parent().unwrap();
    let mut cursor = root.walk();
    let mut siblings = root.named_children(&mut cursor);
    // A doc line includes its LF. A doc block ends after its close marker.
    for (kind, field, end) in [
        ("line_comment", "inner", (1, 0)),
        ("block_comment", "inner", (1, 18)),
        ("block_comment", "outer", (2, 18)),
        ("line_comment", "outer", (4, 0)),
        ("line_comment", "outer", (5, 0)),
    ] {
        let comment = siblings.next().unwrap();
        assert_eq!(comment.kind(), kind);
        let marker = if field == "inner" {
            "inner_doc_comment_marker"
        } else {
            "outer_doc_comment_marker"
        };
        assert_eq!(comment.child_by_field_name(field).unwrap().kind(), marker);
        assert_eq!(
            comment.child_by_field_name("doc").unwrap().kind(),
            "doc_comment"
        );
        let point = comment.end_position();
        assert_eq!((point.row, point.column), end, "{comment:?}");
    }
    let attribute = siblings.next().unwrap();
    assert_eq!(attribute.kind(), "attribute_item");
    assert_eq!(
        (attribute.start_position().row, attribute.end_position().row),
        (5, 7)
    );
    assert_eq!(siblings.next(), Some(function));
}

fn python_expression_value(statement: tree_sitter::Node<'_>) -> tree_sitter::Node<'_> {
    assert_eq!(statement.kind(), "expression_statement");
    statement.named_child(0).unwrap()
}

fn assert_python_docstring_tree() {
    let source = r#"@trace
def sample():
    # before docstring
    "docstring"
    f"literal"
    f"hello {name}"
    b"bytes"
    "joined" "string"

class Example:
    "docstring"
"#;
    let labels = Labels::new(source, Language::Python, "py").unwrap();
    let function = comment_tree_declaration(&labels, "sample");
    let class = comment_tree_declaration(&labels, "Example");
    let wrapper = function.parent().unwrap();
    assert_eq!(wrapper.kind(), "decorated_definition");
    assert_eq!(wrapper.named_child(0).unwrap().kind(), "decorator");
    assert_eq!(wrapper.child_by_field_name("definition"), Some(function));

    for (node, kind) in [
        (function, "function_definition"),
        (class, "class_definition"),
    ] {
        assert_eq!(node.kind(), kind);
        let body = node.child_by_field_name("body").unwrap();
        assert_eq!(body.kind(), "block");
        let first = body
            .named_children(&mut body.walk())
            .find(|node| node.kind() != "comment")
            .unwrap();
        assert_eq!(python_expression_value(first).kind(), "string");
    }

    let body = function.child_by_field_name("body").unwrap();
    assert_eq!(body.prev_named_sibling().unwrap().kind(), "comment");
    let mut cursor = body.walk();
    let mut statements = body.named_children(&mut cursor).skip(1);
    for (prefix, has_interpolation) in [("f\"", false), ("f\"", true), ("b\"", false)] {
        let string = python_expression_value(statements.next().unwrap());
        assert_eq!(string.kind(), "string");
        let start = string.named_child(0).unwrap();
        assert_eq!(start.kind(), "string_start");
        assert_eq!(&source[start.byte_range()], prefix);
        assert_eq!(
            string
                .named_children(&mut string.walk())
                .any(|node| node.kind() == "interpolation"),
            has_interpolation
        );
    }
    let joined = python_expression_value(statements.next().unwrap());
    assert_eq!(joined.kind(), "concatenated_string");
    assert_eq!(joined.named_child_count(), 2);
    assert!(
        joined
            .named_children(&mut joined.walk())
            .all(|node| node.kind() == "string")
    );
}

fn assert_typescript_comment_tree() {
    let source = "class Example {
    // method docs
    @trace
    run() {}
}
/* export docs */
export const
    sample = () => {};
";
    let labels = Labels::new(source, Language::TypeScript, "ts").unwrap();
    let method = comment_tree_declaration(&labels, "run");
    assert_eq!(method.kind(), "method_definition");
    let decorator = method.prev_named_sibling().unwrap();
    assert_eq!(decorator.kind(), "decorator");
    let class_body = method.parent().unwrap();
    assert_eq!(class_body.kind(), "class_body");
    assert_eq!(class_body.child_by_field_name("decorator"), Some(decorator));
    assert_eq!(decorator.prev_named_sibling().unwrap().kind(), "comment");

    let variable = comment_tree_declaration(&labels, "sample");
    assert_eq!(variable.kind(), "variable_declarator");
    let lexical = variable.parent().unwrap();
    assert_eq!(lexical.kind(), "lexical_declaration");
    assert_eq!(lexical.field_name_for_named_child(0), None);
    let export = lexical.parent().unwrap();
    assert_eq!(export.kind(), "export_statement");
    assert_eq!(export.child_by_field_name("declaration"), Some(lexical));
    assert_eq!(export.prev_named_sibling().unwrap().kind(), "comment");
    assert_eq!(
        (export.start_position().row, variable.start_position().row),
        (6, 7)
    );
}

fn assert_go_comment_tree() {
    let source = "package p\n// type docs\ntype\nSample struct{}\n";
    let labels = Labels::new(source, Language::Go, "go").unwrap();
    let spec = comment_tree_declaration(&labels, "Sample");
    assert_eq!(spec.kind(), "type_spec");
    let declaration = spec.parent().unwrap();
    assert_eq!(declaration.kind(), "type_declaration");
    assert_eq!(declaration.field_name_for_named_child(0), None);
    assert_eq!(declaration.prev_named_sibling().unwrap().kind(), "comment");
    assert_eq!(
        (declaration.start_position().row, spec.start_position().row),
        (2, 3)
    );
}

#[test]
fn best_word_declaration_counts_named_code_declarations() {
    let cases = [
        (Language::Rust, "rs", "fn fetch_data() {}", "fetch_data"),
        (Language::Rust, "rs", "struct FetchData;", "FetchData"),
        (Language::Rust, "rs", "enum FetchData { V }", "FetchData"),
        (Language::Rust, "rs", "trait FetchData {}", "FetchData"),
        (
            Language::Rust,
            "rs",
            "const FETCH_DATA: u8 = 0;",
            "FETCH_DATA",
        ),
        (
            Language::TypeScript,
            "ts",
            "type FetchData = string;",
            "FetchData",
        ),
        (
            Language::JavaScript,
            "js",
            "class FetchData {}",
            "FetchData",
        ),
        (Language::Python, "py", "class FetchData: pass", "FetchData"),
        (
            Language::Go,
            "go",
            "package p\nconst FetchData = 0",
            "FetchData",
        ),
    ];
    for (lang, ext, source, expected) in cases {
        let labels = Labels::new(source, lang, ext).unwrap();
        let scored = labels.word_definitions(source, &["fetch", "DATA"], super::MAX_NAME_BYTES);
        let best = scored.best_word_declaration().expect(source);

        assert_eq!(
            (best.site.name.as_str(), scored.rank_name_words),
            (expected, 2)
        );
    }
}

#[test]
fn best_word_declaration_skips_excluded_kinds() {
    let cases = [
        (Language::Rust, "rs", "struct S { fetch_data: u8 }"),
        (Language::Rust, "rs", "enum E { FetchData }"),
        (Language::Rust, "rs", "mod fetch_data {}"),
        (Language::TypeScript, "ts", "namespace FetchData {}"),
        (Language::Ruby, "rb", "module FetchData; end"),
        (Language::Cpp, "cpp", "namespace FetchData {}"),
        (Language::CSharp, "cs", "namespace FetchData {}"),
        (Language::C, "c", "int fetch_data(void) { return 0; }"),
        (Language::Cpp, "cpp", "int fetch_data() { return 0; }"),
        (Language::Python, "py", "fetch_data = 1"),
        (Language::Go, "go", "package p\ntype FetchData = int"),
    ];
    for (lang, ext, source) in cases {
        let labels = Labels::new(source, lang, ext).unwrap();
        assert!(
            labels
                .word_definitions(source, &["fetch", "data"], super::MAX_NAME_BYTES)
                .best_word_declaration()
                .is_none(),
            "{source}"
        );
    }
}

#[test]
fn best_word_declaration_counts_case_variants_once_and_needs_two_words() {
    let source = "struct FetchData;";
    let labels = Labels::new(source, Language::Rust, "rs").unwrap();
    for words in [&["fetch"][..], &["fetch", "FETCH"]] {
        assert!(
            labels
                .word_definitions(source, words, super::MAX_NAME_BYTES)
                .best_word_declaration()
                .is_none()
        );
    }
    let found = labels.word_definitions(source, &["fetch", "FETCH", "data"], super::MAX_NAME_BYTES);
    assert_eq!(found.rank_name_words, 2);
}

#[test]
fn best_word_declaration_uses_most_words_then_earliest_name_line() {
    let source = "fn fetch_data() {}\nfn\nfetch_data_lock() {}\nfn data_lock_fetch() {}\n";
    let labels = Labels::new(source, Language::Rust, "rs").unwrap();
    let scored = labels.word_definitions(source, &["fetch", "data", "lock"], super::MAX_NAME_BYTES);
    let best = scored.best_word_declaration().unwrap();
    assert_eq!(
        (
            best.site.name.as_str(),
            scored.rank_name_words,
            best.site.first_line,
            best.site.line,
            best.site.end_line
        ),
        ("fetch_data_lock", 3, 2, 3, 3)
    );
}

#[test]
fn best_word_declaration_uses_name_order_when_node_order_differs() {
    let source = "@wrap(() => { function fetchData() {} })\nclass DataFetch {}";
    let labels = Labels::new(source, Language::TypeScript, "ts").unwrap();
    let Parts::Code { decls, .. } = &labels.parts else {
        panic!("expected code declarations");
    };
    let names: Vec<_> = decls.iter().map(|decl| decl.name.as_str()).collect();
    assert_eq!(names, ["DataFetch", "fetchData"]);

    let best = labels
        .word_definitions(source, &["fetch", "data"], super::MAX_NAME_BYTES)
        .best_word_declaration()
        .unwrap();

    assert_eq!((best.site.name.as_str(), best.site.line), ("fetchData", 1));
}

#[test]
fn best_word_declaration_counts_overlong_names_before_testing_their_words() {
    let suffix = "x".repeat(super::MAX_NAME_BYTES + 1);
    let source =
        format!("fn fetch_data_lock_{suffix}() {{}}\nstruct {suffix};\nstruct FetchData;\n");
    let labels = Labels::new(&source, Language::Rust, "rs").unwrap();
    let found = labels.word_definitions(&source, &["fetch", "data", "lock"], super::MAX_NAME_BYTES);
    assert_eq!(found.long_names, 2);
    assert_eq!(
        found.best_word_declaration().unwrap().site.name,
        "FetchData"
    );
}

#[test]
fn word_declarations_keep_callable_kinds_only() {
    let cases = [
        (
            Language::Rust,
            "rs",
            "type LockAlias = u8; enum LockEnum { LockVariant } struct LockType { lockField: u8 } trait T { fn lockSignature(&self); } fn lockRun() {}",
            vec!["lockSignature", "lockRun"],
        ),
        (
            Language::TypeScript,
            "ts",
            "type LockAlias = string; enum LockEnum { LockVariant } class LockClass { lockField = 1; lockMethod() {} } function lockRun() {} function* lockGenerator() {} declare function lockSignature(): void;",
            vec!["lockMethod", "lockRun", "lockGenerator", "lockSignature"],
        ),
        (
            Language::JavaScript,
            "js",
            "class LockClass { lockField = 1; lockMethod() {} } function lockRun() {} function* lockGenerator() {}",
            vec!["lockMethod", "lockRun", "lockGenerator"],
        ),
        (
            Language::Python,
            "py",
            "class LockClass:\n def lockMethod(self): pass\ndef lockRun(): pass\nlockValue = 1\n",
            vec!["lockMethod", "lockRun"],
        ),
        (
            Language::Go,
            "go",
            "package p\ntype LockType struct { lockField int }\nfunc lockRun() {}\nfunc (t LockType) lockMethod() {}",
            vec!["lockRun", "lockMethod"],
        ),
        (
            Language::Java,
            "java",
            "class LockClass { int lockField; void lockMethod() {} }",
            vec!["lockMethod"],
        ),
    ];
    for (lang, ext, source, expected) in cases {
        let labels = Labels::new(source, lang, ext).unwrap();
        let defs = labels.word_declarations(
            |n| super::super::matcher::name_holds_word(n, "lock"),
            super::NameCap {
                count: 64,
                bytes: 256,
            },
        );
        assert_eq!(
            defs.kept
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            expected,
            "{lang:?}"
        );
    }
}

#[test]
fn an_arrow_function_const_is_callable_and_a_plain_const_is_not() {
    let source = "const lockArrow = () => 1;\nconst lockFunction = function() {};\nconst lockGenerator = function*() {};\nconst lockPlain = 1;\nfunction\nlockRun() {\n return 1;\n}\n";
    let labels = Labels::new(source, Language::TypeScript, "ts").unwrap();
    let defs = labels.word_declarations(
        |n| super::super::matcher::name_holds_word(n, "lock"),
        super::NameCap {
            count: 64,
            bytes: 256,
        },
    );
    assert_eq!(
        defs.kept
            .iter()
            .map(|d| (d.name.as_str(), d.line, d.first_line, d.end_line))
            .collect::<Vec<_>>(),
        [
            ("lockArrow", 1, 1, 1),
            ("lockFunction", 2, 2, 2),
            ("lockGenerator", 3, 3, 3),
            ("lockRun", 6, 5, 8)
        ]
    );
}

#[test]
fn seed_scan_keeps_names_when_a_capped_walk_refuses_graph_labels() {
    let source = format!(
        "fn run() {{ {}work();{} }}",
        "{".repeat(510),
        "}".repeat(510)
    );

    assert!(matches!(
        Labels::for_graph(&source, Language::Rust, "rs"),
        Err(Unlabelled::WalkCap)
    ));
    let scan = Labels::seed_scan(&source, Language::Rust, "rs").unwrap();
    assert!(scan.truncated);
    assert!(!scan.syntax_error);
    assert_eq!(scan.names, ["run"]);
}

#[test]
fn seed_scan_keeps_the_parser_input_guard() {
    let source = format!("{}text\n", "> ".repeat(1024));
    assert!(matches!(
        Labels::seed_scan(&source, Language::Markdown, "md"),
        Err(Unlabelled::ParseFailed)
    ));
}

#[test]
fn a_capped_declaration_walk_refuses_labels_before_name_links() {
    let source = format!(
        "fn run() {{ {}readLock();{} }}",
        "{".repeat(510),
        "}".repeat(510)
    );
    assert!(matches!(
        Labels::new(&source, Language::Rust, "rs"),
        Err(Unlabelled::WalkCap)
    ));
}

/// Require a call to the exact name inside each caller, not a mention in prose.
fn assert_shared_calls(source: &str, callee: &str, callers: &[&str]) {
    let labels = Labels::new(source, Language::Rust, "rs").unwrap();
    let super::Parts::Code { tree, .. } = &labels.parts else {
        panic!("expected Rust source");
    };
    for &caller in callers {
        assert!(
            source.match_indices(callee).any(|(start, name)| {
                let Some(token) = super::node_at(tree, start) else {
                    return false;
                };
                token.byte_range() == (start..start + name.len())
                    && token.parent().is_some_and(|call| {
                        call.kind() == "call_expression"
                            && call.child_by_field_name("function") == Some(token)
                    })
                    && labels.holder(start).is_some_and(|h| h.name == caller)
            }),
            "{caller} must call {callee}"
        );
    }
}

#[test]
fn search_uses_a_shared_call_shape_decision() {
    assert_shared_calls(
        include_str!("roles.rs"),
        "decide_call_shape",
        &["call_shape"],
    );
}

#[test]
fn search_assigns_after_collection_with_one_full_input_predicate() {
    let (production, _) = include_str!("scan.rs")
        .split_once("\n#[cfg(test)]")
        .expect("scan.rs ends with its test module");
    assert_shared_calls(production, "call_fits_definition", &["collect_lines"]);

    let production = blank_rust_source(production);
    let anchor = "fn call_fits_definition(";
    assert_eq!(production.matches(anchor).count(), 1);
    let (before, predicate_and_after) = production
        .split_once(anchor)
        .expect("scan.rs has the shared predicate");
    let (predicate, after) = predicate_and_after
        .split_once("\n}\n")
        .expect("the shared predicate has a closing brace");
    let signature = predicate.split_once('{').expect("predicate body").0;
    let compact = |source: &str| -> String {
        source
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .flat_map(str::chars)
            .filter(|c| !c.is_whitespace())
            .collect()
    };
    assert_eq!(
        compact(signature).replace(",)", ")"),
        "shape:CallShape,is_method:bool,imports_of_name:u64)->bool"
    );
    for outside_body in [before, signature, after] {
        assert!(
            !names_assignment_variant(&rust_source_tokens(outside_body)),
            "scan.rs names an assignment variant outside call_fits_definition"
        );
    }
}

#[test]
fn the_call_shape_is_plain_own_member_or_other_per_language() {
    use super::CallShape::{Other, OwnMember, Plain};
    let cases = [
        (
            Language::Rust,
            "rs",
            "fn run() { ping(); self.ping(); Self::ping(); Type::ping(); other.ping(); ping!(); ping::<u8>(); wrap!(ping()); }",
            vec![
                Plain, OwnMember, OwnMember, Other, Other, Other, Other, Other,
            ],
        ),
        (
            Language::TypeScript,
            "ts",
            "ping(); this.ping(); other.ping(); new ping(); ping<string>();",
            vec![Plain, OwnMember, Other, Other, Other],
        ),
        (
            Language::JavaScript,
            "js",
            "ping(); this.ping(); other.ping(); new ping();",
            vec![Plain, OwnMember, Other, Other],
        ),
        (
            Language::Python,
            "py",
            "ping()\nself.ping()\nother.ping()\n",
            vec![Plain, OwnMember, Other],
        ),
        (
            Language::Go,
            "go",
            "package p\nfunc run() { ping(); self.ping(); other.ping() }",
            vec![Plain, Other, Other],
        ),
        (Language::C, "c", "void run() { ping(); }", vec![Other]),
    ];
    for (lang, ext, source, expected) in cases {
        let labels = Labels::new(source, lang, ext).unwrap();
        let actual: Vec<_> = source
            .match_indices("ping")
            .map(|(start, _)| {
                let (shape, name) = labels.call_shape(source, start);
                if shape != Other {
                    assert_eq!(name, Some("ping"));
                }
                shape
            })
            .collect();
        assert_eq!(actual, expected, "{lang:?}");
    }
}

#[test]
fn a_single_callable_definition_needs_exactly_one_declaration_of_the_name() {
    for source in [
        "fn ping() {}",
        "trait T { fn ping(&self); }",
        "fn\nping() {}",
    ] {
        let labels = Labels::new(source, Language::Rust, "rs").unwrap();
        let def = labels.single_callable_def(|name| name == "ping").unwrap();
        assert_eq!(def.name, "ping");
        assert_eq!(def.line, if source.starts_with("fn\n") { 2 } else { 1 });
    }
    for source in [
        "fn ping() {} fn ping() {}",
        "fn ping() {} struct T { ping: u8 }",
        "type ping = u8;",
        "const ping: u8 = 1;",
    ] {
        let labels = Labels::new(source, Language::Rust, "rs").unwrap();
        assert!(
            labels.single_callable_def(|name| name == "ping").is_none(),
            "{source}"
        );
    }
    for (source, callable) in [
        ("function ping() {}", true),
        ("function* ping() {}", true),
        ("declare function ping(): void;", true),
        ("const ping = () => 1;", true),
        ("const ping = function() {};", true),
        ("const ping = function*() {};", true),
        ("const ping = 1;", false),
        ("type ping = string;", false),
    ] {
        let labels = Labels::new(source, Language::TypeScript, "ts").unwrap();
        assert_eq!(
            labels.single_callable_def(|name| name == "ping").is_some(),
            callable,
            "{source}"
        );
    }
}

#[test]
fn the_method_test_reads_impl_trait_class_and_method_kinds() {
    let cases = [
        (Language::Rust, "rs", "impl T { fn ping(&self) {} }", true),
        (Language::Rust, "rs", "trait T { fn ping(&self); }", true),
        (Language::Rust, "rs", "mod t { fn ping() {} }", false),
        (Language::TypeScript, "ts", "class T { ping() {} }", true),
        (Language::TypeScript, "ts", "function ping() {}", false),
        (Language::JavaScript, "js", "class T { ping() {} }", true),
        (Language::JavaScript, "js", "function ping() {}", false),
        (
            Language::Python,
            "py",
            "class T:\n def ping(self): pass\n",
            true,
        ),
        (Language::Python, "py", "def ping(): pass", false),
        // A function scope gives a nested declaration no class container.
        (
            Language::Python,
            "py",
            "def outer():\n def ping(): pass\n",
            false,
        ),
        (Language::Go, "go", "package p\nfunc (t T) ping() {}", true),
        (Language::Go, "go", "package p\nfunc ping() {}", false),
    ];
    for (lang, ext, source, expected) in cases {
        let labels = Labels::new(source, lang, ext).unwrap();
        assert_eq!(
            labels
                .single_callable_def(|name| name == "ping")
                .unwrap()
                .is_method,
            expected,
            "{source}"
        );
    }
}

// ============================================================================
// Fixtures
// ============================================================================

const RUST: &str = "\
use std::fmt::Display;
use crate::view::{render, Panel as Pane};

// render is documented here
struct Panel { width: u32 }
enum Mode { Fast, Slow }
union Bits { raw: u32 }
trait Draw { fn render(&self); }
type Id = u32;
const LIMIT: u32 = 3;
static NAME: &str = \"render\";
mod view { pub fn render() {} }
macro_rules! shout { () => {}; }

fn render() {}
fn run() {
    render();
    view::render();
    panel.render();
    render::<u8>();
    shout!();
    let render = 1;
    apply(render);
    Panel::new();
}
";

const PYTHON: &str = "\
import os
from pkg.tools import build as make, Widget

# build is described here
class Widget:
    def build(self):
        return os.build()

def build():
    pass

def main():
    build()
    obj.build()
    w = Widget()
    print(\"build\")
    use(build)
    Widget.build(1)
";

/// Parsed with the TypeScript grammar and with the TSX grammar.
const TYPESCRIPT: &str = "\
import { fetchAll, Row } from \"./db\";
import * as util from \"./util\";
export { fetchAll } from \"./db\";
export * from \"./other\";

interface Row { id: number }
type Id = number;
enum Kind { A, B }
abstract class Base { abstract go(): void; }
class Repo extends Base {
  fetchAll(): void {}
  go(): void {}
}
declare function load(): void;
function* gen() {}
const total = 1;
let items = [fetchAll()];
function work() {
  const inner = 1;
  fetchAll();
  repo.fetchAll();
  new Repo();
  new util.Repo();
  load<string>();
  inner;
}
// fetchAll
function localValues() {
  const helper = () => {
    if (ready) {
      const nestedHelper = function* () { fetchAll(); };
      nestedHelper();
    }
  };
  const number = 1;
  const callback = useCallback(() => {});
  let assigned; assigned = () => {};
  const { objectBinding } = () => {};
  const [arrayBinding] = () => {};
  const parens = (() => {});
  const cast = (() => {}) as Id;
  const checked = (() => {}) satisfies Id;
  const asserted = (() => {})!;
  helper();
}
";

/// TSX does not accept angle-bracket type assertions.
const TYPESCRIPT_TYPE_ASSERTION: &str = "function outer() { const cast = <T>(() => {}); }\n";

/// Parsed with the TSX grammar only: the plain TypeScript grammar reads JSX as
/// a type assertion, so the declarations after it would be lost.
const TSX: &str = "\
import { Card } from \"./card\";

function Page() {
  return <Card title=\"Card\" />;
}
const App = () => <Page />;
const x = Card();
// Card
";

const JAVASCRIPT: &str = "\
import fs, { readFile as rf } from \"fs\";
export { rf } from \"./io\";

class Store { load() { return fs.load(); } }
function load() {}
const open = () => load();
var legacy = function () {};
export function save() {
  const local = load();
  new Store();
  fs.open();
}
// load
const text = \"load\";
function localValues() {
  const helper = () => {
    if (ready) {
      const nestedHelper = function () { load(); };
      nestedHelper();
    }
  };
  const number = 1;
  const callback = useCallback(() => {});
  let assigned; assigned = () => {};
  const { objectBinding } = () => {};
  const [arrayBinding] = () => {};
  const parens = (() => {});
  helper();
}
";

const GO: &str = "\
package main

import (
    \"fmt\"
    str \"strings\"
)

type Server struct{ port int }
type Handler interface{ Serve() }
const Max, Min = 1, 2
var count int

func (s *Server) Serve() {}
func Serve() {}
func main() {
    Serve()
    s.Serve()
    fmt.Println(str.ToUpper(\"x\"))
    go Serve()
    defer s.Serve()
    use(Serve)
}
// Serve
var label = \"Serve\"
";

/// One fixture: the oracle language, the core language and file extension the
/// engine parses it with, and the source.
struct Fixture {
    label: &'static str,
    oracle: OracleLang,
    lang: Language,
    ext: &'static str,
    source: &'static str,
}

fn fixtures() -> Vec<Fixture> {
    let fixture = |label, oracle, lang, ext, source| Fixture {
        label,
        oracle,
        lang,
        ext,
        source,
    };
    vec![
        fixture("rust", OracleLang::Rust, Language::Rust, "rs", RUST),
        fixture("python", OracleLang::Python, Language::Python, "py", PYTHON),
        fixture(
            "typescript",
            OracleLang::TypeScript,
            Language::TypeScript,
            "ts",
            TYPESCRIPT,
        ),
        fixture(
            "tsx",
            OracleLang::Tsx,
            Language::TypeScript,
            "tsx",
            TYPESCRIPT,
        ),
        fixture("tsx-jsx", OracleLang::Tsx, Language::TypeScript, "tsx", TSX),
        fixture(
            "javascript",
            OracleLang::JavaScript,
            Language::JavaScript,
            "js",
            JAVASCRIPT,
        ),
        fixture("go", OracleLang::Go, Language::Go, "go", GO),
        fixture(
            "ts-assertion",
            OracleLang::TypeScript,
            Language::TypeScript,
            "ts",
            TYPESCRIPT_TYPE_ASSERTION,
        ),
    ]
}

type ExpectedSite = (&'static str, u32, usize);

struct GraphFixture {
    lang: Language,
    ext: &'static str,
    source: &'static str,
    expected: &'static [ExpectedSite],
}

// Positions come from the name tokens in the grammar, not from graph output.
// Calls with qualified C++ names, scoped Java types, or C++ and C# generic
// names do not have a name token that the search callee rule can reach.
const GRAPH_FIXTURES: &[GraphFixture] = &[
    GraphFixture {
        lang: Language::Java,
        ext: "java",
        source: "class A {\n  void run() {\n    helper(1);\n    obj.helper(2);\n    new Helper();\n    new a.B();\n  }\n}\n",
        expected: &[("helper", 3, 4), ("helper", 4, 8), ("Helper", 5, 8)],
    },
    GraphFixture {
        lang: Language::CSharp,
        ext: "cs",
        source: "class A {\n  void Run() {\n    Helper(1);\n    obj.Helper(2);\n    new Foo();\n    Foo<int>();\n  }\n}\n",
        expected: &[("Helper", 3, 4), ("Helper", 4, 8), ("Foo", 5, 8)],
    },
    GraphFixture {
        lang: Language::C,
        ext: "c",
        source: "void run(void) {\n    helper(1);\n    s.fn(2);\n}\n",
        expected: &[("helper", 2, 4), ("fn", 3, 6)],
    },
    GraphFixture {
        lang: Language::Cpp,
        ext: "cpp",
        source: "void run() {\n    helper(1);\n    obj.helper(2);\n    ns::helper(3);\n    helper<int>();\n}\n",
        expected: &[("helper", 2, 4), ("helper", 3, 8)],
    },
    GraphFixture {
        lang: Language::Kotlin,
        ext: "kt",
        source: "fun run() {\n    helper(1)\n    obj.helper(2)\n    obj?.helper(3)\n}\n",
        expected: &[("helper", 2, 4), ("helper", 3, 8), ("helper", 4, 9)],
    },
    GraphFixture {
        lang: Language::Swift,
        ext: "swift",
        source: "func run() {\n    helper(1)\n    obj.helper(2)\n}\n",
        expected: &[("helper", 2, 4), ("helper", 3, 8)],
    },
    GraphFixture {
        lang: Language::Ruby,
        ext: "rb",
        source: "def run\n  helper(1)\n  obj.build(2)\nend\n",
        expected: &[("helper", 2, 2), ("build", 3, 6)],
    },
    GraphFixture {
        lang: Language::Bash,
        ext: "sh",
        source: "run() { FOO=1 helper 1; }\n",
        expected: &[("helper", 1, 14)],
    },
    GraphFixture {
        lang: Language::TypeScript,
        ext: "ts",
        source: "const w = new /* c */ Widget();\n",
        expected: &[("Widget", 1, 22)],
    },
];

#[test]
fn graph_call_sites_match_hand_read_names_and_positions() {
    let mut differences = Vec::new();
    for fixture in GRAPH_FIXTURES {
        let graph = Labels::for_graph(fixture.source, fixture.lang, fixture.ext).unwrap();
        let CallSites::Complete {
            sites,
            long_names: 0,
            syntax_error: false,
            ..
        } = graph.call_sites(fixture.source, usize::MAX, None, 0)
        else {
            panic!("fixture parse or walk failed: {}", fixture.ext);
        };
        assert!(!fixture.expected.is_empty(), "{}", fixture.ext);
        let actual: Vec<_> = sites
            .into_iter()
            .map(|site| (&fixture.source[site.name], site.line, site.column))
            .collect();
        if actual != fixture.expected {
            differences.push((fixture.ext, actual, fixture.expected));
        }
    }
    assert!(
        differences.is_empty(),
        "extension, actual, expected: {differences:?}"
    );
}

#[test]
fn impact_omits_a_call_at_a_declaration_name_range() {
    let source = "target();\ntarget();\ntarget;\n";
    let mut graph = Labels::for_graph(source, Language::JavaScript, "js").unwrap();
    let Parts::Graph { decls, .. } = &mut graph.parts else {
        panic!("expected a graph fixture");
    };
    // Supply a declaration range that overlaps a callee to test role precedence.
    decls.push(rskim_core::Declaration {
        name: "target".into(),
        name_bytes: 0..6,
        byte_range: 0..9,
        kind: "function_declaration",
        first_row: 0,
        last_row: 0,
        container: None,
        scope: None,
    });
    let CallSites::Complete {
        sites,
        uses,
        syntax_error: false,
        ..
    } = graph.call_sites(source, 10, Some(&|name| name == "target"), 10)
    else {
        panic!("expected a complete fixture");
    };
    let calls: Vec<_> = sites
        .iter()
        .map(|site| (&source[site.name.clone()], site.line, site.column))
        .collect();
    let uses: Vec<_> = uses
        .iter()
        .map(|site| {
            (
                &source[site.name.clone()],
                site.line,
                site.column,
                site.role,
            )
        })
        .collect();
    assert_eq!(calls, [("target", 2, 0)]);
    assert_eq!(uses, [("target", 3, 0, super::UseRole::Ref)]);
}

#[test]
fn graph_call_sites_match_per_identifier_search_rules() {
    let mut saw_import_call = false;
    let mut saw_macro_argument = false;
    let mut exceptions = BTreeSet::new();
    let oracle_cases = fixtures().into_iter().map(|fixture| {
        let mut source = fixture.source.to_owned();
        source.push_str(match fixture.lang {
            Language::Rust => {
                "fn outer() { fn inner() { ping(); self.ping(); Self::ping(); } wrap!(ping(), a::ping(), x.ping(), fn skip(), name!(), ping); crate::ping(); }\n"
            }
            Language::TypeScript => {
                "const arrow = () => ping();\nfunction outer() { const local = () => ping(); const café = ping(); }\nfactory().load(); this.load(); const typed: string = `${ping}`;\n"
            }
            Language::JavaScript => "import 'mod' with { type: probe() };\nafter(); `${after}`;\n",
            Language::Python => "f'{ping}'\n",
            _ => "",
        });
        (fixture.label, fixture.lang, fixture.ext, source, true)
    });
    let extra_cases = GRAPH_FIXTURES.iter().map(|fixture| {
        (
            fixture.ext,
            fixture.lang,
            fixture.ext,
            fixture.source.to_owned(),
            false,
        )
    });
    for (label, lang, ext, source, check_uses) in oracle_cases.chain(extra_cases) {
        let labels = Labels::new(&source, lang, ext).unwrap();
        let graph = Labels::for_graph(&source, lang, ext).unwrap();
        let Parts::Code { tree, decls, .. } = &labels.parts else {
            panic!("expected a code fixture");
        };
        let tokens: Vec<_> = rskim_core::AstWalkIter::new(tree.walk(), Default::default())
            .map(|item| item.node)
            .filter(|token| !token.is_missing())
            .collect();
        let names: BTreeSet<_> = tokens
            .iter()
            .map(|token| &source[token.byte_range()])
            .collect();
        let selected = |name: &str| names.contains(name);
        let CallSites::Complete {
            sites,
            uses,
            declarations,
            long_names,
            ..
        } = graph.call_sites(
            &source,
            usize::MAX,
            check_uses.then_some(&selected as &dyn Fn(&str) -> bool),
            usize::MAX,
        )
        else {
            panic!("fixture was cut: {label}");
        };
        assert_eq!(long_names, 0, "{label}");
        assert!(!sites.is_empty(), "fixture has no calls: {label}");
        let mut actual = BTreeMap::new();
        for site in sites {
            let CallSite {
                name,
                line,
                column,
                shape,
                macro_argument,
                below_import,
                holder,
                ..
            } = site;
            let holder = holder.map(|index| {
                let decl = declarations[index].declaration;
                Holder {
                    name: decl.name.clone(),
                    first_line: super::row_to_line(decl.first_row),
                    last_line: super::row_to_line(decl.last_row),
                    heading_last_line: None,
                }
            });
            assert!(
                actual
                    .insert(
                        name.start,
                        (
                            name,
                            line,
                            column,
                            holder,
                            shape,
                            macro_argument,
                            below_import
                        )
                    )
                    .is_none()
            );
        }

        let mut actual_uses = BTreeMap::new();
        for site in uses {
            assert!(
                !actual.contains_key(&site.name.start),
                "{label}: call and use share a site"
            );
            let holder = site
                .holder
                .map(|index| declarations[index].declaration.name_bytes.clone());
            let role = match site.role {
                super::UseRole::Ref => Role::Ref,
                super::UseRole::Import => Role::Import,
            };
            assert!(
                actual_uses
                    .insert(
                        (site.name.start, site.name.end),
                        (role, site.line, site.column, holder)
                    )
                    .is_none(),
                "{label}: duplicate use site"
            );
        }
        for token in tokens {
            let start = token.start_byte();
            if check_uses {
                let bytes = token.byte_range();
                let role = labels.role(&bytes);
                let point = token.start_position();
                let expected =
                    if matches!(token.kind(), "self" | "this" | "crate" | "predefined_type")
                        && role == Role::Ref
                    {
                        exceptions.insert(token.kind());
                        None
                    } else if is_identifier(token)
                        && token.child_count() == 0
                        && matches!(role, Role::Ref | Role::Import)
                    {
                        let holder = rskim_core::enclosing_declaration(decls, start)
                            .map(|decl| decl.name_bytes.clone());
                        Some((role, super::row_to_line(point.row), point.column, holder))
                    } else {
                        None
                    };
                if token.child_count() == 0 || token.kind() == "predefined_type" {
                    assert_eq!(
                        actual_uses.remove(&(bytes.start, bytes.end)),
                        expected,
                        "{label}: use for {} at {}:{}",
                        &source[bytes],
                        point.row + 1,
                        point.column
                    );
                }
            }
            if !is_identifier(token) || token.is_missing() || node_at(tree, start) != Some(token) {
                continue;
            }
            let expected = is_callee(token, lang).then(|| {
                let (shape, name) = labels.call_shape(&source, start);
                assert_eq!(name, source.get(token.byte_range()));
                let line = line_of(&source, start);
                let column = source[..start]
                    .rsplit_once('\n')
                    .map_or(start, |(_, tail)| tail.len());
                let macro_argument = lang == Language::Rust && is_macro_argument_callee(token);
                let import = below_import(token, lang);
                saw_macro_argument |= macro_argument;
                saw_import_call |= import;
                (
                    token.byte_range(),
                    line,
                    column,
                    labels.holder(start),
                    shape,
                    macro_argument,
                    import,
                )
            });
            assert_eq!(
                actual.remove(&start),
                expected,
                "{label}: {}",
                &source[token.byte_range()]
            );
        }
        assert!(actual.is_empty(), "{label}: {actual:?}");
        assert!(actual_uses.is_empty(), "{label}: {actual_uses:?}");
    }
    assert_eq!(
        exceptions,
        BTreeSet::from(["crate", "predefined_type", "self", "this"])
    );
    assert!(saw_macro_argument, "fixture has no macro argument call");
    assert!(saw_import_call, "fixture has no call below an import");
}

fn check_holders(labels: &Labels, last: usize, fixture: &str) {
    let Parts::Code { decls, .. } = &labels.parts else {
        panic!("expected a code fixture");
    };
    for byte in (0..=last).chain([usize::MAX]) {
        let expected = rskim_core::enclosing_declaration(decls, byte).map(|decl| Holder {
            name: decl.name.clone(),
            first_line: super::row_to_line(decl.first_row),
            last_line: super::row_to_line(decl.last_row),
            heading_last_line: None,
        });
        assert_eq!(labels.holder(byte), expected, "{fixture}:{byte}");
    }
}

#[test]
fn holder_lookup_matches_the_reference_at_each_byte() {
    let cases = fixtures()
        .into_iter()
        .map(|f| (f.lang, f.ext, f.source))
        .chain(GRAPH_FIXTURES.iter().map(|f| (f.lang, f.ext, f.source)))
        .chain([(
            Language::TypeScript,
            "ts",
            "// π\nfunction outer() { const local = () => { function iç() {} }; function nested() {} }function adjacent() {}\n\nfunction afterGap() {}",
        )]);
    for (lang, ext, source) in cases {
        let labels = Labels::new(source, lang, ext).unwrap();
        check_holders(&labels, source.len() + 1, ext);
    }
}

#[test]
fn holder_lookup_uses_source_order_at_equal_boundaries() {
    let mut labels = Labels::new("function sample() {}", Language::JavaScript, "js").unwrap();
    let Parts::Code { decls, .. } = &mut labels.parts else {
        panic!("expected a code fixture");
    };
    let template = decls[0].clone();
    *decls = [3..12, 3..9, 3..9, 7..9, 8..8, 9..12, 12..14, 16..18]
        .into_iter()
        .enumerate()
        .map(|(i, byte_range)| rskim_core::Declaration {
            name: format!("holder{i}"),
            byte_range,
            ..template.clone()
        })
        .collect();
    check_holders(&labels, 20, "equal boundaries");
}

#[test]
fn markdown_sections_use_nested_setext_headings_but_ignore_fenced_headings() {
    let source = "lead\n\n# Outer\n\nInner\n-----\n\n```md\n# Not a heading\n```\n\nafter fence\n\n# Next\n\nlast\n";
    let labels = Labels::new(source, Language::Markdown, "md").unwrap();
    assert!(labels.holder(0).is_none());
    for (text, name, first_line, last_line) in [
        ("# Outer", "Outer", 3, 13),
        ("Inner", "Inner", 5, 13),
        ("# Not a heading", "Inner", 5, 13),
        ("after fence", "Inner", 5, 13),
        ("last", "Next", 14, 16),
    ] {
        let holder = labels.holder(source.find(text).unwrap()).unwrap();
        assert_eq!(
            (holder.name.as_str(), holder.first_line, holder.last_line),
            (name, first_line, last_line)
        );
    }
}

#[test]
fn markdown_word_heading_prefers_a_nested_tie_but_keeps_the_first_peer() {
    for source in [
        "# Alpha beta parent\n\n## Alpha beta first\n\n## Alpha beta peer\n",
        "# Alpha beta parent\n\n## Alpha beta first\n",
    ] {
        let labels = Labels::new(source, Language::Markdown, "md").unwrap();
        let best = labels
            .word_definitions(source, &["alpha", "beta"], super::MAX_NAME_BYTES)
            .best_word_declaration()
            .unwrap();
        assert_eq!(
            (best.site.name.as_str(), best.site.line),
            ("Alpha beta first", 3)
        );
    }
}

#[test]
fn markdown_word_heading_prefers_more_words_to_a_nested_section() {
    let source = "# AlphaBetaGamma\n\n## AlphaBeta\n\nbody\n";
    let labels = Labels::new(source, Language::Markdown, "md").unwrap();
    let best = labels
        .word_definitions(source, &["alpha", "beta", "gamma"], super::MAX_NAME_BYTES)
        .best_word_declaration()
        .unwrap();
    assert_eq!(best.site.name, "AlphaBetaGamma");
}

#[test]
fn markdown_word_heading_needs_two_distinct_whole_name_words() {
    let source = "# Alpha alphabet betamax\n\n# AlphaBeta\n";
    let labels = Labels::new(source, Language::Markdown, "md").unwrap();
    for (words, expected) in [
        (["alpha", "ALPHA"], None),
        (["alpha", "beta"], Some("AlphaBeta")),
    ] {
        let best = labels
            .word_definitions(source, &words, super::MAX_NAME_BYTES)
            .best_word_declaration();
        assert_eq!(best.as_ref().map(|best| best.site.name.as_str()), expected);
    }
}

#[test]
fn markdown_sections_drop_all_names_for_shared_rows_in_both_level_orders() {
    let query = ["alpha", "beta"];
    let source = "# First alpha beta\n\n## Lower\n# Higher\n\nbody\n";
    let labels = Labels::new(source, Language::Markdown, "md").unwrap();
    assert_eq!(
        labels.holder(source.find("body").unwrap()).unwrap().name,
        "Higher"
    );

    assert!(
        labels
            .word_definitions(source, &query, super::MAX_NAME_BYTES)
            .best_word_declaration()
            .is_some()
    );
    for pair in ["## Lower\r# Higher", "# Higher\r## Lower"] {
        let source = format!("# First alpha beta\n\n{pair}\n\nbody\n");
        let labels = Labels::new(&source, Language::Markdown, "md").unwrap();
        assert_eq!(labels.role(&(2..7)), Role::Text);
        assert!(labels.holder(2).is_none(), "{pair:?}");
        assert!(
            labels.holder(source.find("body").unwrap()).is_none(),
            "{pair:?}"
        );
        assert!(
            labels
                .word_definitions(&source, &query, super::MAX_NAME_BYTES)
                .best_word_declaration()
                .is_none(),
            "{pair:?}"
        );
    }
}

#[test]
fn markdown_sections_keep_labels_but_drop_names_above_the_heading_cap() {
    const CAP: usize = 10_000;
    let headings = "# Part\n".repeat(CAP);
    for (last, expected) in [("", Some("Part")), ("# Extra\n", None)] {
        let source = format!("{headings}{last}\nbody\n");
        let labels = Labels::new(&source, Language::Markdown, "md").unwrap();
        let start = source.find("body").unwrap();
        assert_eq!(labels.role(&(start..start + 4)), Role::Text);
        assert_eq!(
            labels.holder(start).as_ref().map(|h| h.name.as_str()),
            expected
        );
        assert_eq!(labels.holder(2).as_ref().map(|h| h.name.as_str()), expected);
    }
}

#[test]
fn holder_index_work_is_per_file() {
    let work = || super::HOLDER_WORK.with(std::cell::Cell::get);
    let n = 12;
    for count in [n, 2 * n] {
        let initial = work();
        let source: String = (0..count)
            .map(|i| {
                format!(
                    "function outer{i}() {{\n  const local = () => {{}};\n  local();\n}}\nlocal;\n"
                )
            })
            .collect();
        let labels = Labels::new(&source, Language::TypeScript, "ts").unwrap();
        let Parts::Code { decls, .. } = &labels.parts else {
            panic!("expected a code fixture");
        };
        let declarations = decls.len();
        assert_eq!(declarations, 2 * count);
        assert_eq!(work(), initial, "build must wait for the first lookup");
        let labelling = Labelling::Labelled(labels);
        // A declaration contributes at most two segment boundaries.
        let max_steps = (2 * declarations).ilog2() as usize + 2;
        let mut lines = 0;
        for (start, line) in source.split_inclusive('\n').scan(0, |offset, line| {
            let start = *offset;
            *offset += line.len();
            Some((start, line))
        }) {
            let Some(column) = line.find("local") else {
                continue;
            };
            let before = work();
            let range = column..column + "local".len();
            let hit = labelling.classify_line(line, start, std::iter::once(range), true);
            assert!(hit.is_some());
            let after = work();
            assert_eq!(after.0 - initial.0, 1, "one holder index build per file");
            assert_eq!(
                after.1 - initial.1,
                declarations,
                "one visit per declaration"
            );
            assert!(
                (1..=max_steps).contains(&(after.2 - before.2)),
                "lookup step bound"
            );
            lines += 1;
        }
        assert_eq!(lines, 3 * count);
    }
}

#[test]
fn graph_calls_count_long_names_without_spending_call_slots() {
    let long = "x".repeat(super::super::scan::MAX_NAME_BYTES + 1);
    let source = format!("fn main() {{ {long}(); ping(); {long}(); }}");
    let graph = Labels::for_graph(&source, Language::Rust, "rs").unwrap();
    let CallSites::Complete {
        sites, long_names, ..
    } = graph.call_sites(&source, 1, None, 0)
    else {
        panic!("long names must not spend call slots");
    };
    assert_eq!(long_names, 2);
    assert_eq!(sites.len(), 1);
    assert_eq!(&source[sites[0].name.clone()], "ping");
}

#[test]
fn import_labels_match_the_reference() {
    let cases = fixtures()
        .into_iter()
        .map(|f| (f.lang, f.ext, f.source))
        .chain([
            (
                Language::Rust,
                "rs",
                "fn setup() { use a::{b::{c, d}, e}; }",
            ),
            (
                Language::Python,
                "py",
                "def setup():\n    import side as alias\n    return alias\n",
            ),
            (
                Language::TypeScript,
                "ts",
                "export { a } from './mod'; export { b };",
            ),
            (
                Language::Java,
                "java",
                "import java.util.List; class A { List items; }",
            ),
            (
                Language::CSharp,
                "cs",
                "using Alias = System.Text; class A { Alias value; }",
            ),
        ]);
    for (lang, ext, source) in cases {
        let labels = Labels::new(source, lang, ext).unwrap();
        let Parts::Code {
            tree,
            names,
            fields,
            imports,
            ..
        } = &labels.parts
        else {
            panic!("expected a code fixture");
        };
        let ranges = imports.get_or_init(|| super::import_ranges(tree, lang));
        let mut compared = 0;
        for byte in 0..=source.len() {
            if !source.is_char_boundary(byte) {
                continue;
            }
            let Some(node) = node_at(tree, byte).filter(|&node| is_identifier(node)) else {
                continue;
            };
            let in_import = below_import(node, lang);
            assert_eq!(super::import_at(ranges, byte), in_import, "{ext}:{byte}");
            let expected = in_import
                && !is_callee(node, lang)
                && !matches!(
                    super::field_at(fields, byte),
                    super::SearchField::Comment | super::SearchField::StringLiteral
                );
            let range = byte..node.end_byte();
            assert_eq!(
                labels.role(&range) == Role::Import,
                expected && !names.contains_key(&(range.start, range.end)),
                "{ext}:{byte}"
            );
            compared += 1;
        }
        assert!(compared > 0, "{ext}");
    }
}

#[test]
fn import_labels_respect_scope() {
    for (count, expected) in [(253, Role::Import), (254, Role::Import), (255, Role::Ref)] {
        let source = format!(
            "use {{{}item{}, other}};",
            "{".repeat(count - 1),
            "}".repeat(count - 1)
        );
        let labels = Labels::new(&source, Language::Rust, "rs").unwrap();
        let Parts::Code { tree, .. } = &labels.parts else {
            panic!("expected a code fixture");
        };
        let start = source.find("item").unwrap();
        assert_eq!(
            below_import(node_at(tree, start).unwrap(), Language::Rust),
            expected == Role::Import
        );
        assert_eq!(labels.role(&(start..start + 4)), expected);
        let start = source.find("other").unwrap();
        assert_eq!(labels.role(&(start..start + 5)), Role::Import);
    }
}

#[test]
fn import_index_work_is_per_file() {
    let count = || super::IMPORT_WALK_COUNTS.with(std::cell::Cell::get);
    let initial = count();
    let source = "import { alpha, beta, gamma } from './module';\nalpha();\n// comment\n";
    let labels = Labels::new(source, Language::JavaScript, "js").unwrap();
    for (name, expected) in [("alpha()", Role::Call), ("comment", Role::Comment)] {
        let start = source.find(name).unwrap();
        assert_eq!(labels.role(&(start..start + name.len())), expected);
    }
    assert_eq!(count(), initial);
    let start = source.find("alpha").unwrap();
    assert_eq!(labels.role(&(start..start + 5)), Role::Import);
    let first = count();
    assert_eq!(first.0 - initial.0, 1);
    let Parts::Code { tree, .. } = &labels.parts else {
        panic!("expected a code fixture");
    };
    assert_eq!(
        first.1 - initial.1,
        rskim_core::AstWalkIter::new(tree.walk(), Default::default()).count()
    );
    for name in ["beta", "gamma"] {
        let start = source.find(name).unwrap();
        assert_eq!(labels.role(&(start..start + name.len())), Role::Import);
    }
    assert_eq!(count(), first);

    let source = "int run(void) { return value; }";
    let labels = Labels::new(source, Language::C, "c").unwrap();
    let start = source.find("value").unwrap();
    assert_eq!(labels.role(&(start..start + 5)), Role::Ref);
    assert_eq!(count(), first);
}

#[test]
fn import_lookup_uses_the_file_index() {
    // The walk counter cannot see direct tree-sitter calls in `role`.
    let source = blank_rust_source(include_str!("roles.rs"));
    let tokens = rust_source_tokens(&source);
    let role = tokens
        .windows(3)
        .position(|tokens| tokens == ["fn", "role", "("])
        .unwrap();
    let body = &tokens[role..];
    let body = &body[body.iter().position(|&token| token == "{").unwrap() + 1..];
    let mut depth = 1;
    let end = body
        .iter()
        .position(|&token| {
            match token {
                "{" => depth += 1,
                "}" => depth -= 1,
                _ => {}
            }
            depth == 0
        })
        .unwrap();
    let body = &body[..end];
    assert!(
        !body
            .windows(2)
            .any(|tokens| tokens == ["below_import", "("])
    );
    assert!(!body.windows(3).any(|tokens| tokens == [".", "parent", "("]));
}

#[test]
fn graph_and_search_agree_on_which_fixture_names_are_imported() {
    for fixture in fixtures() {
        let graph = Labels::for_graph(fixture.source, fixture.lang, fixture.ext).unwrap();
        let CallSites::Complete { import_names, .. } =
            graph.call_sites(fixture.source, usize::MAX, None, 0)
        else {
            panic!("fixture was cut: {}", fixture.label);
        };
        let mut names = words(fixture.source);
        names.extend(
            import_names
                .keys()
                .copied()
                .filter(|name| super::super::args::is_bare_identifier(name)),
        );
        for (name, search) in engine_sites(&fixture, &names) {
            assert_eq!(
                import_names.get(name.as_str()).copied().unwrap_or(0) == 0,
                search.imports.is_empty(),
                "{}: import-name parity for {name}",
                fixture.label,
            );
        }
    }
}

#[test]
fn graph_counts_each_import_identifier_but_does_not_store_overlong_names() {
    let long = "x".repeat(super::super::scan::MAX_NAME_BYTES + 1);
    let source =
        format!("use a::{{ping}};\nuse b::{{ping}};\nuse c::{{{long}}};\nuse d::{{{long}}};\n");
    let graph = Labels::for_graph(&source, Language::Rust, "rs").unwrap();
    let CallSites::Complete {
        import_names,
        long_import_names,
        ..
    } = graph.call_sites(&source, 0, None, 0)
    else {
        panic!("imports must not spend call slots");
    };
    assert_eq!(import_names.get("ping"), Some(&2));
    assert!(!import_names.contains_key(long.as_str()));
    assert_eq!(long_import_names, 2);
}

#[test]
fn graph_reports_syntax_errors_and_keeps_formed_calls() {
    let source = "ping()\nunfinished(\n";
    let graph = Labels::for_graph(source, Language::Python, "py").unwrap();
    let CallSites::Complete {
        syntax_error,
        sites,
        ..
    } = graph.call_sites(source, usize::MAX, None, 0)
    else {
        panic!("the syntax error must not discard formed calls");
    };
    assert!(syntax_error);
    assert!(
        sites
            .iter()
            .any(|site| &source[site.name.clone()] == "ping")
    );
}

#[test]
fn graph_does_not_report_a_syntax_error_for_valid_code() {
    let source = "fn main() { ping(); }";
    let graph = Labels::for_graph(source, Language::Rust, "rs").unwrap();
    assert!(matches!(
        graph.call_sites(source, 1, None, 0),
        CallSites::Complete {
            syntax_error: false,
            ..
        }
    ));
}

#[test]
fn graph_calls_reject_labels_built_for_search() {
    let source = "fn main() { ping(); }";
    let search = Labels::new(source, Language::Rust, "rs").unwrap();
    assert!(matches!(
        search.call_sites(source, 1, None, 0),
        CallSites::WalkCap
    ));
}

#[test]
fn graph_calls_discard_all_sites_when_the_call_cap_is_exceeded() {
    let source = "fn main() { ping(); pong(); }";
    let graph = Labels::for_graph(source, Language::Rust, "rs").unwrap();
    assert!(matches!(
        graph.call_sites(source, 1, None, 0),
        CallSites::CallCap
    ));
}

#[test]
fn graph_use_cap_preserves_calls_and_discards_all_uses() {
    let names = |name: &str| name == "ping";
    for source in [
        "fn run() { ping(); ping; ping; pong(); }",
        "fn run() { ping(); wrap!(ping, ping, 0); pong(); }",
        "fn run() { ping(); wrap!(ping, ping); pong(); }",
    ] {
        let graph = Labels::for_graph(source, Language::Rust, "rs").unwrap();
        let CallSites::Complete { sites, uses, .. } = graph.call_sites(source, 3, Some(&names), 2)
        else {
            panic!("two use sites fit in two slots: {source}");
        };
        assert_eq!(uses.len(), 2);
        assert_eq!(&source[sites.last().unwrap().name.clone()], "pong");
        let CallSites::Complete {
            sites: capped_sites,
            uses,
            capped_uses,
            ..
        } = graph.call_sites(source, 3, Some(&names), 1)
        else {
            panic!("the use cap must keep calls: {source}");
        };
        assert_eq!(capped_sites, sites);
        assert_eq!(capped_uses, Some(2));
        assert!(uses.is_empty());
    }
}

#[test]
fn graph_macro_calls_and_calls_inside_macro_arguments_are_distinct() {
    let source = "fn main() { wrap!(ping()); }";
    let graph = Labels::for_graph(source, Language::Rust, "rs").unwrap();
    let names = |name: &str| name == "ping";
    let CallSites::Complete { sites, uses, .. } = graph.call_sites(source, 2, Some(&names), 0)
    else {
        panic!("fixture was cut");
    };
    assert!(uses.is_empty());
    let actual: Vec<_> = sites
        .iter()
        .map(|site| {
            (
                &source[site.name.clone()],
                site.is_macro,
                site.macro_argument,
                site.shape,
            )
        })
        .collect();
    assert_eq!(
        actual,
        [
            ("wrap", true, false, CallShape::Other),
            ("ping", false, true, CallShape::Other)
        ]
    );
}

#[test]
fn graph_and_search_require_one_callable_declaration_in_an_assignment_language() {
    let cases = [
        (Language::Rust, "rs", "fn other() {}", None),
        (Language::Rust, "rs", "fn ping() {}", Some(false)),
        (Language::Rust, "rs", "impl S { fn ping() {} }", Some(true)),
        (Language::Rust, "rs", "struct ping {}", None),
        (Language::Rust, "rs", "fn ping() {} struct ping {}", None),
        (Language::C, "c", "void ping(void) {}", None),
    ];
    for (lang, ext, source, expected) in cases {
        let graph = Labels::for_graph(source, lang, ext).unwrap();
        let CallSites::Complete { declarations, .. } = graph.call_sites(source, 0, None, 0) else {
            panic!("fixture was cut: {source}");
        };
        let matching = declarations
            .iter()
            .filter(|decl| decl.declaration.name == "ping");
        let from_graph = super::unique_callable_declaration(lang, matching, |decl| decl.callable);
        assert_eq!(from_graph.map(|decl| decl.is_method), expected, "{source}");

        let search = Labels::new(source, lang, ext).unwrap();
        let from_search = search.single_callable_def(|name| name == "ping");
        assert_eq!(from_search.map(|decl| decl.is_method), expected, "{source}");
    }
}

#[test]
fn the_contract_flags_a_shape_lookup_not_the_shared_decision() {
    assert!(has_forbidden_call_form("labels.call_shape(", "call_shape("));
    assert!(!has_forbidden_call_form(
        "decide_call_shape(",
        "call_shape("
    ));
}

#[test]
fn the_contract_accepts_whitespace_around_call_tokens() {
    assert!(has_forbidden_call_form("return is_callee (", "is_callee("));
    assert!(has_forbidden_call_form("node .\n parent (", ".parent("));
}

#[test]
fn the_contract_flags_a_parent_climb_in_a_use_row_helper() {
    let helper = "fn use_row(node: Node) { let context = node .\n parent (); }";
    assert!(has_forbidden_call_form(helper, ".parent("));
    let cursor_only = "fn use_row(node: Node) { let point = node.start_position(); }";
    assert!(!has_forbidden_call_form(cursor_only, ".parent("));
}

fn has_forbidden_call_form(text: &str, forbidden: &str) -> bool {
    let name = forbidden.trim_start_matches('.').trim_end_matches('(');
    text.match_indices(name).any(|(start, _)| {
        let before = &text[..start];
        let after = &text[start + name.len()..];
        let matches_prefix = if forbidden.starts_with('.') {
            before.trim_end().ends_with('.')
        } else {
            !before.ends_with(|c: char| c == '_' || c.is_alphanumeric())
        };
        matches_prefix && (!forbidden.ends_with('(') || after.trim_start().starts_with('('))
    })
}

#[test]
fn specifier_entry_parses_once_and_passes_that_tree_to_the_shared_walk() {
    // The two collectors use the same walker, but run in separate modes.
    let source = blank_rust_source(include_str!("roles.rs"));
    let tokens = |name, end| {
        let (_, rest) = source.split_once(name).unwrap();
        let (body, _) = rest.split_once('{').unwrap().1.split_once(end).unwrap();
        rust_source_tokens(body)
    };
    let parser = tokens("fn parse_graph(", "\n}\n");
    let entry = tokens("fn specifier_sites<'a>(", "\n    }\n");
    let collector = tokens("fn walk_specifier_sites<'a>(", "\n}\n");
    let count = |body: &[&str], form: &[&str]| {
        body.windows(form.len())
            .filter(|site| *site == form)
            .count()
    };
    assert_eq!(count(&parser, &[".", "parse", "("]), 1);
    assert_eq!(count(&entry, &["parse_graph", "("]), 1);
    assert_eq!(count(&entry, &["let", "tree", "=", "parse_graph"]), 1);
    assert_eq!(
        count(&entry, &["walk_specifier_sites", "(", "&", "tree"]),
        1
    );
    assert_eq!(count(&collector, &["walk_graph", "(", "tree"]), 1);
    assert_eq!(count(&collector, &["parse_graph", "("]), 0);
    for body in [&entry, &collector] {
        assert_eq!(count(body, &[".", "parse", "("]), 0);
    }
}

/// Compare hand-read sources and kinds without the scoreboard oracle.
fn specifier_rows(
    source: &str,
    lang: Language,
    ext: &str,
) -> Vec<(u32, super::SpecifierKind, String)> {
    use super::SpecifierTarget::*;
    let CallSites::Complete {
        sites,
        uses,
        specifiers,
        ..
    } = Labels::specifier_sites(source, lang, ext, 128).unwrap()
    else {
        panic!("fixture was cut");
    };
    assert!(sites.is_empty());
    assert!(uses.is_empty());
    specifiers
        .into_iter()
        .map(|site| {
            let text = match site.target {
                Js(bytes) => source[bytes].to_owned(),
                PythonModule { dots, name } => format!("{}{}", ".".repeat(dots), name),
                PythonMember { dots, name } => format!("{}:{name}", ".".repeat(dots)),
                Rejected(reason) => format!("{reason:?}"),
            };
            (site.line, site.kind, text)
        })
        .collect()
}

#[test]
fn static_js_sources_include_require_clauses_but_not_calls() {
    use super::SpecifierKind::Value;
    let common = "import X from './from';\nimport './effect';\nexport { X } from './export';\nexport * as ns from './namespace';\nrequire('./call');\nimport('./dynamic');\nconst unrelated = './string';\n";
    let expected = [
        (1, Value, "./from"),
        (2, Value, "./effect"),
        (3, Value, "./export"),
        (4, Value, "./namespace"),
    ];
    assert_eq!(
        specifier_rows(common, Language::JavaScript, "js"),
        expected.map(|(line, kind, text)| (line, kind, text.to_owned()))
    );
    for ext in ["ts", "tsx"] {
        let source = format!("{common}import X = require('./equals');");
        let mut rows = expected
            .map(|(line, kind, text)| (line, kind, text.to_owned()))
            .to_vec();
        rows.push((8, Value, "./equals".into()));
        assert_eq!(specifier_rows(&source, Language::TypeScript, ext), rows);
    }
}

#[test]
fn only_statement_type_tokens_change_ts_source_kinds() {
    use super::SpecifierKind::{Type, Value};
    let source = "import type { A } from './a';\nimport { type B } from './b';\nexport type { C } from './c';\nexport { type D } from './d';\nimport './e';";
    let expected = [
        (1, Type, "./a"),
        (2, Value, "./b"),
        (3, Type, "./c"),
        (4, Value, "./d"),
        (5, Value, "./e"),
    ];
    for ext in ["ts", "tsx"] {
        assert_eq!(
            specifier_rows(source, Language::TypeScript, ext),
            expected.map(|(line, kind, text)| (line, kind, text.to_owned()))
        );
    }
}

#[test]
fn python_kinds_follow_only_the_function_body_and_guard_consequence() {
    use super::SpecifierKind::{Load, Local, TypeChecking};
    let source = concat!(
        "import a\n",
        "if TYPE_CHECKING:\n",
        "    import b\n",
        "    if other:\n",
        "        import c\n",
        "    else:\n",
        "        import d\n",
        "    async def f():\n",
        "        if alias.TYPE_CHECKING:\n",
        "            import e\n",
        "elif TYPE_CHECKING:\n",
        "    import f\n",
        "else:\n",
        "    import g\n",
        "if alias.TYPE_CHECKING:\n",
        "    import h\n",
        "if nested.alias.TYPE_CHECKING:\n",
        "    import i\n",
        "if not TYPE_CHECKING:\n",
        "    import j\n",
        "class C:\n",
        "    import k\n",
        "try:\n",
        "    import l\n",
        "except:\n",
        "    pass\n",
    );
    let expected = [
        (1, Load, "a"),
        (3, TypeChecking, "b"),
        (5, TypeChecking, "c"),
        (7, TypeChecking, "d"),
        (10, Local, "e"),
        (12, Load, "f"),
        (14, Load, "g"),
        (16, TypeChecking, "h"),
        (18, Load, "i"),
        (20, Load, "j"),
        (22, Load, "k"),
        (24, Load, "l"),
    ];
    assert_eq!(
        specifier_rows(source, Language::Python, "py"),
        expected.map(|(line, kind, text)| (line, kind, text.to_owned()))
    );
}

#[test]
fn python_static_sources_exclude_future_and_dynamic_forms() {
    use super::SpecifierKind::Load;
    let source = concat!(
        "import a . b as short, c\n",
        "from .. pkg . sub import a as b, c\n",
        "from ... import x as z, y\n",
        "from . import *\n",
        "from pkg import *\n",
        "from __future__ import annotations\n",
        "importlib.import_module('dynamic')\n",
        "__import__('dunder')\n",
        "exec('import indirect')\n",
        "'import text'\n",
    );
    let expected = [
        (1, Load, "a.b"),
        (1, Load, "c"),
        (2, Load, "..pkg.sub"),
        (3, Load, "...:x"),
        (3, Load, "...:y"),
        (4, Load, "."),
        (5, Load, "pkg"),
    ];
    assert_eq!(
        specifier_rows(source, Language::Python, "py"),
        expected.map(|(line, kind, text)| (line, kind, text.to_owned()))
    );
}

impl Labels {
    pub(in crate::cmd) fn raw_js_specifier_for_test(source: &str) -> super::SpecifierSite<'_> {
        // Parse a plain fragment with the same offsets. A real JS escape fails
        // the shape check before the literal text check can see its backslash.
        let plain = source.replace('\\', "_");
        let tree = super::parse_graph(&plain, Language::JavaScript, "js").unwrap();
        let CallSites::Complete { mut specifiers, .. } =
            super::walk_specifier_sites(&tree, source, Language::JavaScript, 1)
        else {
            panic!("fixture was cut");
        };
        assert_eq!(specifiers.len(), 1);
        specifiers.pop().unwrap()
    }
}

#[test]
fn js_strings_reject_nonliteral_shapes_and_keep_percent_text_raw() {
    use super::SpecifierKind::Value;
    let source = "import '';\nimport './a\\nb';\nimport './a&amp;b';\nimport './a&#x2f;b';\nimport './%2E';\nimport './x&y';\nimport './a\0b';\nimport '/absolute';\nimport './a:b';";
    let expected = [
        (1, Value, "Shape"),
        (2, Value, "Shape"),
        (3, Value, "Shape"),
        (4, Value, "Shape"),
        (5, Value, "./%2E"),
        (6, Value, "./x&y"),
        (7, Value, "Refused"),
        (8, Value, "Refused"),
        (9, Value, "Refused"),
    ];
    for (lang, ext) in [(Language::JavaScript, "js"), (Language::TypeScript, "tsx")] {
        assert_eq!(
            specifier_rows(source, lang, ext),
            expected.map(|(line, kind, text)| (line, kind, text.to_owned()))
        );
    }
}

#[test]
fn specifier_cap_counts_rejections_and_discards_partial_results() {
    let source = "import './a';\nimport '';";
    assert!(
        matches!(Labels::specifier_sites(source, Language::JavaScript, "js", 2).unwrap(), CallSites::Complete { specifiers, .. } if specifiers.len() == 2)
    );
    assert!(matches!(
        Labels::specifier_sites(source, Language::JavaScript, "js", 1).unwrap(),
        CallSites::SpecifierCap
    ));
}

#[test]
fn the_contract_distinguishes_a_specifier_parent_lookup_from_a_child_field_read() {
    let climb = "fn specifier_kind(node: Node) { let statement = node .\n parent (); }";
    let field = "fn specifier_kind(node: Node) { let parent_field = node.child_by_field_name(\"condition\"); }";
    assert!(has_forbidden_call_form(climb, ".parent("));
    assert!(!has_forbidden_call_form(field, ".parent("));
}

#[test]
fn graph_walk_and_shared_shape_use_no_per_identifier_lookups() {
    fn region<'a>(source: &'a str, name: &str) -> &'a str {
        source
            .split_once(&format!("// BEGIN {name}\n"))
            .unwrap()
            .1
            .split_once(&format!("// END {name}\n"))
            .unwrap()
            .0
    }

    let source = include_str!("roles.rs");
    let walk = region(source, "GRAPH CURSOR WALK");
    let shape = region(source, "SHARED CALL SHAPE");
    for forbidden in [
        ".parent(",
        ".next_sibling(",
        ".prev_sibling(",
        ".descendant_for",
        "node_at(",
        "is_callee(",
        "call_shape(",
        "below_import(",
        "is_macro_argument_callee(",
        ".holder(",
    ] {
        for text in [walk, shape] {
            assert!(
                !has_forbidden_call_form(text, forbidden),
                "forbidden form {forbidden}"
            );
        }
    }
    assert!(walk.contains("decide_call_shape("));
    for movement in ["goto_first_child(", "goto_next_sibling(", "goto_parent("] {
        assert!(walk.contains(movement));
    }
}

// ============================================================================
// What the engine says about a name
// ============================================================================

/// The 1-based lines where the engine gives `name` each role.
#[derive(Debug, Default)]
struct EngineSites {
    defs: BTreeSet<u32>,
    calls: BTreeSet<u32>,
    imports: BTreeSet<u32>,
    refs: BTreeSet<u32>,
    comments: BTreeSet<u32>,
    strings: BTreeSet<u32>,
}

/// The kind of one disagreement between the engine and the oracle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    DefMissed,
    DefExtra,
    CallMissed,
    CallExtra,
    ImportMissed,
    ImportExtra,
}

/// One disagreement: fixture label, word, kind, 1-based line.
type Mismatch = (&'static str, String, Gap, u32);

fn is_word_char(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// Byte offsets where `name` occurs as a whole word.
fn occurrences(source: &str, name: &str) -> Vec<usize> {
    source
        .match_indices(name)
        .map(|(start, _)| start)
        .filter(|&start| {
            !is_word_char(source[..start].chars().next_back())
                && !is_word_char(source[start + name.len()..].chars().next())
        })
        .collect()
}

fn line_of(source: &str, byte: usize) -> u32 {
    let newlines = source.as_bytes()[..byte]
        .iter()
        .filter(|&&b| b == b'\n')
        .count();
    u32::try_from(newlines + 1).unwrap()
}

fn labels_of(fixture: &Fixture) -> Labels {
    Labels::new(fixture.source, fixture.lang, fixture.ext)
        .unwrap_or_else(|e| panic!("{}: {e:?}", fixture.label))
}

/// Label `fixture` once and read the role of each occurrence of each word of
/// `names`.
fn engine_sites(fixture: &Fixture, names: &BTreeSet<&str>) -> BTreeMap<String, EngineSites> {
    let source = fixture.source;
    let labels = labels_of(fixture);
    names
        .iter()
        .map(|&name| {
            let mut sites = EngineSites::default();
            for start in occurrences(source, name) {
                let line = line_of(source, start);
                let lines = match labels.role(&(start..start + name.len())) {
                    Role::Def => &mut sites.defs,
                    Role::Call => &mut sites.calls,
                    Role::Import => &mut sites.imports,
                    Role::Comment => &mut sites.comments,
                    Role::StringLit => &mut sites.strings,
                    Role::Ref => &mut sites.refs,
                    other => panic!("{} {name}: unexpected role {other:?}", fixture.label),
                };
                lines.insert(line);
            }
            (name.to_string(), sites)
        })
        .collect()
}

/// Every word (`[A-Za-z_][A-Za-z0-9_]*`) of `source`.
fn words(source: &str) -> BTreeSet<&str> {
    let mut found = BTreeSet::new();
    let mut start = None;
    for (i, c) in source.char_indices().chain([(source.len(), ' ')]) {
        let word_char = c.is_ascii_alphanumeric() || c == '_';
        match (start, word_char) {
            (None, true) if !c.is_ascii_digit() => start = Some(i),
            (Some(s), false) => {
                found.insert(&source[s..i]);
                start = None;
            }
            _ => {}
        }
    }
    found
}

fn lines(sites: &[u32]) -> BTreeSet<u32> {
    sites.iter().copied().collect()
}

/// Compare the oracle with the engine for every word of one fixture. Returns
/// the disagreements and the count of oracle sites compared.
fn compare(fixture: &Fixture) -> (BTreeSet<Mismatch>, usize) {
    let names = words(fixture.source);
    let engine = engine_sites(fixture, &names);
    let mut mismatches = BTreeSet::new();
    let mut compared = 0usize;

    for name in &names {
        let oracle = role_sites(fixture.oracle, fixture.source, name)
            .unwrap_or_else(|e| panic!("{} {name}: {e:#}", fixture.label));
        let RoleSites {
            defs,
            calls,
            imports,
            ..
        } = &oracle;
        let seen = &engine[*name];
        let mut check = |missed, extra, oracle_lines: &[u32], engine_lines: &BTreeSet<u32>| {
            let oracle_lines = lines(oracle_lines);
            for &line in oracle_lines.difference(engine_lines) {
                mismatches.insert((fixture.label, name.to_string(), missed, line));
            }
            for &line in engine_lines.difference(&oracle_lines) {
                mismatches.insert((fixture.label, name.to_string(), extra, line));
            }
        };
        check(Gap::DefMissed, Gap::DefExtra, defs, &seen.defs);
        check(Gap::CallMissed, Gap::CallExtra, calls, &seen.calls);
        check(Gap::ImportMissed, Gap::ImportExtra, imports, &seen.imports);
        compared += defs.len() + calls.len() + imports.len();
    }
    (mismatches, compared)
}

/// Words that the fixtures put in a comment or in a string, found by reading
/// each fixture: (fixture label, word, comment lines, string lines).
const TEXT_ROWS: &[(&str, &str, &[u32], &[u32])] = &[
    ("rust", "render", &[4], &[11]),
    ("python", "build", &[4], &[16]),
    ("typescript", "fetchAll", &[27], &[]),
    ("typescript", "db", &[], &[1, 3]),
    ("tsx", "fetchAll", &[27], &[]),
    ("tsx-jsx", "Card", &[8], &[4]),
    ("javascript", "load", &[13], &[14]),
    ("go", "Serve", &[23], &[24]),
    ("go", "fmt", &[], &[4]),
];

// ============================================================================
// Agreement with the oracle
// ============================================================================

#[test]
fn engine_roles_agree_with_the_role_oracle() {
    let mut mismatches = BTreeSet::new();
    for fixture in fixtures() {
        let (found, compared) = compare(&fixture);
        eprintln!(
            "role agreement {:<10} {compared:>3} oracle sites, {:>2} mismatches",
            fixture.label,
            found.len()
        );
        assert!(compared > 0, "{} compared no oracle site", fixture.label);
        mismatches.extend(found);
    }
    assert!(
        mismatches.is_empty(),
        "the engine and the role oracle disagree: {mismatches:#?}"
    );
}

#[test]
fn comment_and_string_occurrences_get_the_text_roles_and_are_never_oracle_sites() {
    let fixtures = fixtures();
    for &(label, name, comment_lines, string_lines) in TEXT_ROWS {
        let fixture = fixtures
            .iter()
            .find(|f| f.label == label)
            .unwrap_or_else(|| panic!("no fixture {label}"));
        let names = BTreeSet::from([name]);
        let seen = &engine_sites(fixture, &names)[name];
        assert_eq!(
            seen.comments,
            lines(comment_lines),
            "{label} {name}: comments"
        );
        assert_eq!(seen.strings, lines(string_lines), "{label} {name}: strings");

        let oracle = role_sites(fixture.oracle, fixture.source, name).unwrap();
        for line in comment_lines.iter().chain(string_lines) {
            let site = [&oracle.defs, &oracle.calls, &oracle.imports]
                .iter()
                .any(|sites| sites.contains(line) && !seen.refs.contains(line));
            assert!(
                !site,
                "{label} {name}: the oracle has a site on line {line}, which holds the word \
                 only in a comment or a string"
            );
        }
    }
}

// ============================================================================
// The rules, one by one
// ============================================================================

/// The role of the first whole-word occurrence of `needle` at or after the
/// first occurrence of `after` (or of the start).
fn role_of(lang: Language, ext: &str, source: &str, after: &str, needle: &str) -> Role {
    let labels = Labels::new(source, lang, ext).unwrap();
    let from = source.find(after).unwrap();
    let start = occurrences(source, needle)
        .into_iter()
        .find(|&s| s >= from)
        .unwrap_or_else(|| panic!("no {needle:?} after {after:?}"));
    labels.role(&(start..start + needle.len()))
}

#[test]
fn a_call_in_python_ruby_and_go_gets_the_call_role() {
    let python = "def build():\n    pass\n\ndef main():\n    build()\n    obj.build()\n";
    assert_eq!(
        role_of(Language::Python, "py", python, "def main", "build"),
        Role::Call
    );
    assert_eq!(
        role_of(Language::Python, "py", python, "obj.", "build"),
        Role::Call
    );

    let ruby = "def build(x)\nend\n\ndef main\n  build(1)\n  obj.build\n  Widget.create(2)\nend\n";
    assert_eq!(
        role_of(Language::Ruby, "rb", ruby, "def main", "build"),
        Role::Call
    );
    assert_eq!(
        role_of(Language::Ruby, "rb", ruby, "obj.", "build"),
        Role::Call
    );
    assert_eq!(
        role_of(Language::Ruby, "rb", ruby, "Widget", "create"),
        Role::Call
    );
    assert_eq!(
        role_of(Language::Ruby, "rb", ruby, "Widget", "Widget"),
        Role::Ref,
        "the receiver of a method call is not the callee"
    );
    assert_eq!(role_of(Language::Ruby, "rb", ruby, "", "build"), Role::Def);

    let go = "package main\n\nfunc Serve() {}\n\nfunc main() {\n\tServe()\n\ts.Serve()\n\tgo Serve()\n}\n";
    assert_eq!(
        role_of(Language::Go, "go", go, "func main", "Serve"),
        Role::Call
    );
    assert_eq!(role_of(Language::Go, "go", go, "s.", "Serve"), Role::Call);
    assert_eq!(
        role_of(Language::Go, "go", go, "go Serve", "Serve"),
        Role::Call
    );
}

#[test]
fn a_tsx_file_with_jsx_labels_the_definition_and_the_call() {
    let tsx = "import { Card } from \"./card\";\n\nfunction Page() {\n  return <Card title=\"x\" />;\n}\nconst top = Card();\n";
    assert_eq!(
        role_of(Language::TypeScript, "tsx", tsx, "", "Page"),
        Role::Def
    );
    assert_eq!(
        role_of(Language::TypeScript, "tsx", tsx, "const top", "Card"),
        Role::Call
    );
    assert_eq!(
        role_of(Language::TypeScript, "tsx", tsx, "", "Card"),
        Role::Import,
        "the first occurrence is the import"
    );
    assert_eq!(
        role_of(Language::TypeScript, "tsx", tsx, "return", "Card"),
        Role::Ref,
        "a JSX element is not a call"
    );
}

#[test]
fn the_callee_table_covers_the_languages_without_an_oracle() {
    let cases: [(Language, &str, &str, &str, &str); 6] = [
        (
            Language::Java,
            "java",
            "class A { void run() { helper(1); obj.helper(2); new Helper(); } }\n",
            "helper(1)",
            "helper",
        ),
        (
            Language::CSharp,
            "cs",
            "class A { void Run() { Helper(1); obj.Helper(2); } }\n",
            "Helper(1)",
            "Helper",
        ),
        (
            Language::C,
            "c",
            "void run(void) { helper(1); }\n",
            "helper(1)",
            "helper",
        ),
        (
            Language::Cpp,
            "cpp",
            "void run() { obj.helper(1); }\n",
            "obj.helper",
            "helper",
        ),
        (
            Language::Kotlin,
            "kt",
            "fun run() { helper(1) }\n",
            "helper(1)",
            "helper",
        ),
        (
            Language::Swift,
            "swift",
            "func run() { helper(1) }\n",
            "helper(1)",
            "helper",
        ),
    ];
    for (lang, ext, source, after, needle) in cases {
        assert_eq!(
            role_of(lang, ext, source, after, needle),
            Role::Call,
            "{lang:?}: {source}"
        );
    }
    let bash = "run() { helper 1; }\nhelper() { :; }\n";
    assert_eq!(
        role_of(Language::Bash, "sh", bash, "helper 1", "helper"),
        Role::Call
    );
}

#[test]
fn a_receiver_a_path_segment_and_an_argument_are_references_not_calls() {
    let rust = "fn run() { view::render(); panel.render(); apply(render); }\nfn render() {}\n";
    assert_eq!(role_of(Language::Rust, "rs", rust, "", "view"), Role::Ref);
    assert_eq!(
        role_of(Language::Rust, "rs", rust, "view::", "render"),
        Role::Call
    );
    assert_eq!(
        role_of(Language::Rust, "rs", rust, "panel", "panel"),
        Role::Ref
    );
    assert_eq!(
        role_of(Language::Rust, "rs", rust, "apply(", "render"),
        Role::Ref
    );
}

#[test]
fn macro_block_tokens_keep_their_roles_and_source_order() {
    let source = "tools::outer! {\nfn first() { later(); }\n\
                  tools::inner! { fn second() { later(); } }\n}";
    let labels = Labels::new(source, Language::Rust, "rs").unwrap();
    let inner = source.find("inner!").unwrap();
    assert_eq!(labels.role(&(inner..inner + "inner".len())), Role::Call);
    assert_eq!(
        labels.call_shape(source, inner),
        (CallShape::Other, Some("inner"))
    );
    assert_eq!(labels.role(&(0.."tools".len())), Role::Ref);
    let calls = labels.called_names(
        source,
        |_| true,
        NameCap {
            count: 3,
            bytes: 30,
        },
    );
    assert_eq!(
        calls
            .kept
            .iter()
            .map(|c| (c.name.as_str(), c.line))
            .collect::<Vec<_>>(),
        [("outer", 1), ("later", 2), ("inner", 3)]
    );

    let seeds = Labels::seed_scan(source, Language::Rust, "rs").unwrap();
    assert_eq!(seeds.names, ["first", "second"]);
    let graph = Labels::for_graph(source, Language::Rust, "rs").unwrap();
    assert!(matches!(
        graph.call_sites(source, 3, None, 0),
        CallSites::CallCap
    ));
    let CallSites::Complete { sites, uses, .. } = graph.call_sites(
        source,
        4,
        Some(&|name| name == "tools" || name == "inner"),
        2,
    ) else {
        panic!("four call sites fit")
    };
    assert_eq!(
        sites
            .iter()
            .map(|s| (&source[s.name.clone()], s.is_macro, s.holder))
            .collect::<Vec<_>>(),
        [
            ("outer", true, None),
            ("later", false, Some(0)),
            ("inner", true, None),
            ("later", false, Some(1))
        ]
    );
    assert_eq!(
        uses.iter()
            .map(|s| (&source[s.name.clone()], s.line, s.role))
            .collect::<Vec<_>>(),
        [("tools", 1, UseRole::Ref), ("tools", 3, UseRole::Ref)]
    );
}

#[test]
fn macro_block_cut_copy_preserves_the_first_tree_labels() {
    let nesting = (AstWalkConfig::DEFAULT_MAX_DEPTH / 4) as usize;
    let body = format!(" const DEEP: u16 = {}0; ", "1+".repeat(2 * nesting));
    let source = format!(
        "{}wrap! {{{body}}}{}",
        "mod m {".repeat(nesting),
        "}".repeat(nesting)
    );
    let labels = Labels::new(&source, Language::Rust, "rs").unwrap();
    assert!(labels.extra_parse_bytes() > source.len());
    let macro_start = source.find("wrap!").unwrap();
    let deep_start = source.find("DEEP").unwrap();
    assert_eq!(labels.role(&(macro_start..macro_start + 4)), Role::Call);
    assert_eq!(labels.role(&(deep_start..deep_start + 4)), Role::Ref);
    assert_eq!(labels.holder(deep_start).unwrap().name, "m");
}

#[test]
fn a_call_inside_a_rust_macro_argument_gets_the_call_role() {
    let source = "fn t() {\n    assert_eq!(strip_ansi(input), 1);\n    \
                  assert!(view::paint(x));\n    assert!(panel.draw(y));\n}\n";
    assert_eq!(
        role_of(Language::Rust, "rs", source, "assert_eq", "strip_ansi"),
        Role::Call
    );
    assert_eq!(
        role_of(Language::Rust, "rs", source, "assert!(view", "paint"),
        Role::Call
    );
    assert_eq!(
        role_of(Language::Rust, "rs", source, "assert!(panel", "draw"),
        Role::Call
    );
    // The receiver and the path segment are not callees.
    assert_eq!(
        role_of(Language::Rust, "rs", source, "assert!(view", "view"),
        Role::Ref
    );
    assert_eq!(
        role_of(Language::Rust, "rs", source, "assert!(panel", "panel"),
        Role::Ref
    );
}

#[test]
fn a_plain_argument_and_a_definition_in_a_macro_argument_are_not_calls() {
    let source = "fn t() {\n    assert_eq!(strip_ansi(input), 1);\n    \
                  keep!(fn made(a: u8) {});\n    keep!(struct Shape(u8););\n    \
                  keep!(nested!(inner));\n    keep!(table[slot]);\n}\n";
    assert_eq!(
        role_of(Language::Rust, "rs", source, "assert_eq", "input"),
        Role::Ref
    );
    assert_ne!(
        role_of(Language::Rust, "rs", source, "keep!(fn", "made"),
        Role::Call
    );
    assert_ne!(
        role_of(Language::Rust, "rs", source, "keep!(struct", "Shape"),
        Role::Call
    );
    // A nested macro name is followed by `!`, so the token rule does not match it.
    assert_eq!(
        role_of(Language::Rust, "rs", source, "keep!(nested", "nested"),
        Role::Ref
    );
    assert_eq!(
        role_of(Language::Rust, "rs", source, "keep!(nested", "inner"),
        Role::Ref
    );
    // An index is a bracketed token tree, not a parenthesised one.
    assert_eq!(
        role_of(Language::Rust, "rs", source, "keep!(table", "table"),
        Role::Ref
    );
}

#[test]
fn an_import_needs_an_import_node_above_the_identifier() {
    let ts =
        "import { a } from \"./a\";\nexport { b } from \"./b\";\nexport { c };\nconst c = 1;\n";
    assert_eq!(
        role_of(Language::TypeScript, "ts", ts, "", "a"),
        Role::Import
    );
    assert_eq!(
        role_of(Language::TypeScript, "ts", ts, "", "b"),
        Role::Import
    );
    assert_eq!(
        role_of(Language::TypeScript, "ts", ts, "export { c }", "c"),
        Role::Ref,
        "an export with no source is not an import"
    );
    let rust = "use std::fmt::Display;\nfn f(d: Display) {}\n";
    assert_eq!(
        role_of(Language::Rust, "rs", rust, "", "Display"),
        Role::Import
    );
    assert_eq!(
        role_of(Language::Rust, "rs", rust, "fn f", "Display"),
        Role::Ref
    );
}

#[test]
fn a_declared_name_is_a_def_only_when_the_match_is_the_whole_name() {
    let rust = "fn launch_worker() {}\n";
    let labels = Labels::new(rust, Language::Rust, "rs").unwrap();
    assert_eq!(labels.role(&(3..16)), Role::Def);
    assert_eq!(
        labels.role(&(3..9)),
        Role::Ref,
        "part of the name is not the name"
    );
    let labelling = Labelling::Labelled(labels);
    for (range, expected) in [(3..16, Some((1, 1))), (3..9, None)] {
        let hit = labelling.classify_line(rust, 0, [range], false).unwrap();
        assert_eq!(hit.def_lines, expected);
    }
}

#[test]
fn markdown_and_data_formats_give_text_outside_comments_and_strings() {
    let md = "# launch\n\nlaunch the worker <!-- launch -->\n";
    let labels = Labels::new(md, Language::Markdown, "md").unwrap();
    assert_eq!(labels.role(&(2..8)), Role::Text);

    let json = "{\"launch\": \"launch now\"}\n";
    let labels = Labels::new(json, Language::Json, "json").unwrap();
    assert_eq!(labels.role(&(2..8)), Role::Text, "a key is text");
    assert_eq!(labels.role(&(12..18)), Role::StringLit);

    assert_eq!(Labels::text().role(&(0..3)), Role::Text);
}

#[test]
fn markdown_prose_and_code_blocks_are_text_not_comments() {
    let md =
        "# launch\n\nlaunch the worker\n\n- launch item\n\n> launch quote\n\n```\nlaunch();\n```\n";
    let labels = Labels::new(md, Language::Markdown, "md").unwrap();
    for (at, what) in [
        (md.find("launch the").unwrap(), "a paragraph"),
        (md.find("launch item").unwrap(), "a list item"),
        (md.find("launch quote").unwrap(), "a block quote"),
        (md.find("launch();").unwrap(), "a code block"),
    ] {
        assert_eq!(labels.role(&(at..at + 6)), Role::Text, "{what} is text");
    }
}

/// Sources of one language that hold the word `needle` once, and only inside a
/// comment (`comments`) or only inside a string (`strings`). Each source is
/// one form of the comment or the string of the language.
struct TextForms {
    /// The file extension the engine parses the sources with.
    ext: &'static str,
    comments: &'static [&'static str],
    strings: &'static [&'static str],
}

/// Every language of `rskim_core`. [`text_forms`] has no wildcard arm: a new
/// `Language` variant does not compile until it has a row there, and this list
/// must name it for the test below to read that row.
const LANGUAGES: [Language; 18] = [
    Language::TypeScript,
    Language::JavaScript,
    Language::Python,
    Language::Rust,
    Language::Go,
    Language::Java,
    Language::Markdown,
    Language::Json,
    Language::Yaml,
    Language::C,
    Language::Cpp,
    Language::Toml,
    Language::CSharp,
    Language::Ruby,
    Language::Sql,
    Language::Kotlin,
    Language::Swift,
    Language::Bash,
];

/// The comment and string forms of each language, read off its grammar
/// (`node-types.json` at the pinned version).
fn text_forms(lang: Language) -> TextForms {
    match lang {
        Language::TypeScript => TextForms {
            ext: "ts",
            comments: &[
                "// needle\nconst a = 1;\n",
                "/* needle */ const a = 1;\n",
                "<!-- needle -->\nconst a = 1;\n",
            ],
            strings: &[
                "const s = \"needle\";\n",
                "const s = `needle`;\n",
                "const s = `${a} needle`;\n",
            ],
        },
        Language::JavaScript => TextForms {
            ext: "js",
            comments: &[
                "// needle\nconst a = 1;\n",
                "/* needle */ const a = 1;\n",
                "<!-- needle -->\nconst a = 1;\n",
            ],
            strings: &[
                "const s = \"needle\";\n",
                "const s = `needle`;\n",
                "const s = `${a} needle`;\n",
            ],
        },
        Language::Python => TextForms {
            ext: "py",
            comments: &["# needle\na = 1\n"],
            strings: &[
                "s = \"needle\"\n",
                "def f():\n    \"\"\"needle\"\"\"\n",
                "s = f\"needle {a}\"\n",
            ],
        },
        Language::Rust => TextForms {
            ext: "rs",
            comments: &[
                "// needle\nfn f() {}\n",
                "/* needle */ fn f() {}\n",
                "/// needle\nfn f() {}\n",
            ],
            strings: &[
                "fn f() { let s = \"needle\"; }\n",
                "fn f() { let s = r#\"needle\"#; }\n",
            ],
        },
        Language::Go => TextForms {
            ext: "go",
            comments: &["// needle\npackage a\n", "/* needle */\npackage a\n"],
            strings: &[
                "package a\nvar s = \"needle\"\n",
                "package a\nvar s = `needle`\n",
            ],
        },
        Language::Java => TextForms {
            ext: "java",
            comments: &["// needle\nclass A {}\n", "/* needle */ class A {}\n"],
            strings: &[
                "class A { String s = \"needle\"; }\n",
                "class A { String s = \"\"\"\n    needle\n    \"\"\"; }\n",
            ],
        },
        Language::C => TextForms {
            ext: "c",
            comments: &["// needle\nint a;\n", "/* needle */ int a;\n"],
            strings: &["const char *s = \"needle\";\n"],
        },
        Language::Cpp => TextForms {
            ext: "cpp",
            comments: &["// needle\nint a;\n", "/* needle */ int a;\n"],
            strings: &[
                "const char *s = \"needle\";\n",
                "const char *s = R\"(needle)\";\n",
            ],
        },
        Language::CSharp => TextForms {
            ext: "cs",
            comments: &["// needle\nclass A {}\n", "/* needle */ class A {}\n"],
            strings: &[
                "class A { string s = \"needle\"; }\n",
                "class A { string s = @\"needle\"; }\n",
                "class A { string s = $\"needle {a}\"; }\n",
                "class A { string s = \"\"\"needle\"\"\"; }\n",
            ],
        },
        Language::Ruby => TextForms {
            ext: "rb",
            comments: &["# needle\na = 1\n", "=begin\nneedle\n=end\na = 1\n"],
            strings: &[
                "s = \"needle\"\n",
                "s = 'needle'\n",
                "s = <<~TEXT\n  needle\nTEXT\n",
            ],
        },
        Language::Sql => TextForms {
            ext: "sql",
            comments: &["-- needle\nSELECT 1;\n", "/* needle */ SELECT 1;\n"],
            strings: &["SELECT 'needle';\n"],
        },
        Language::Kotlin => TextForms {
            ext: "kt",
            comments: &["// needle\nval a = 1\n", "/* needle */ val a = 1\n"],
            strings: &[
                "val s = \"needle\"\n",
                "val s = \"\"\"needle\"\"\"\n",
                "val s = \"needle $a\"\n",
            ],
        },
        Language::Swift => TextForms {
            ext: "swift",
            comments: &["// needle\nlet a = 1\n", "/* needle */\nlet a = 1\n"],
            strings: &[
                "let s = \"needle\"\n",
                "let s = \"\"\"\n    needle\n    \"\"\"\n",
                "let s = #\"needle\"#\n",
            ],
        },
        Language::Bash => TextForms {
            ext: "sh",
            comments: &["# needle\necho a\n"],
            strings: &[
                "echo \"needle\"\n",
                "echo 'needle'\n",
                "echo $'needle'\n",
                "cat <<EOF\nneedle\nEOF\n",
            ],
        },
        Language::Json => TextForms {
            ext: "json",
            comments: &[],
            strings: &["{\"k\": \"needle\"}\n"],
        },
        Language::Yaml => TextForms {
            ext: "yaml",
            comments: &["# needle\nk: v\n"],
            strings: &["k: \"needle\"\n"],
        },
        Language::Toml => TextForms {
            ext: "toml",
            comments: &["# needle\nk = 1\n"],
            strings: &["k = \"needle\"\n"],
        },
        // A Markdown file has no comments and no strings: its prose is text
        // (see `markdown_prose_and_code_blocks_are_text_not_comments`).
        Language::Markdown => TextForms {
            ext: "md",
            comments: &[],
            strings: &[],
        },
    }
}

#[test]
fn a_word_in_a_comment_or_a_string_gets_that_role_in_every_language() {
    let mut wrong = Vec::new();
    for lang in LANGUAGES {
        let forms = text_forms(lang);
        for (what, sources, want) in [
            ("comment", forms.comments, Role::Comment),
            ("string", forms.strings, Role::StringLit),
        ] {
            for source in sources {
                let got = role_of(lang, forms.ext, source, "", "needle");
                if got != want {
                    wrong.push(format!("{lang:?} {what} {source:?}: {got:?}"));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "a word in a comment or a string must get the comment or string role: {wrong:#?}"
    );
}

#[test]
fn a_name_inside_a_string_interpolation_is_a_reference_not_a_string() {
    let cases: [(Language, &str, &str); 7] = [
        (Language::JavaScript, "js", "const s = `a ${foo} b`;\n"),
        (Language::Python, "py", "s = f\"{foo} x\"\n"),
        (Language::Ruby, "rb", "s = \"#{foo} x\"\n"),
        (Language::Kotlin, "kt", "val s = \"${foo} x\"\n"),
        (Language::Swift, "swift", "let s = \"\\(foo) x\"\n"),
        (Language::Bash, "sh", "echo \"$foo x\"\n"),
        (
            Language::CSharp,
            "cs",
            "class A { string s = $\"{foo} x\"; }\n",
        ),
    ];
    for (lang, ext, source) in cases {
        assert_eq!(
            role_of(lang, ext, source, "", "foo"),
            Role::Ref,
            "{lang:?}: {source:?}"
        );
    }
}

#[test]
fn a_sql_number_a_boolean_and_null_are_references_not_strings() {
    let source = "SELECT 'x', 42, TRUE, NULL;\n";
    for word in ["42", "TRUE", "NULL"] {
        assert_eq!(
            role_of(Language::Sql, "sql", source, "", word),
            Role::Ref,
            "{word}"
        );
    }
}

// ============================================================================
// Lines
// ============================================================================

fn classify(
    labelling: &Labelling,
    line: &str,
    matches: impl IntoIterator<Item = std::ops::Range<usize>>,
    identifier: bool,
) -> super::LineHit {
    labelling
        .classify_line(line, 0, matches, identifier)
        .unwrap()
}

#[test]
fn a_line_takes_the_best_role_among_its_matches() {
    let source = "// run\nfn run() { run(); }\n";
    let labelling = Labelling::Labelled(Labels::new(source, Language::Rust, "rs").unwrap());
    // The line `fn run() { run(); }` starts at byte 7: the def, then the call.
    let line = "fn run() { run(); }";
    let hit = labelling
        .classify_line(line, 7, vec![15..18, 3..6], true)
        .unwrap();
    assert_eq!(hit.role, Role::Def);
    assert_eq!(hit.column, 3);
    assert_eq!(hit.def_lines, Some((2, 2)));
}

#[test]
fn a_hit_inside_a_longer_identifier_is_partial_and_needs_no_parse() {
    let line = "export function launchWorkerPool(";
    let unlabelled = Labelling::Unlabelled(Unlabelled::Budget);
    let hit = classify(&unlabelled, line, std::iter::once(16..28), true);
    assert_eq!(hit.role, Role::Partial);
    assert!(is_partial(line, &(16..28)));
    // Not an identifier query: the file's state decides.
    let hit = classify(&unlabelled, line, std::iter::once(16..28), false);
    assert_eq!(hit.role, Role::Unlabelled);
}

#[test]
fn a_line_with_a_whole_hit_and_a_partial_hit_is_not_partial() {
    let line = "launchWorker(launchWorkerPool)";
    let unlabelled = Labelling::Unlabelled(Unlabelled::Budget);
    let hit = classify(&unlabelled, line, vec![0..12, 13..25], true);
    assert_eq!(hit.role, Role::Unlabelled);
    assert_eq!(hit.column, 0);
}

#[test]
fn the_holder_is_the_enclosing_declaration_or_none_at_the_top_level() {
    let source = "const TOP: u32 = helper();\nfn outer() {\n    helper();\n}\nfn helper() {}\n";
    let labels = Labels::new(source, Language::Rust, "rs").unwrap();
    let in_outer = source.find("    helper").unwrap() + 4;
    let holder = labels.holder(in_outer).unwrap();
    assert_eq!(holder.name, "outer");
    assert_eq!((holder.first_line, holder.last_line), (2, 4));
    assert_eq!(labels.holder(source.find("helper()").unwrap()), None);
    assert_eq!(Labels::text().holder(3), None);
}

#[test]
fn the_declaration_keyword_is_a_whole_word_before_the_match() {
    let rust = declaration_keywords(Language::Rust);
    assert!(has_declaration_keyword("pub(super) fn ", rust));
    assert!(has_declaration_keyword("    struct ", rust));
    assert!(!has_declaration_keyword("let defn = ", rust));
    assert!(!has_declaration_keyword("my_fn_helper(", rust));
    assert!(!has_declaration_keyword("fn", &[]));
    assert!(declaration_keywords(Language::Json).is_empty());
    assert!(declaration_keywords(Language::Python).contains(&"def"));
}

#[test]
fn role_tiers_are_in_the_documented_order() {
    let keys: Vec<&str> = Role::ALL.iter().map(|r| r.key()).collect();
    assert_eq!(
        keys,
        [
            "def",
            "call",
            "ref",
            "unlabelled",
            "import",
            "string",
            "comment",
            "text",
            "partial"
        ]
    );
    assert!(Role::ALL.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(Role::Def.tier(), 0);
    assert_eq!(Role::Partial.tier(), 8);
}

#[test]
fn a_partial_hit_in_a_parsed_file_has_no_holder() {
    let source = "fn outer() {\n    launchWorkerPool();\n}\n";
    let labelling = Labelling::Labelled(Labels::new(source, Language::Rust, "rs").unwrap());
    let line = "    launchWorkerPool();";

    let hit = labelling
        .classify_line(line, 13, std::iter::once(4..16), true)
        .unwrap();

    assert_eq!(hit.role, Role::Partial);
    assert_eq!(hit.holder, None);
    assert_eq!(hit.def_lines, None);
}

fn comment_winner(source: &str, lang: Language, ext: &str, words: &[&str]) -> Option<String> {
    Labels::new(source, lang, ext)
        .unwrap()
        .word_definitions(source, words, super::MAX_NAME_BYTES)
        .best_word_declaration()
        .map(|best| best.site.name)
}

const DOC_QUERY: &[&str] = &["fetch", "data", "lock"];

fn rust_comment_winner(source: &str) -> Option<String> {
    comment_winner(source, Language::Rust, "rs", DOC_QUERY)
}

#[test]
fn comment_selection_counts_the_union_and_can_win_without_name_words() {
    let source = "fn fetch_data() {}\n// fetch FETCH data lock\nfn run() {}\n";
    assert_eq!(rust_comment_winner(source).as_deref(), Some("run"));
}

#[test]
fn comment_selection_prefers_more_name_words_before_name_position() {
    let source = "// fetch data lock\nfn fetch() {}\n// lock\nfn fetch_data() {}\n";
    let labels = Labels::new(source, Language::Rust, "rs").unwrap();
    let scored = labels.word_definitions(source, DOC_QUERY, super::MAX_NAME_BYTES);
    assert_eq!(scored.matches.len(), 2);
    // The first spelling survives deduplication; name words are not doc-only.
    let site = &scored.matches[0];
    assert_eq!(site.comment_mask & !site.name_mask, 0b110);
    assert_eq!(
        scored.best_word_declaration().unwrap().site.name,
        "fetch_data"
    );
}

#[test]
fn comment_selection_breaks_equal_pairs_by_name_line_and_needs_two_distinct_words() {
    let source =
        "// data\nfn fetch_first() {}\n// data lock\nfn second() {}\n// lock\nfn data_third() {}";
    assert_eq!(rust_comment_winner(source).as_deref(), Some("fetch_first"));
    let source = "// FETCH fetch\nfn fetch() {}";
    assert_eq!(rust_comment_winner(source), None);
}

#[test]
fn comment_selection_accepts_touching_comments_in_code_grammars() {
    for (lang, ext, source) in [
        (
            Language::Rust,
            "rs",
            "/// fetch\n// data\n/** lock */\nfn run() {}",
        ),
        (
            Language::TypeScript,
            "ts",
            "// fetch\n/* data lock */\nfunction run() {}",
        ),
        (
            Language::Go,
            "go",
            "package p\n/* fetch */\n// data lock\nfunc run() {}",
        ),
        (
            Language::Java,
            "java",
            "class C {\n// fetch\n/** data lock */\nvoid run() {}\n}",
        ),
    ] {
        assert_eq!(
            comment_winner(source, lang, ext, DOC_QUERY).as_deref(),
            Some("run"),
            "{source}"
        );
    }
}

#[test]
fn comment_selection_accepts_each_comment_form_alone_in_each_grammar() {
    for (lang, ext, before, definition) in [
        (Language::Rust, "rs", "", "fn run() {}"),
        (Language::TypeScript, "ts", "", "function run() {}"),
        (Language::Go, "go", "package p\n", "func run() {}"),
        (Language::Java, "java", "class C {\n", "void run() {}\n}"),
    ] {
        for comment in [
            "// fetch data",
            "/* fetch data */",
            "/** fetch data */",
            "/*\n * fetch data\n */",
        ] {
            let source = format!("{before}{comment}\n{definition}");
            assert_eq!(
                comment_winner(&source, lang, ext, DOC_QUERY).as_deref(),
                Some("run"),
                "{source}"
            );
        }
    }
    assert_eq!(
        rust_comment_winner("/// fetch data\nfn run() {}").as_deref(),
        Some("run")
    );
}

#[test]
fn comment_selection_checks_the_opener_not_the_closer_and_rejects_inner_docs() {
    for prefix in [
        "fn other() {} // fetch data\n",
        "fn other() {} /* fetch\ndata */\n",
        "// fetch data\n//! fetch\n//! data\n",
        "// fetch data\n/*! fetch\ndata */\n",
    ] {
        assert_eq!(
            rust_comment_winner(&format!("{prefix}fn run() {{}}")),
            None,
            "{prefix}"
        );
    }
    assert_eq!(
        rust_comment_winner("/* fetch\ndata */\nfn run() {}").as_deref(),
        Some("run")
    );
}

#[test]
fn comment_selection_keeps_the_group_after_a_second_comment_on_the_row() {
    for source in [
        "/* fetch data */ /* lock */\nfn run() {}",
        "/* fetch\ndata */ // lock\nfn run() {}",
        "/* fetch data */ /* lock\nlock */\nfn run() {}",
        "// fetch data\n#[inline] // lock\nfn run() {}",
    ] {
        let labels = Labels::new(source, Language::Rust, "rs").unwrap();
        let scored = labels.word_definitions(source, DOC_QUERY, super::MAX_NAME_BYTES);
        assert_eq!(scored.matches.len(), 1, "{source}");
        // Only the comment that starts the row gives words.
        assert_eq!(scored.matches[0].comment_mask, 0b011, "{source}");
    }
    for source in [
        "/* fetch data */ /* lock */ fn run() {}",
        "/* fetch data */ /* lock */\n\nfn run() {}",
        "/* fetch data */ //! lock\nfn run() {}",
        "// fetch data\nuse std::fmt; // lock\nfn run() {}",
    ] {
        assert_eq!(rust_comment_winner(source), None, "{source}");
    }
}

#[test]
fn comment_selection_ignores_a_byte_order_mark_before_the_first_comment() {
    let source = "\u{feff}/** fetch data */\nexport function run() {}\n";
    assert_eq!(
        comment_winner(source, Language::TypeScript, "ts", DOC_QUERY).as_deref(),
        Some("run")
    );
    let source = "\u{feff}// fetch data\nfn run() {}\n";
    assert_eq!(rust_comment_winner(source).as_deref(), Some("run"));
}

#[test]
fn comment_selection_stops_at_a_blank_row_but_keeps_block_gaps_and_crlf() {
    assert_eq!(rust_comment_winner("// fetch data\n \t\nfn run() {}"), None);
    let source = "/* fetch\r\n\r\ndata */ \t\r\n/// lock \t\r\nfn run() {}";
    assert_eq!(rust_comment_winner(source).as_deref(), Some("run"));
}

#[test]
fn comment_selection_skips_attributes_and_decorators_but_not_statements() {
    let source = "// fetch\n#[allow(\n  lock\n)]\n// data\n#[data]\nfn run() {}";
    assert_eq!(rust_comment_winner(source).as_deref(), Some("run"));
    assert_eq!(rust_comment_winner("// fetch\n#[data]\nfn run() {}"), None);
    assert_eq!(
        rust_comment_winner("// fetch data\n#[test]\n\nfn run() {}"),
        None
    );
    assert_eq!(
        rust_comment_winner("// fetch data lock\nfn first() {} fn fetch_data() {}").as_deref(),
        Some("first")
    );
    let source = "class C {\n// fetch data\n@trace\nrun() {}\n}";
    assert_eq!(
        comment_winner(source, Language::TypeScript, "ts", DOC_QUERY).as_deref(),
        Some("run")
    );
}

#[test]
fn comment_selection_continues_through_same_row_attributes_and_decorators() {
    let mut wrong = Vec::new();
    for (lang, ext, source) in [
        (
            Language::Rust,
            "rs",
            "/// fetch data\n#[inline] pub fn run() {}",
        ),
        (
            Language::Rust,
            "rs",
            "/// fetch data\n#[a] #[b]\nfn run() {}",
        ),
        (
            Language::TypeScript,
            "ts",
            "class C {\n// fetch data\n@trace() run() {}\n}",
        ),
    ] {
        let labels = Labels::new(source, lang, ext).unwrap();
        comment_tree_declaration(&labels, "run");
        if comment_winner(source, lang, ext, DOC_QUERY).as_deref() != Some("run") {
            wrong.push(source);
        }
    }
    assert!(wrong.is_empty(), "missing comment evidence: {wrong:?}");
}

#[test]
fn comment_selection_stops_at_a_statement_or_a_same_row_comment() {
    for (source, expected) in [
        ("/* fetch data */ fn run() {}", None),
        (
            "// fetch data\n#[inline] fn other() {} fn run() {}",
            Some("other"),
        ),
        ("// fetch data\n#[inline] use std::fmt;\nfn run() {}", None),
    ] {
        let labels = Labels::new(source, Language::Rust, "rs").unwrap();
        let scored = labels.word_definitions(source, DOC_QUERY, super::MAX_NAME_BYTES);
        let names: Vec<_> = scored
            .matches
            .iter()
            .map(|hit| hit.declaration.name.as_str())
            .collect();
        assert_eq!(names, expected.as_slice(), "{source}");
    }
}

#[test]
fn comment_selection_follows_a_same_byte_wrapper_to_its_first_child_only() {
    let source = "class C\n# fetch data\ndef first; end\ndef second; end\nend\n";
    let labels = Labels::new(source, Language::Ruby, "rb").unwrap();
    let first = comment_tree_declaration(&labels, "first");
    let second = comment_tree_declaration(&labels, "second");
    let body = first.parent().unwrap();
    assert_eq!(body.kind(), "body_statement");
    assert_eq!(body.start_byte(), first.start_byte());
    assert_eq!(body.prev_named_sibling().unwrap().kind(), "comment");
    assert_eq!(second.parent(), Some(body));

    let scored = labels.word_definitions(source, DOC_QUERY, super::MAX_NAME_BYTES);
    let names: Vec<_> = scored
        .matches
        .iter()
        .map(|hit| hit.declaration.name.as_str())
        .collect();
    assert_eq!(names, ["first"]);
}

#[test]
fn comment_selection_uses_the_outermost_typescript_declaration_anchor() {
    let mut wrong = Vec::new();
    for (source, wrappers) in [
        (
            "declare function Run(): void;",
            &["ambient_declaration"][..],
        ),
        (
            "export declare function Run(): void;",
            &["ambient_declaration", "export_statement"][..],
        ),
        ("declare class Run {}", &["ambient_declaration"][..]),
        (
            "export default function Run() {}",
            &["export_statement"][..],
        ),
        ("export abstract class Run {}", &["export_statement"][..]),
    ] {
        let source = format!("// fetch data\n{source}");
        let labels = Labels::new(&source, Language::TypeScript, "ts").unwrap();
        let mut node = comment_tree_declaration(&labels, "Run");
        for &wrapper in wrappers {
            node = node.parent().unwrap();
            assert_eq!(node.kind(), wrapper, "{source}");
        }
        assert_eq!(node.prev_named_sibling().unwrap().kind(), "comment");
        if comment_winner(&source, Language::TypeScript, "ts", DOC_QUERY).as_deref() != Some("Run")
        {
            wrong.push(source);
        }
    }
    assert!(wrong.is_empty(), "missing comment evidence: {wrong:?}");
}

#[test]
fn comment_selection_anchors_to_syntax_wrappers() {
    for source in [
        "// fetch data\nexport const run = () => {};",
        "// fetch data\nexport const\n  run = () => {};",
        "// fetch data\nlet run = () => {};",
    ] {
        assert_eq!(
            comment_winner(source, Language::TypeScript, "ts", DOC_QUERY).as_deref(),
            Some("run"),
            "{source}"
        );
    }
    let source = "package p\n// fetch data\ntype\nRun struct{}\n";
    assert_eq!(
        comment_winner(source, Language::Go, "go", DOC_QUERY).as_deref(),
        Some("Run")
    );
    let source = "package p\n// fetch data\nconst (\nRun = 1\n)\n";
    assert_eq!(comment_winner(source, Language::Go, "go", DOC_QUERY), None);
}

#[test]
fn comment_selection_pins_javascript_and_typescript_wrappers() {
    use Language::{JavaScript as Js, TypeScript as Ts};
    for (lang, ext, source, expected) in [
        (
            Js,
            "js",
            "// fetch data\nexport const run = () => {};",
            Some("run"),
        ),
        (Js, "js", "// fetch data\nvar run = () => {};", Some("run")),
        (
            Js,
            "js",
            "// fetch data\nexport default class run {}",
            Some("run"),
        ),
        (
            Js,
            "js",
            "@dec\n// fetch data\nexport class run {}",
            Some("run"),
        ),
        (
            Js,
            "js",
            "// fetch data\nexport function* run() {}",
            Some("run"),
        ),
        (
            Ts,
            "ts",
            "// fetch data\nexport interface run { a: number }",
            Some("run"),
        ),
        (
            Ts,
            "ts",
            "// fetch data\nexport type run = number;",
            Some("run"),
        ),
        (
            Ts,
            "ts",
            "// fetch data\nexport enum run { A }",
            Some("run"),
        ),
        (
            Ts,
            "ts",
            "// fetch data\n@Component({})\nexport class run {}",
            Some("run"),
        ),
        (
            Ts,
            "tsx",
            "// fetch data\nexport const run = () => <span>ok</span>;",
            Some("run"),
        ),
        (
            Js,
            "js",
            "// fetch data\nmodule.exports = function run() {};",
            None,
        ),
    ] {
        assert_eq!(
            comment_winner(source, lang, ext, DOC_QUERY).as_deref(),
            expected,
            "{source}"
        );
        if ext == "tsx" {
            let labels = Labels::new(source, lang, ext).unwrap();
            let Parts::Code { tree, .. } = &labels.parts else {
                panic!("expected code labels");
            };
            assert!(!tree.root_node().has_error());
        }
    }
}

#[test]
fn comment_selection_uses_a_binding_comment_before_its_list_comment() {
    for (lang, ext, keyword) in [
        (Language::TypeScript, "ts", "export const"),
        (Language::JavaScript, "js", "var"),
    ] {
        let source = format!(
            "// fetch data\n{keyword}\n// fetch data lock\nfirst = () => {{}},\nsecond = () => {{}};"
        );
        let labels = Labels::new(&source, lang, ext).unwrap();
        let scored = labels.word_definitions(&source, DOC_QUERY, super::MAX_NAME_BYTES);
        let evidence: Vec<_> = scored
            .matches
            .iter()
            .map(|hit| {
                (
                    hit.declaration.name.as_str(),
                    hit.doc_words(DOC_QUERY).join(" "),
                )
            })
            .collect();
        assert_eq!(
            evidence,
            [
                ("first", "fetch data lock".to_owned()),
                ("second", "fetch data".to_owned())
            ],
            "{source}"
        );
    }
}

#[test]
fn comment_selection_attaches_wrapped_types_methods_and_functions() {
    let mut wrong = Vec::new();
    for (lang, ext, source, expected) in [
        (
            Language::C,
            "c",
            "// fetch data\ntypedef struct store { int id; } store_t;",
            "store",
        ),
        (
            Language::C,
            "c",
            "// fetch data\ntypedef enum mode { Off } mode_t;",
            "mode",
        ),
        (
            Language::Cpp,
            "cpp",
            "// fetch data\ntemplate <typename T>\nclass Vault {};",
            "Vault",
        ),
        (
            Language::Ruby,
            "rb",
            "class Client\n# fetch data\nprivate def backoff; end\nend",
            "backoff",
        ),
        (
            Language::Ruby,
            "rb",
            "module Client\n# fetch data\nmodule_function def backoff; end\nend",
            "backoff",
        ),
        (
            Language::Kotlin,
            "kt",
            "// fetch data\n@Throws(IOException::class)\nfun backoff() {}\nclass Tail",
            "backoff",
        ),
    ] {
        let actual = comment_winner(source, lang, ext, DOC_QUERY);
        if actual.as_deref() != Some(expected) {
            wrong.push((source, actual, expected));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn comment_selection_reads_only_the_gap_after_an_annotation() {
    let mut wrong = Vec::new();
    for (lang, ext, source, expected) in [
        (
            Language::Java,
            "java",
            "class C {\n@Override\n// fetch data\nvoid run() {}\n}",
            Some("run"),
        ),
        (
            Language::Java,
            "java",
            "class C {\n@Override\nvoid run() {\n// fetch data\n}\n}",
            None,
        ),
        (
            Language::TypeScript,
            "ts",
            "@dec()\n// fetch data\nexport class run {}",
            Some("run"),
        ),
        (
            Language::TypeScript,
            "ts",
            "@dec()\n// fetch data\nclass run {}",
            Some("run"),
        ),
        (
            Language::TypeScript,
            "ts",
            "// fetch\n@dec()\n// data\nclass run {}",
            Some("run"),
        ),
        (
            Language::TypeScript,
            "ts",
            "@dec()\nclass run {\n// fetch data\n}",
            None,
        ),
        (
            Language::Kotlin,
            "kt",
            "@dec(1)\n// fetch data\nprivate fun run() {}",
            Some("run"),
        ),
        (
            Language::Kotlin,
            "kt",
            "class C {\n@dec(1)\n// fetch data\nfun run() {}\n}",
            Some("run"),
        ),
        (
            Language::Kotlin,
            "kt",
            "@dec(1)\nprivate fun run() {\n// fetch data\n}",
            None,
        ),
        (
            Language::Kotlin,
            "kt",
            "// fetch data\n@dec(1)\n\nfun run() {}\nclass Tail",
            None,
        ),
    ] {
        let actual = comment_winner(source, lang, ext, DOC_QUERY);
        if actual.as_deref() != expected {
            wrong.push((source, actual, expected));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn comment_selection_c_types_need_bodies() {
    let mut wrong = Vec::new();
    for (lang, ext, source, expected) in [
        (
            Language::C,
            "c",
            "struct C {\n// fetch data\nstruct Entry *head;\n};",
            None,
        ),
        (
            Language::C,
            "c",
            "int f(\n// fetch data\nstruct Entry *head\n);",
            None,
        ),
        (
            Language::C,
            "c",
            "// fetch data\nenum Color get_color(void);",
            None,
        ),
        (Language::C, "c", "// fetch data\nstruct Entry;", None),
        (
            Language::Cpp,
            "cpp",
            "// fetch data\nclass Entry *get_entry();",
            None,
        ),
        (
            Language::C,
            "c",
            "// fetch data\nstruct Entry { int id; };",
            Some("Entry"),
        ),
        (
            Language::Cpp,
            "cpp",
            "// fetch data\nstruct Entry { int id; };",
            Some("Entry"),
        ),
    ] {
        let actual = comment_winner(source, lang, ext, DOC_QUERY);
        if actual.as_deref() != expected {
            wrong.push((source, actual, expected));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn comment_selection_reads_a_cpp_qualified_function_that_returns_a_reference() {
    let source = "// fetch data\nEntry &Space::finder() { return state; }";
    assert_eq!(
        comment_winner(source, Language::Cpp, "cpp", DOC_QUERY).as_deref(),
        Some("finder")
    );
}

#[test]
fn comment_selection_c_function_names_come_from_the_declarator() {
    let mut wrong = Vec::new();
    for (lang, ext, source, expected) in [
        (
            Language::C,
            "c",
            "// fetch data\nint finder(void) { return 42; }",
            "finder",
        ),
        (
            Language::C,
            "c",
            "// fetch data\nstruct Entry *finder(int id) { return 0; }",
            "finder",
        ),
        (
            Language::C,
            "c",
            "// fetch data\nstruct Entry { int id; } *finder(void) { return 0; }",
            "finder",
        ),
        (
            Language::C,
            "c",
            "// fetch data\nvoid (*finder(int i))(void) { return 0; }",
            "finder",
        ),
        (
            Language::Cpp,
            "cpp",
            "// fetch data\nstruct Entry *Space::finder(int id) { return nullptr; }",
            "finder",
        ),
        (
            Language::Cpp,
            "cpp",
            "// fetch data\ntemplate <typename T>\nstruct Entry *finder(T id) { return nullptr; }",
            "finder",
        ),
    ] {
        let labels = Labels::new(source, lang, ext).unwrap();
        let scored = labels.word_definitions(source, DOC_QUERY, super::MAX_NAME_BYTES);
        let names: Vec<_> = scored
            .matches
            .iter()
            .map(|hit| hit.declaration.name.as_str())
            .collect();
        if names != [expected] {
            wrong.push((source, names.join(", "), expected));
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn comment_selection_covers_top_level_and_member_declarations_across_grammars() {
    use Language::*;
    let cases = [
        (
            Rust,
            "rs",
            "// fetch data\nstruct Run;\nimpl Run {\n// fetch data\nfn first() {}\n// fetch data\nfn second() {}\n}",
            true,
        ),
        (
            TypeScript,
            "ts",
            "// fetch data\nclass Run {\n// fetch data\nfirst(): void {}\n// fetch data\nsecond(): void {}\n}",
            true,
        ),
        (
            JavaScript,
            "js",
            "// fetch data\nclass Run {\n// fetch data\nfirst() {}\n// fetch data\nsecond() {}\n}",
            true,
        ),
        (
            Python,
            "py",
            "class Run:\n    'fetch data'\n    def first(self):\n        'fetch data'\n    def second(self):\n        'fetch data'\n",
            true,
        ),
        (
            Go,
            "go",
            "package p\n// fetch data\ntype Run struct{}\n// fetch data\nfunc (Run) first() {}\n// fetch data\nfunc (Run) second() {}\n",
            true,
        ),
        (
            Java,
            "java",
            "// fetch data\nclass Run {\n// fetch data\nvoid first() {}\n// fetch data\nvoid second() {}\n}",
            true,
        ),
        (C, "c", "// fetch data\nstruct Run { int field; };", false),
        (
            Cpp,
            "cpp",
            "// fetch data\nclass Run {\n// fetch data\nstruct first {};\n// fetch data\nstruct second {};\n};",
            true,
        ),
        (
            CSharp,
            "cs",
            "// fetch data\nclass Run {\n// fetch data\nvoid first() {}\n// fetch data\nvoid second() {}\n}",
            true,
        ),
        (
            Ruby,
            "rb",
            "# fetch data\nclass Run\n# fetch data\ndef first; end\n# fetch data\ndef second; end\nend\n",
            true,
        ),
        (
            Kotlin,
            "kt",
            "// fetch data\nclass Run {\n// fetch data\nfun first() {}\n// fetch data\nfun second() {}\n}\n",
            true,
        ),
        (
            Swift,
            "swift",
            "// fetch data\nclass Run {\n// fetch data\nfunc first() {}\n// fetch data\nfunc second() {}\n}\n",
            true,
        ),
        (Bash, "sh", "# fetch data\nRun() { :; }\n", false),
    ];
    let mut wrong = Vec::new();
    for (lang, ext, source, has_members) in cases {
        let labels = Labels::new(source, lang, ext).unwrap();
        let expected = if has_members {
            &["Run", "first", "second"][..]
        } else {
            &["Run"][..]
        };
        let Parts::Code { tree, decls, .. } = &labels.parts else {
            wrong.push(format!("{lang:?}: no code labels"));
            continue;
        };
        if tree.root_node().has_error()
            || !expected
                .iter()
                .all(|name| decls.iter().any(|decl| decl.name == *name))
        {
            wrong.push(format!(
                "{lang:?}: wrong fixture: {}",
                tree.root_node().to_sexp()
            ));
            continue;
        }
        let scored = labels.word_definitions(source, DOC_QUERY, super::MAX_NAME_BYTES);
        let names: Vec<_> = scored
            .matches
            .iter()
            .map(|hit| hit.declaration.name.as_str())
            .collect();
        if names != expected {
            wrong.push(format!("{lang:?}: got {names:?}, want {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn comment_selection_does_not_treat_namespaces_or_sql_objects_as_declarations() {
    use rskim_core::{Parser, declarations};

    for (lang, ext, source, node_kind) in [
        (
            Language::TypeScript,
            "ts",
            "// fetch data\nnamespace Run { export function member() {} }",
            "internal_module",
        ),
        (
            Language::Sql,
            "sql",
            "-- fetch data\nCREATE TABLE Run (id INTEGER);",
            "create_table",
        ),
        (
            Language::Sql,
            "sql",
            "-- fetch data\nCREATE FUNCTION Run() RETURNS integer LANGUAGE sql AS $$ SELECT 1; $$;",
            "create_function",
        ),
    ] {
        let mut parser = Parser::new(lang).unwrap();
        let tree = parser.parse(source).unwrap();
        let shape = tree.root_node().to_sexp();
        assert!(!tree.root_node().has_error(), "{shape}");
        assert!(shape.contains(node_kind), "{shape}");
        let scan = declarations(&tree, source, lang);
        assert!(!scan.truncated);
        let expected: &[&str] = if lang == Language::TypeScript {
            &["member"]
        } else {
            &[]
        };
        let names: Vec<_> = scan.decls.iter().map(|decl| decl.name.as_str()).collect();
        assert_eq!(names, expected, "{shape}");
        assert_eq!(comment_winner(source, lang, ext, DOC_QUERY), None);
    }
}

#[test]
fn comment_selection_accepts_only_the_first_plain_python_string() {
    for (source, name) in [
        (
            "@trace\ndef run():\n    # other\n    r'fetch data'\n",
            "run",
        ),
        (
            "class Run:\n    U\"fetch data\" # after the string\n",
            "Run",
        ),
    ] {
        assert_eq!(
            comment_winner(source, Language::Python, "py", DOC_QUERY).as_deref(),
            Some(name)
        );
    }
    for source in [
        "# fetch data\ndef run(): pass\n",
        "def run():\n    b'fetch data'\n",
        "def run():\n    f'fetch data'\n",
        "def run():\n    f'fetch {data}'\n",
        "def run():\n    'fetch ' 'data'\n",
        "def run():\n    pass\n    'fetch data'\n",
    ] {
        assert_eq!(
            comment_winner(source, Language::Python, "py", DOC_QUERY),
            None,
            "{source}"
        );
    }
}

#[test]
fn comment_selection_uses_content_words_in_full_questions() {
    for (query, name, decoy) in [
        (
            "where is the symlink loop check",
            "check_symlink_loop",
            "where_is_the_check",
        ),
        (
            "what is the hyperlink format",
            "HyperlinkFormat",
            "what_is_the_format",
        ),
    ] {
        let source = format!("// {decoy}\nfn {decoy}() {{}}\nfn {name}() {{}}");
        let words = query.split_whitespace().collect::<Vec<_>>();
        assert_eq!(
            comment_winner(&source, Language::Rust, "rs", &words).as_deref(),
            Some(name)
        );
    }
}

#[test]
fn comment_selection_uses_the_fixed_common_word_list() {
    let words: std::collections::HashSet<_> =
        super::COMMON_WORDS.split_ascii_whitespace().collect();
    assert_eq!(words.len(), 60);
    for word in words {
        assert!(
            super::definition_words(&[word, "fetch", "data"]).eq([(1, "fetch"), (2, "data")]),
            "{word}"
        );
    }
}

#[test]
fn all_is_a_counted_word() {
    let (scan, _) = super::super::build_query(&{
        let args = ["the all fetch".to_owned()];
        match super::super::args::parse_flags(&args).unwrap() {
            super::super::args::SearchAction::Query(flags) => *flags,
            other => panic!("expected a query, got {other:?}"),
        }
    })
    .unwrap();
    assert_eq!(scan.words, ["all", "fetch"]);
}

#[test]
fn comment_selection_keeps_all_words_when_fewer_than_two_content_words_remain() {
    assert_eq!(
        comment_winner("fn from_str() {}", Language::Rust, "rs", &["from", "str"]).as_deref(),
        Some("from_str")
    );
}

#[test]
fn comment_selection_reports_only_counted_doc_words() {
    let source = "// The DATA comes FROM the fetch step.\nfn fetch() {}";
    let query = ["The", "DATA", "FROM", "fetch"];
    let labels = Labels::new(source, Language::Rust, "rs").unwrap();
    let best = labels
        .word_definitions(source, &query, super::MAX_NAME_BYTES)
        .best_word_declaration()
        .unwrap();
    assert_eq!(best.doc_words, ["DATA"]);
}

#[test]
fn comment_selection_skips_complete_lint_spans_without_ending_the_group() {
    for order in [
        "eslint-disable-next-line",
        "eslint quotes:",
        "prettier-ignore",
        "biome-ignore",
        "@ts-ignore",
        "@ts-expect-error",
        "@ts-nocheck",
        "noqa:",
        "type: ignore",
        "pylint:",
        "mypy:",
        "clippy::",
        "rustfmt::skip",
        "nolint:",
        "NOLINTNEXTLINE(",
        "rubocop:disable",
        "shellcheck disable=",
        "ktlint-disable",
        "swiftlint:disable",
        "CHECKSTYLE:OFF",
        "noinspection",
        "ReSharper disable",
        "clang-format off",
        "fmt: off",
    ] {
        for span in [
            format!("// {order} lock"),
            format!("/*\n * {order}\n * lock\n */"),
        ] {
            let source = format!("// fetch\n{span}\n// data\nfn run() {{}}");
            let labels = Labels::new(&source, Language::Rust, "rs").unwrap();
            let scored = labels.word_definitions(&source, DOC_QUERY, super::MAX_NAME_BYTES);
            assert_eq!(scored.matches[0].comment_mask, 0b011, "{source}");
        }
    }
}

#[test]
fn comment_selection_keeps_prose_and_skips_only_a_whole_disabled_call() {
    assert_eq!(rust_comment_winner("// fetch_data();\nfn run() {}"), None);
    for comment in [
        "// TODO: fetch data with eslint-disable",
        "// eslint-disablement can hide fetch data",
        "/* See the steps below.\n * eslint-disable helps fetch data here. */",
        "// TODO: use fetch_data(); after the check.",
        "/// fetch_data();",
    ] {
        let source = format!("{comment}\nfn run() {{}}");
        assert_eq!(
            rust_comment_winner(&source).as_deref(),
            Some("run"),
            "{source}"
        );
    }
}

#[test]
fn comment_selection_tokenizes_a_long_block_once() {
    use super::super::matcher::NAME_TOKEN_PASSES;
    let query = [
        "alfa", "bravo", "charlie", "delta", "echo", "foxtrot", "golf", "hotel", "india", "juliet",
        "kilo", "lima", "mike", "november", "oscar", "papa",
    ];
    let pad = "metadata ".repeat(200);
    let source = format!("/* {pad}Alfa\n * {pad}Papa */\nfn run() {{}}");
    let labels = Labels::new(&source, Language::Rust, "rs").unwrap();
    NAME_TOKEN_PASSES.with(|passes| passes.set(0));
    let best = labels
        .word_definitions(&source, &query, super::MAX_NAME_BYTES)
        .best_word_declaration()
        .unwrap();
    assert_eq!(best.doc_words, ["alfa", "papa"]);
    assert_eq!(NAME_TOKEN_PASSES.with(std::cell::Cell::get), 2); // Block and name.
}

#[test]
fn comment_selection_keeps_exact_tokens_for_sixteen_words_on_long_lines() {
    let words = [
        "fetch", "data", "lock", "busy", "read", "write", "cache", "http", "port", "42", "URL",
        "proxy", "Café", "café", "setup", "teardown",
    ];
    let pad = "metadata ".repeat(185);
    let source = format!(
        "/* {pad}FetchData, CACHE HTTPPort42; Café.\n * {pad}URLProxy (read_write). metateardown */\nfn lock() {{}}"
    );
    let labels = Labels::new(&source, Language::Rust, "rs").unwrap();
    let scored = labels.word_definitions(&source, &words, super::MAX_NAME_BYTES);
    assert_eq!(scored.matches.len(), 1);
    assert_eq!(
        scored.matches[0].doc_words(&scored.distinct_words),
        [
            "fetch", "data", "read", "write", "cache", "http", "port", "42", "URL", "proxy", "Café"
        ]
    );
}

#[test]
fn comment_selection_limits_lines_bytes_and_incomplete_words() {
    let rows = "// text\n".repeat(39);
    assert_eq!(
        rust_comment_winner(&format!("{rows}// fetch data\n// lock\nfn run() {{}}")).as_deref(),
        Some("run")
    );
    assert_eq!(
        rust_comment_winner(&format!("{rows}// fetch\n// data\nfn run() {{}}")),
        None
    );
    for (extra, tail, want) in [
        (0, "data ", Some("run")),
        (1, "data ", None),
        (0, "dataset", None),
        (1, "édata", None),
    ] {
        let pad = " ".repeat(4096 - "// fetch ".len() - "data".len() + extra);
        let source = format!("// fetch {pad}{tail}\nfn run() {{}}");
        assert_eq!(rust_comment_winner(&source).as_deref(), want);
    }
}

#[test]
fn comment_selection_shares_evidence_for_many_definitions_and_walks_deep_bodies() {
    const MANY: usize = 64;
    let work = &super::super::doc_comment::COMMENT_WORK;
    let nodes_in = |labels: &Labels| match &labels.parts {
        Parts::Code { tree, .. } => tree.root_node().descendant_count(),
        _ => panic!("expected code declarations"),
    };
    let variables = (0..MANY)
        .map(|i| format!("run{i} = () => 1"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!("// fetch data\nexport const {variables};");
    let labels = Labels::new(&source, Language::TypeScript, "ts").unwrap();
    work.with(|counter| counter.set((0, 0, 0)));
    let scored = labels.word_definitions(&source, DOC_QUERY, super::MAX_NAME_BYTES);
    assert_eq!(scored.matches.len(), MANY);
    let (nodes, bytes, tests) = work.with(std::cell::Cell::get);
    assert!((1..=nodes_in(&labels)).contains(&nodes));
    assert!(bytes <= 2 * source.len());
    assert_eq!(tests, (MANY + 1) * DOC_QUERY.len());

    for attr in ["#[data]\n", "#[data] "] {
        let source = format!("// fetch data\n{}fn run() {{}}", attr.repeat(MANY));
        work.with(|counter| counter.set((0, 0, 0)));
        assert_eq!(rust_comment_winner(&source).as_deref(), Some("run"));
        let (nodes, bytes, tests) = work.with(std::cell::Cell::get);
        assert!((MANY..=source.len()).contains(&nodes));
        assert!(bytes < 40, "attribute text must not be read for evidence");
        assert_eq!(tests, 2 * DOC_QUERY.len());
    }

    let mut source = String::new();
    use std::fmt::Write as _;
    for i in 0..MANY {
        let indent = "    ".repeat(i);
        writeln!(source, "{indent}def run{i}():\n{indent}    'fetch data'").unwrap();
    }
    let labels = Labels::new(&source, Language::Python, "py").unwrap();
    work.with(|counter| counter.set((0, 0, 0)));
    let scored = labels.word_definitions(&source, DOC_QUERY, super::MAX_NAME_BYTES);
    assert_eq!(scored.matches.len(), MANY);
    let (nodes, bytes, tests) = work.with(std::cell::Cell::get);
    assert!((MANY..=3 * nodes_in(&labels)).contains(&nodes));
    assert!(bytes <= 4 * MANY * "fetch data".len());
    assert_eq!(tests, 2 * MANY * DOC_QUERY.len());
}

#[test]
fn markdown_empty_headings_still_hold_their_section() {
    for heading in ["#", "#  ", "## ###"] {
        let source = format!("{heading}\n\nbody\n");
        let labels = Labels::new(&source, Language::Markdown, "md").unwrap();
        let holder = labels.holder(source.find("body").unwrap()).unwrap();

        assert_eq!(
            (
                holder.name.as_str(),
                holder.first_line,
                holder.last_line,
                holder.heading_last_line
            ),
            ("", 1, 3, Some(1))
        );
    }
}

#[test]
fn markdown_setext_sections_keep_nested_quote_bounds_with_crlf() {
    let source = "> Outer\r\n> =====\r\n> Outer body\r\n>\r\n> Inner\r\n> more\r\n> -----\r\n> Inner body\r\n";
    let labels = Labels::new(source, Language::Markdown, "md").unwrap();
    for (text, name, first_line, last_line, heading_last_line) in [
        ("Outer body", "Outer", 1, 8, 2),
        ("more", "Inner", 5, 8, 7),
        ("-----", "Inner", 5, 8, 7),
        ("Inner body", "Inner", 5, 8, 7),
    ] {
        let holder = labels.holder(source.find(text).unwrap()).unwrap();
        assert_eq!(
            (
                holder.name.as_str(),
                holder.first_line,
                holder.last_line,
                holder.heading_last_line
            ),
            (name, first_line, last_line, Some(heading_last_line)),
            "{text:?}"
        );
    }
}

#[test]
fn markdown_setext_syntax_without_a_final_line_end_has_no_holder() {
    for underline in ["=====", "-----"] {
        let source = format!("Title\n{underline}");
        let labels = Labels::new(&source, Language::Markdown, "md").unwrap();

        assert_eq!(labels.holder(0), None);
        assert_eq!(labels.holder("Title\n".len()), None);
    }
}

// ============================================================================
// The added place
// ============================================================================

/// The places of `source` beside its winners. Each line is offered as a hit
/// line: a line without a whole counted word records nothing.
fn chosen(source: &str, lang: Language, ext: &str, words: &[&str]) -> super::ChosenPlaces {
    let labels = Labels::new(source, lang, ext).unwrap();
    let scored = labels.word_definitions(source, words, super::MAX_NAME_BYTES);
    let declaration = scored.best_word_declaration();
    let name = scored.best_name_declaration();
    let Some(mut search) = scored.added_search(declaration.as_ref(), name.as_ref()) else {
        return super::ChosenPlaces::default();
    };
    let mut start = 0;
    for line in source.split_inclusive('\n') {
        search.note_line(start, line.trim_end_matches('\n'));
        start += line.len();
    }
    search.choose()
}

fn added_place(
    source: &str,
    lang: Language,
    ext: &str,
    words: &[&str],
) -> Option<super::BestDeclaration> {
    chosen(source, lang, ext, words).added
}

/// The names of the added place and the extra place of a Rust source.
fn place_names(source: &str, words: &[&str]) -> (Option<String>, Option<String>) {
    let places = chosen(source, Language::Rust, "rs", words);
    let name = |place: Option<super::BestDeclaration>| place.map(|place| place.site.name);
    (name(places.added), name(places.extra))
}

fn extra_name(source: &str, words: &[&str]) -> Option<String> {
    place_names(source, words).1
}

/// The name of the added place of a Rust source.
fn added_name(source: &str, words: &[&str]) -> Option<String> {
    added_place(source, Language::Rust, "rs", words).map(|place| place.site.name)
}

#[test]
fn one_word_in_the_name_and_one_in_the_body_make_the_added_place() {
    let source = "fn fetch_data() {}\n\nfn fetch_all() {\n    let data = 1;\n}\n";
    let place = added_place(source, Language::Rust, "rs", &["fetch", "data"]).unwrap();
    let site = &place.site;
    assert_eq!(
        (
            site.name.as_str(),
            site.line,
            site.first_line,
            site.end_line
        ),
        ("fetch_all", 3, 3, 5)
    );
    assert!(place.doc_words.is_empty() && !place.is_heading);
}

#[test]
fn the_added_place_reports_the_words_of_its_comment() {
    let source = "fn fetch_data_lock() {}\n\
        // The lock of it.\nfn fetch_all() {\n    let data = 1;\n}\n";
    let words = ["fetch", "data", "lock"];
    let labels = Labels::new(source, Language::Rust, "rs").unwrap();
    let scored = labels.word_definitions(source, &words, super::MAX_NAME_BYTES);
    let winner = scored.best_name_declaration();
    let mut search = scored.added_search(None, winner.as_ref()).unwrap();
    let at = source.find("    let data").unwrap();
    search.note_line(at, "    let data = 1;");
    let place = search.choose().added.unwrap();
    assert_eq!(
        (place.site.name.as_str(), place.doc_words.as_slice()),
        ("fetch_all", [String::from("lock")].as_slice())
    );
}

#[test]
fn body_words_are_whole_name_tokens() {
    for (body, expected) in [
        ("let data = 1;", true),
        ("self.read_data();", true),
        ("readData();", true),
        ("let database = 1;", false),
        ("let metadata = 1;", false),
    ] {
        let source = format!("fn fetch_all() {{\n    {body}\n}}\n");
        assert_eq!(
            added_name(&source, &["fetch", "data"]).is_some(),
            expected,
            "{body}"
        );
    }
}

#[test]
fn no_added_place_without_a_counted_word_in_the_name() {
    let source = "fn run() {\n    let fetch = data;\n}\n";
    assert_eq!(added_name(source, &["fetch", "data"]), None);
    // A common word in the name is not a counted word.
    let source = "fn the_run() {\n    let fetch = data;\n}\n";
    assert_eq!(added_name(source, &["the", "fetch", "data"]), None);
}

#[test]
fn no_added_place_around_or_inside_a_shown_place() {
    let around = "fn fetch_outer() {\n    let data = 1;\n    fn fetch_data() {}\n}\n";
    assert_eq!(added_name(around, &["fetch", "data"]), None);
    let inside = "fn fetch_data() {\n    fn fetch_inner() {\n        let data = 1;\n    }\n}\n";
    assert_eq!(added_name(inside, &["fetch", "data"]), None);
}

#[test]
fn no_added_place_if_two_places_show() {
    let source = "// fetch data lock\nfn run() {}\nfn fetch_data() {}\n\
        fn lock_all() {\n    let data = 1;\n}\n";
    let words = ["fetch", "data", "lock"];
    let labels = Labels::new(source, Language::Rust, "rs").unwrap();
    let scored = labels.word_definitions(source, &words, super::MAX_NAME_BYTES);
    let declaration = scored.best_word_declaration().unwrap();
    let name = scored.best_name_declaration().unwrap();
    assert_eq!(
        super::shown_places(Some(&declaration), Some(&name)).count(),
        2
    );
    assert_eq!(added_name(source, &words), None);
}

#[test]
fn a_definition_that_wins_twice_is_one_shown_place() {
    let source = "fn fetch_data() {}\nfn lock_all() {\n    let data = 1;\n}\n";
    let words = ["fetch", "data", "lock"];
    let labels = Labels::new(source, Language::Rust, "rs").unwrap();
    let scored = labels.word_definitions(source, &words, super::MAX_NAME_BYTES);
    let declaration = scored.best_word_declaration().unwrap();
    let name = scored.best_name_declaration().unwrap();
    assert_eq!(
        super::shown_places(Some(&declaration), Some(&name)).count(),
        1
    );
    assert_eq!(added_name(source, &words).as_deref(), Some("lock_all"));
}

#[test]
fn a_definition_of_200_lines_gets_body_words_and_one_of_201_gets_none() {
    for (lines, expected) in [(200, Some("fetch_all")), (201, None)] {
        let filler = "    step();\n".repeat(lines - 3);
        let source = format!("fn fetch_all() {{\n{filler}    let data = 1;\n}}\n");
        assert_eq!(source.lines().count(), lines);
        assert_eq!(
            added_name(&source, &["fetch", "data"]).as_deref(),
            expected,
            "{lines}"
        );
    }
}

#[test]
fn a_long_definition_still_counts_the_words_of_its_name_and_comment() {
    let filler = "    step();\n".repeat(300);
    let source = format!("// data\nfn fetch_all() {{\n{filler}}}\nfn fetch_lock_x() {{}}\n");
    let labels = Labels::new(&source, Language::Rust, "rs").unwrap();
    let words = ["fetch", "data", "lock"];
    let scored = labels.word_definitions(&source, &words, super::MAX_NAME_BYTES);
    let winner = scored.best_name_declaration();
    let search = scored.added_search(None, winner.as_ref()).unwrap();
    assert_eq!(search.choose().added.unwrap().site.name, "fetch_all");
}

#[test]
fn a_name_above_the_name_cap_is_counted_once_and_never_the_added_place() {
    let long = "x".repeat(super::MAX_NAME_BYTES);
    let source = format!("fn fetch_{long}() {{\n    let data = 1;\n}}\n");
    let labels = Labels::new(&source, Language::Rust, "rs").unwrap();
    let scored = labels.word_definitions(&source, &["fetch", "data"], super::MAX_NAME_BYTES);
    assert_eq!(scored.long_names, 1);
    assert_eq!(added_name(&source, &["fetch", "data"]), None);
}

#[test]
fn deep_nesting_needs_at_most_one_lookup_for_each_definition_and_word() {
    const DEPTH: usize = 40;
    let open: String = (0..DEPTH).map(|i| format!("fn fetch_{i}() {{\n")).collect();
    let body = "let data = 1; let lock = 2;\n".repeat(50);
    let source = format!("{open}{body}{}", "}\n".repeat(DEPTH));
    super::BODY_LOOKUPS.with(|lookups| lookups.set(0));
    let found = added_name(&source, &["fetch", "data", "lock"]);
    let lookups = super::BODY_LOOKUPS.with(std::cell::Cell::get);
    // All have the same words, so the shortest one wins.
    assert_eq!(found, Some(format!("fetch_{}", DEPTH - 1)));
    assert!((1..=DEPTH * 3).contains(&lookups), "{lookups}");
}

#[test]
fn body_words_stay_inside_the_byte_range_of_one_definition_on_a_shared_row() {
    let words = ["fetch", "data", "lock"];
    let source = "fn fetch_a() {} fn other() { let data = 1; }\n";
    assert_eq!(added_name(source, &words), None);
    let source = "fn fetch_a() { let lock = 1; } fn fetch_b() { let data = 1; let lock = 2; }\n";
    let place = added_place(source, Language::Rust, "rs", &words).unwrap();
    assert_eq!(
        (place.site.name.as_str(), place.name_column),
        ("fetch_b", source.find("fetch_b").unwrap())
    );
}

#[test]
fn the_added_place_order_is_all_words_then_comment_and_name_then_name_then_shorter_then_first() {
    let words = ["alfa", "bravo", "delta", "gamma"];
    // The pairs are (weaker, stronger). Each pair differs in one step of the order.
    let cases = [
        // Words in name, comment and body.
        (
            "fn alfa_x() {\n    bravo();\n}\n",
            "fn alfa_y() {\n    bravo(delta);\n}\n",
        ),
        // Words in name and comment.
        (
            "fn alfa_x() {\n    bravo(delta);\n}\n",
            "// bravo\nfn alfa_y() {\n    delta();\n}\n",
        ),
        // Words in the name.
        (
            "// bravo\nfn alfa_x() {\n    delta(gamma);\n}\n",
            "fn alfa_bravo_y() {\n    delta(gamma);\n}\n",
        ),
        // The shorter one.
        (
            "fn alfa_x() {\n    bravo_long_call();\n}\n",
            "fn alfa_y() {\n    bravo();\n}\n",
        ),
    ];
    // No winner is given, so both definitions of a pair are rivals.
    for (weaker, stronger) in cases {
        for source in [format!("{weaker}{stronger}"), format!("{stronger}{weaker}")] {
            let labels = Labels::new(&source, Language::Rust, "rs").unwrap();
            let scored = labels.word_definitions(&source, &words, super::MAX_NAME_BYTES);
            let mut search = scored.added_search(None, None).unwrap();
            let mut start = 0;
            for line in source.split_inclusive('\n') {
                search.note_line(start, line);
                start += line.len();
            }
            let found = search.choose().added.unwrap().site.name;
            assert!(found.ends_with("_y"), "{found}: {source}");
        }
    }
    let source = "fn alfa_x() {\n    bravo();\n}\nfn alfa_y() {\n    bravo();\n}\n";
    assert_eq!(added_name(source, &words).as_deref(), Some("alfa_x"));
}

#[test]
fn a_definition_in_a_macro_block_can_be_the_added_place() {
    let source = "cfg_rt! {\n    fn fetch_all() {\n        let data = 1;\n    }\n}\n";
    let place = added_place(source, Language::Rust, "rs", &["fetch", "data"]).unwrap();
    assert_eq!(
        (
            place.site.name.as_str(),
            place.site.line,
            place.site.end_line
        ),
        ("fetch_all", 2, 4)
    );
}

#[test]
fn a_type_can_be_the_added_place_and_markdown_and_c_functions_cannot() {
    let words = ["fetch", "data"];
    let source = "struct FetchState {\n    data: u8,\n}\n";
    assert_eq!(added_name(source, &words).as_deref(), Some("FetchState"));
    let markdown = "# fetch\n\ndata\n";
    assert!(added_place(markdown, Language::Markdown, "md", &words).is_none());
    let c = "void fetch_all(void) {\n    int data = 1;\n}\n";
    assert!(added_place(c, Language::C, "c", &words).is_none());
}

#[test]
fn one_counted_word_gives_no_added_place() {
    let source = "fn fetch_all() {\n    let fetch = 1;\n}\n";
    assert_eq!(added_name(source, &["fetch"]), None);
}

// ============================================================================
// The extra place
// ============================================================================

fn names(added: Option<&str>, extra: Option<&str>) -> (Option<String>, Option<String>) {
    (added.map(str::to_owned), extra.map(str::to_owned))
}

#[test]
fn two_body_words_make_the_extra_place_without_a_word_in_the_name() {
    let source = "fn run() {\n    let fetch = data;\n}\n";
    assert_eq!(
        place_names(source, &["fetch", "data"]),
        names(None, Some("run"))
    );
}

#[test]
fn a_stronger_definition_without_a_name_word_is_the_extra_place_beside_the_added_one() {
    let source = "fn fetch_all() {\n    let data = 1;\n}\nfn run() {\n    fetch(data, lock);\n}\n";
    assert_eq!(
        place_names(source, &["fetch", "data", "lock"]),
        names(Some("fetch_all"), Some("run"))
    );
}

#[test]
fn the_extra_place_order_is_the_order_of_the_added_place() {
    let source = "fn one() {\n    alfa(bravo);\n}\nfn two() {\n    alfa(bravo, delta);\n}\n";
    let words = ["alfa", "bravo", "delta"];
    assert_eq!(extra_name(source, &words).as_deref(), Some("two"));
    let source = "fn one_long_name() {\n    alfa(bravo);\n}\nfn two() {\n    alfa(bravo);\n}\n";
    assert_eq!(extra_name(source, &words).as_deref(), Some("two"));
}

#[test]
fn two_shown_places_leave_room_for_the_extra_place_only() {
    let source = "// fetch data lock\nfn run() {}\nfn fetch_data() {}\n\
        fn lock_all() {\n    let data = 1;\n}\n";
    assert_eq!(
        place_names(source, &["fetch", "data", "lock"]),
        names(None, Some("lock_all"))
    );
}

#[test]
fn no_extra_place_around_or_inside_a_shown_place() {
    let around = "fn outer() {\n    let data = fetch;\n    fn fetch_data() {}\n}\n";
    assert_eq!(extra_name(around, &["fetch", "data"]), None);
    let inside = "fn fetch_data() {\n    fn inner() {\n        fetch(data);\n    }\n}\n";
    assert_eq!(extra_name(inside, &["fetch", "data"]), None);
}

#[test]
fn no_extra_place_around_or_inside_the_added_place() {
    let inside =
        "fn fetch_all() {\n    let data = 1;\n    fn run() {\n        fetch(data);\n    }\n}\n";
    assert_eq!(
        place_names(inside, &["fetch", "data"]),
        names(Some("fetch_all"), None)
    );
    // The outer one holds more words, and it still gives way to the added place.
    let around = "fn run() {\n    lock();\n    fn fetch_all() {\n        let data = 1;\n    }\n}\n";
    assert_eq!(
        place_names(around, &["fetch", "data", "lock"]),
        names(Some("fetch_all"), None)
    );
}

#[test]
fn one_counted_word_or_an_ignored_word_gives_no_extra_place() {
    let source = "fn run() {\n    fetch(fetch);\n}\n";
    assert_eq!(extra_name(source, &["fetch"]), None);
    assert_eq!(extra_name(source, &["fetch", "data"]), None);
    let source = "fn run() {\n    the(fetch);\n}\n";
    assert_eq!(extra_name(source, &["the", "fetch", "data"]), None);
    let source = "fn run() {\n    the(fetch, data);\n}\n";
    assert_eq!(
        extra_name(source, &["the", "fetch", "data"]).as_deref(),
        Some("run")
    );
}

#[test]
fn an_extra_definition_of_200_lines_gets_body_words_and_one_of_201_gets_none() {
    for (lines, expected) in [(200, Some("run")), (201, None)] {
        let filler = "    step();\n".repeat(lines - 3);
        let source = format!("fn run() {{\n{filler}    let fetch = data;\n}}\n");
        assert_eq!(source.lines().count(), lines);
        assert_eq!(
            extra_name(&source, &["fetch", "data"]).as_deref(),
            expected,
            "{lines}"
        );
    }
}

#[test]
fn a_name_of_257_bytes_is_counted_once_and_never_the_extra_place() {
    for (bytes, listed, long_names) in [(256, true, 0), (257, false, 1)] {
        let name = "x".repeat(bytes);
        let source = format!("fn {name}() {{\n    fetch(data);\n}}\n");
        let labels = Labels::new(&source, Language::Rust, "rs").unwrap();
        let scored = labels.word_definitions(&source, &["fetch", "data"], super::MAX_NAME_BYTES);
        assert_eq!(scored.long_names, long_names, "{bytes}");
        assert_eq!(
            extra_name(&source, &["fetch", "data"]).is_some(),
            listed,
            "{bytes}"
        );
    }
}

#[test]
fn a_type_can_be_the_extra_place_and_markdown_and_c_and_cpp_functions_cannot() {
    let words = ["fetch", "data"];
    let source = "struct State {\n    fetch: u8,\n    data: u8,\n}\n";
    assert_eq!(extra_name(source, &words).as_deref(), Some("State"));
    let markdown = "# run\n\nfetch data\n";
    assert!(
        chosen(markdown, Language::Markdown, "md", &words)
            .extra
            .is_none()
    );
    let c = "void run(void) {\n    fetch(data);\n}\n// fetch data\nvoid go(void) {}\n";
    let places = chosen(c, Language::C, "c", &words);
    assert!(places.added.is_none() && places.extra.is_none());
    let cpp = "void run() {\n    fetch(data);\n}\nstruct Box {\n    void go() {\n        fetch(data);\n    }\n};\n";
    let extra = chosen(cpp, Language::Cpp, "cpp", &words).extra;
    assert_eq!(extra.map(|place| place.site.name).as_deref(), Some("Box"));
}

/// The places and the body lookups of one search for both of them.
fn places_and_lookups(source: &str, words: &[&str]) -> ((Option<String>, Option<String>), usize) {
    super::BODY_LOOKUPS.with(|lookups| lookups.set(0));
    let found = place_names(source, words);
    (found, super::BODY_LOOKUPS.with(std::cell::Cell::get))
}

#[test]
fn both_places_of_forty_nested_definitions_need_one_lookup_for_each_definition_and_word() {
    const DEPTH: usize = 40;
    // Only each second definition has a word in its name.
    let open: String = (0..DEPTH)
        .map(|i| {
            let stem = if i % 2 == 0 { "fetch" } else { "run" };
            format!("fn {stem}_{i}() {{\n")
        })
        .collect();
    let body = "let data = 1; let lock = 2;\n".repeat(50);
    let source = format!("{open}{body}{}", "}\n".repeat(DEPTH));
    let ((added, extra), lookups) = places_and_lookups(&source, &["fetch", "data", "lock"]);
    assert_eq!(added, Some(format!("fetch_{}", DEPTH - 2)));
    // Each other definition is around or inside the added place.
    assert_eq!(extra, None);
    assert!((1..=DEPTH * 3).contains(&lookups), "{lookups}");
}

#[test]
fn both_places_of_a_large_file_need_one_lookup_for_each_definition_and_word() {
    const MIB: usize = 1024 * 1024;
    // More definitions would pass the node cap of the declaration walk, so a
    // comment in each body brings the file to its full size.
    let definitions = 7_000;
    let filler = "x".repeat(MIB / definitions - 24);
    let source: String = (0..definitions)
        .map(|i| {
            let stem = if i % 2 == 0 { "fetch" } else { "run" };
            format!("fn {stem}{i}(){{data/*{filler}*/}}\n")
        })
        .collect();
    assert!(
        (MIB - 64 * 1024..=MIB).contains(&source.len()),
        "{}",
        source.len()
    );
    let ((added, extra), lookups) = places_and_lookups(&source, &["fetch", "data", "lock"]);
    assert_eq!(added.as_deref(), Some("fetch0"));
    // The next one with a name word is the first of the others.
    assert_eq!(extra.as_deref(), Some("fetch2"));
    assert!((1..=definitions * 3).contains(&lookups), "{lookups}");
}
