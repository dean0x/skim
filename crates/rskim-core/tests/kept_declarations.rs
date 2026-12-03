//! The declaration counts that the step-down uses to choose between the
//! signatures and the types view (#683).

#![allow(clippy::unwrap_used, clippy::expect_used)] // Unwrapping/expect is acceptable in tests

use rskim_core::{KeptDeclarations, Language, kept_declarations};
use std::path::Path;

fn counts(source: &str, language: Language, path: &str) -> (usize, usize) {
    let KeptDeclarations { signatures, types } =
        kept_declarations(source, language, Path::new(path)).expect("a count");
    (signatures, types)
}

#[test]
fn typescript_counts_callables_and_type_definitions() {
    let source = "interface A { x: number }\ntype B = string;\nenum C { X }\n\
                  function f(a: A): B { return ''; }\n";
    assert_eq!(counts(source, Language::TypeScript, "a.ts"), (1, 3));
}

/// A Go type literal has no name, so it is not a declaration. A named type,
/// also one inside a function body, is.
#[test]
fn go_counts_named_types_only() {
    let source = "package p\n\ntype Point struct {\n\tX int\n}\n\n\
                  func Keys(xs []string) map[string]struct{} {\n\
                  \tseen := map[string]struct{}{}\n\
                  \tdone := make(chan struct{})\n\
                  \t_ = done\n\
                  \tcases := []struct{ name string }{{name: \"a\"}}\n\
                  \t_ = cases\n\
                  \tvar r interface{ Read() }\n\
                  \t_ = r\n\
                  \treturn seen\n}\n\n\
                  func TestKeys() {\n\ttype args struct{ xs []string }\n\t_ = args{}\n}\n";
    assert_eq!(counts(source, Language::Go, "p.go"), (2, 2));
}

#[test]
fn python_and_rust_count_each_named_item() {
    let python = "class A:\n    def m(self):\n        pass\n\ndef f():\n    pass\n";
    assert_eq!(counts(python, Language::Python, "a.py"), (2, 1));
    let rust = "struct A { x: i32 }\nenum B { X }\ntrait T { fn t(&self); }\n\
                fn f() {}\nimpl A { fn g(&self) {} }\n";
    let (signatures, types) = counts(rust, Language::Rust, "a.rs");
    assert_eq!(types, 3, "struct, enum and trait");
    assert!(signatures >= 2, "f and g: {signatures}");
}

/// Both Markdown views list every heading, so they tie.
#[test]
fn markdown_views_tie() {
    let (signatures, types) = counts("# A\n\ntext\n\n## B\n\nmore\n", Language::Markdown, "a.md");
    assert_eq!(signatures, types);
}

#[test]
fn data_formats_have_no_count() {
    assert_eq!(
        kept_declarations("{\"a\": 1}", Language::Json, Path::new("a.json")),
        None
    );
}
