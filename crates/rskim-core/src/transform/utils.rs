//! Shared utility functions for transformation modules
//!
//! ARCHITECTURE: Common helpers used across multiple transformation modes.

use crate::Language;
use tree_sitter::Node;

// ============================================================================
// Shared Node Type Structs
// ============================================================================

/// Node type mapping for function/method identification
///
/// Used by both structure mode (to replace function bodies) and signatures mode
/// (to extract function signatures). The struct shape is identical for both modes,
/// but factory functions produce intentionally different values per mode — e.g.,
/// signatures mode omits node kinds that have no extractable signature
/// (anonymous_initializer, deinit_declaration).
pub(crate) struct FunctionNodeTypes {
    pub(crate) function: &'static str,
    pub(crate) method: &'static str,
    /// Extra node kinds that behave like functions (e.g., Swift init/deinit, Kotlin constructors).
    /// Language-specific kinds are data-driven, not hardcoded in match logic.
    pub(crate) extra_function_kinds: &'static [&'static str],
}

/// Returns `true` if `kind` is a node kind that establishes a function scope
/// for its descendants.
///
/// Used by the top-down walkers in minimal.rs and pseudo.rs to carry an
/// `in_function_body: bool` flag downward instead of calling `node.parent()`
/// upward. A TSNode has no parent pointer — every `parent()` call re-walks
/// the tree from the root, costing O(depth). Carrying the flag is O(1) per
/// node regardless of tree depth.
pub(crate) fn is_function_scope_kind(kind: &str, language: Language) -> bool {
    get_body_node_kinds(language).contains(&kind)
        || get_function_node_kinds(language).contains(&kind)
}

/// Get the node kinds that represent function/method bodies for a language
fn get_body_node_kinds(language: Language) -> &'static [&'static str] {
    match language {
        Language::TypeScript | Language::JavaScript => &["statement_block"],
        Language::Python | Language::Rust | Language::Go => &["block"],
        Language::Java => &["block", "constructor_body"],
        Language::C | Language::Cpp => &["compound_statement"],
        Language::CSharp => &["block"],
        Language::Ruby => &["body_statement"],
        Language::Sql => &[], // SQL has no function bodies
        Language::Kotlin => &["function_body", "block"],
        Language::Swift => &["function_body"],
        Language::Bash => &["compound_statement"], // bash function body: name() { ... }
        Language::Markdown | Language::Json | Language::Yaml | Language::Toml => &[],
    }
}

/// Get the node kinds that represent function, method, constructor and
/// closure definitions.
///
/// A comment anywhere inside one of these nodes survives minimal and pseudo,
/// so the notice can say "non-doc comments outside functions … removed" and be
/// true (#742). The body kinds above are not enough by themselves:
/// - a comment can be a child of the definition, not of its body:
///   tree-sitter-python puts body comments under `function_definition`, and
///   tree-sitter-ruby puts a comment before the first statement of a method
///   under `method` / `singleton_method`, not under `body_statement`;
/// - a function can have no block body at all: a JS/TS arrow function with an
///   expression body, a C# `=>` member, a Kotlin `fun f() = …`, a Bash
///   `f() ( … )` subshell function, a Python `lambda`.
///
/// Every kind is checked against the `node-types.json` of the pinned grammar.
///
/// NOTE: class kinds (`class_definition`, Ruby `class`, …) are intentionally
/// excluded — class-level comments (outside methods) should still be stripped.
fn get_function_node_kinds(language: Language) -> &'static [&'static str] {
    match language {
        Language::TypeScript | Language::JavaScript => &[
            "function_declaration",
            "function_expression",
            "arrow_function",
            "method_definition",
            "generator_function_declaration",
            "generator_function",
        ],
        Language::Python => &["function_definition", "lambda"],
        Language::Rust => &["function_item", "closure_expression"],
        Language::Go => &["function_declaration", "method_declaration", "func_literal"],
        Language::Java => &[
            "method_declaration",
            "constructor_declaration",
            "compact_constructor_declaration",
            "lambda_expression",
        ],
        Language::C => &["function_definition"],
        Language::Cpp => &["function_definition", "lambda_expression"],
        Language::CSharp => &[
            "method_declaration",
            "constructor_declaration",
            "destructor_declaration",
            "operator_declaration",
            "conversion_operator_declaration",
            "local_function_statement",
            "accessor_declaration",
            "arrow_expression_clause",
            "lambda_expression",
            "anonymous_method_expression",
        ],
        Language::Ruby => &["method", "singleton_method", "lambda"],
        Language::Kotlin => &[
            "function_declaration",
            "secondary_constructor",
            "getter",
            "setter",
            "anonymous_function",
            "lambda_literal",
        ],
        Language::Swift => &[
            "function_declaration",
            "init_declaration",
            "deinit_declaration",
            "lambda_literal",
        ],
        Language::Bash => &["function_definition"],
        Language::Sql | Language::Markdown | Language::Json | Language::Yaml | Language::Toml => {
            &[]
        }
    }
}

/// Find the body/block child of a function/method node
///
/// Walks immediate children looking for body-like node kinds that represent
/// a function/method body. Used by both structure mode (to replace bodies)
/// and signatures mode (to extract text before the body).
///
/// ARCHITECTURE: The matched kinds here must be the union of all body kinds
/// from `get_body_node_kinds()`. This is the single source of truth for
/// "what is a body child node" when walking DOWN from a function node.
/// `get_body_node_kinds()` is used for walking UP (checking ancestry).
pub(crate) fn find_body_child(node: Node) -> Option<Node> {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "statement_block" | "block" | "compound_statement" | "constructor_body"
            | "body_statement" | "function_body" => return Some(child),
            _ => continue,
        }
    }
    None
}

// ============================================================================
// Priority Scoring for AST-aware truncation
// ============================================================================

/// Single source of truth for node kind mapping and priority scoring
///
/// Returns `(static_str, priority)` for any tree-sitter node kind string.
///
/// ARCHITECTURE: tree-sitter node kind strings have static lifetime tied to the
/// grammar, but Rust can't prove this to the borrow checker. We map known kinds
/// to static strings. Unknown kinds get `("unknown", 1)` (lowest priority).
///
/// ARCHITECTURE: This is a flat mapping (no language parameter) by design. Some
/// entries like "call" and "statement" have generic names that appear in multiple
/// grammars, but tree-sitter supertypes (abstract nodes) never appear as
/// `node.kind()` — only their concrete subtypes do. Additionally, the truncation
/// scoring path only operates on top-level NodeSpans built from `root.children()`,
/// further limiting which node kinds are actually scored. See inline comments on
/// "call" and "statement" entries for cross-grammar safety analysis.
///
/// ARCHITECTURE: Linear growth with ~1 line per match arm is acceptable here.
/// Each arm is compile-time verified (typos cause "unreachable pattern" warnings),
/// and the match compiles to a jump table — faster than a HashMap at runtime.
/// Adding a new language requires ~3-5 new arms, bounded by the number of unique
/// node kinds that language introduces.
///
/// Priority levels:
/// - 5: Type definitions (type aliases, interfaces, structs, traits, enums,
///   Python class_definition — Python classes ARE the type system)
/// - 4: Function/method declarations and signatures
/// - 3: Import statements and use declarations
/// - 2: Class/module/impl containers (TS/JS class_declaration, Java class_declaration)
/// - 1: Everything else (bodies, expressions, etc.)
pub(crate) fn node_kind_info(kind: &str) -> (&'static str, u8) {
    match kind {
        // Priority 5: Type definitions
        "type_alias_declaration" => ("type_alias_declaration", 5),
        "interface_declaration" => ("interface_declaration", 5),
        "struct_item" => ("struct_item", 5),
        "trait_item" => ("trait_item", 5),
        "enum_item" => ("enum_item", 5),
        "enum_declaration" => ("enum_declaration", 5),
        "struct_specifier" => ("struct_specifier", 5),
        "enum_specifier" => ("enum_specifier", 5),
        "type_definition" => ("type_definition", 5),
        "type_item" => ("type_item", 5),
        "type_alias_statement" => ("type_alias_statement", 5),
        "type_declaration" => ("type_declaration", 5),
        "using_declaration" => ("using_declaration", 5), // C++ using type aliases
        "alias_declaration" => ("alias_declaration", 5), // C++ `using Alias = Type;`
        "class_definition" => ("class_definition", 5),   // Python: classes ARE the type system
        "struct_declaration" => ("struct_declaration", 5), // C# struct
        "create_table" => ("create_table", 5),           // SQL: tables ARE the type system
        "type_alias" => ("type_alias", 5),               // Kotlin type alias
        "object_declaration" => ("object_declaration", 5), // Kotlin object/singleton
        "typealias_declaration" => ("typealias_declaration", 5), // Swift typealias
        "protocol_declaration" => ("protocol_declaration", 5), // Swift protocol
        "atx_heading" => ("atx_heading", 5),
        "setext_heading" => ("setext_heading", 5),

        // Priority 4: Function/method declarations
        "function_declaration" => ("function_declaration", 4),
        "function_item" => ("function_item", 4),
        "method_declaration" => ("method_declaration", 4),
        "function_definition" => ("function_definition", 4),
        "method_definition" => ("method_definition", 4),
        "declaration" => ("declaration", 4),
        "template_declaration" => ("template_declaration", 4),
        "arrow_function" => ("arrow_function", 4),
        "function_expression" => ("function_expression", 4),
        "constructor_declaration" => ("constructor_declaration", 4), // C# constructor
        "method" => ("method", 4),                                   // Ruby method
        "singleton_method" => ("singleton_method", 4),               // Ruby class method
        "init_declaration" => ("init_declaration", 4),               // Swift init
        "deinit_declaration" => ("deinit_declaration", 4),           // Swift deinit
        "secondary_constructor" => ("secondary_constructor", 4),     // Kotlin constructor
        "anonymous_initializer" => ("anonymous_initializer", 4),     // Kotlin init block

        // Priority 3: Import statements
        "import_statement" => ("import_statement", 3),
        "use_declaration" => ("use_declaration", 3),
        "import_declaration" => ("import_declaration", 3),
        "preproc_include" => ("preproc_include", 3),
        "export_statement" => ("export_statement", 3),
        "use_item" => ("use_item", 3),
        "using_directive" => ("using_directive", 3), // C# using statements
        // ARCHITECTURE: "call" is a concrete node in both Ruby and Python grammars.
        // Safe at priority 3 because: (1) In Ruby, top-level `require` calls resolve
        // to "call" nodes — correct import-level priority. (2) In Python, top-level
        // calls appear as `expression_statement` > `call` — the parent
        // `expression_statement` is the top-level span, not "call" itself. The
        // truncation path only scores top-level NodeSpans from root.children().
        "call" => ("call", 3),
        "import" => ("import", 3),                 // Kotlin import
        "package_header" => ("package_header", 3), // Kotlin package declaration

        // Priority 2: Class/module/impl containers
        "class_declaration" => ("class_declaration", 2),
        "module_declaration" => ("module_declaration", 2),
        "impl_item" => ("impl_item", 2),
        "class_specifier" => ("class_specifier", 2),
        "namespace_definition" => ("namespace_definition", 2),
        "namespace_declaration" => ("namespace_declaration", 2), // C# namespace
        "interface_type" => ("interface_type", 2),
        "struct_type" => ("struct_type", 2),
        "class" => ("class", 2),   // Ruby class
        "module" => ("module", 2), // Ruby module
        // ARCHITECTURE: "statement" is a SUPERTYPE (abstract) in TypeScript,
        // JavaScript, C, C++, Java, and Kotlin — tree-sitter resolves these to
        // concrete subtypes (e.g., "expression_statement", "break_statement"),
        // so "statement" never appears as node.kind() for those languages.
        // Only SQL's tree-sitter-sequel grammar defines "statement" as a concrete
        // node, making this entry effectively SQL-scoped.
        "statement" => ("statement", 2),

        // Priority 1: Known but low-priority kinds
        "program" => ("program", 1),
        "source_file" => ("source_file", 1),
        "expression_statement" => ("expression_statement", 1),
        "lexical_declaration" => ("lexical_declaration", 1),
        "variable_declaration" => ("variable_declaration", 1),
        "comment" => ("comment", 1),
        "line_comment" => ("line_comment", 1),
        "block_comment" => ("block_comment", 1),

        // Unknown kinds
        _ => ("unknown", 1),
    }
}

/// Map a tree-sitter node kind string to a static &str for use in NodeSpan
///
/// Wrapper around `node_kind_info()` — returns only the static string.
pub(crate) fn to_static_node_kind(kind: &str) -> &'static str {
    node_kind_info(kind).0
}

/// Score a tree-sitter node kind for truncation priority
///
/// Wrapper around `node_kind_info()` — returns only the priority score.
/// Higher scores are kept preferentially when truncating output.
pub(crate) fn score_node_kind(kind: &str) -> u8 {
    node_kind_info(kind).1
}

/// Get the single-line comment prefix for a language
///
/// Used to generate omission markers in the correct comment syntax.
#[must_use]
pub fn get_comment_prefix(language: Language) -> &'static str {
    match language {
        Language::TypeScript
        | Language::JavaScript
        | Language::Rust
        | Language::Go
        | Language::Java
        | Language::C
        | Language::Cpp
        | Language::CSharp
        | Language::Kotlin
        | Language::Swift => "//",
        Language::Python | Language::Ruby | Language::Bash => "#",
        Language::Sql => "--",
        Language::Markdown => "<!--",
        Language::Json => "//", // JSON has no comments; // is JSONC-compatible
        Language::Yaml => "#",
        Language::Toml => "#",
    }
}

/// Get the comment suffix for a language (empty for most, closing tag for Markdown)
pub(crate) fn get_comment_suffix(language: Language) -> &'static str {
    match language {
        Language::Markdown => " -->",
        _ => "",
    }
}

/// Which side of the retained window an elision marker accounts for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ElidedSide {
    /// Lines dropped *after* the retained window (`--max-lines`): `(N lines truncated)`.
    Truncated,
    /// Lines dropped *before* the retained window (`--last-lines`): `(N lines above)`.
    Above,
    /// [`ElidedSide::Truncated`], for the degenerate cut where the retained
    /// window could not be pulled back out of a multi-line string literal
    /// because the literal opens on the first retained line (#511):
    /// `(N lines truncated; cut inside a string literal)`.
    ///
    /// The clause is part of the disclosure (ADR-011 class 1): the reader is
    /// told not just how much is missing but that what remains is the head of
    /// a literal, so its trailing delimiter is absent by construction.
    TruncatedInsideLiteral,
    /// [`ElidedSide::TruncatedInsideLiteral`] for a Markdown fenced code block:
    /// `(N lines truncated; cut inside a code fence)`.
    TruncatedInsideFence,
    /// [`ElidedSide::Above`], for the degenerate `--last-lines` window that
    /// could not be moved forward out of a multi-line string literal because
    /// the literal has no closing delimiter before end of file (#511):
    /// `(N lines above; cut inside a string literal)`.
    ///
    /// The head window pulls *back* and the tail window moves *forward*, but
    /// the disclosure obligation is identical: what remains is the middle of a
    /// literal, so its opening delimiter is absent by construction.
    AboveInsideLiteral,
    /// [`ElidedSide::AboveInsideLiteral`] for a Markdown fenced code block:
    /// `(N lines above; cut inside a code fence)`.
    AboveInsideFence,
}

/// Build the canonical elision marker line for `language`.
///
/// Shape: `<prefix> ... (N lines truncated)<suffix>`, with the optional remedy
/// clause inserted as ` — <hint>` (ADR-011 class 1) *inside* the comment, before
/// the closing suffix. Markdown is the only language with a non-empty suffix, and
/// the rule exists for it: the marker reads
/// `<!-- ... (N lines truncated) — <hint> -->`, one self-contained HTML comment,
/// never `--> — <hint>` which would leak the hint into the rendered document as
/// visible prose. Every other suffix is empty, so their bytes are unaffected.
///
/// `language` is `None` only where detection failed: an extension-less or
/// unknown-extension file, or stdin without `--filename`. Those inputs are
/// shell/config scripts in practice, so the marker falls back to the `#` prefix
/// and an empty suffix. [`get_comment_prefix`] has no such arm because it is
/// only reached once a language is known.
#[must_use]
pub fn elision_marker_line(
    language: Option<Language>,
    elided: usize,
    side: ElidedSide,
    hint: Option<&str>,
) -> String {
    let (prefix, suffix) = match language {
        Some(lang) => (get_comment_prefix(lang), get_comment_suffix(lang)),
        None => ("#", ""),
    };
    let unit = if elided == 1 { "line" } else { "lines" };
    let side_text = match side {
        ElidedSide::Truncated => "truncated",
        ElidedSide::Above => "above",
        ElidedSide::TruncatedInsideLiteral => "truncated; cut inside a string literal",
        ElidedSide::TruncatedInsideFence => "truncated; cut inside a code fence",
        ElidedSide::AboveInsideLiteral => "above; cut inside a string literal",
        ElidedSide::AboveInsideFence => "above; cut inside a code fence",
    };
    // performance-9: collapse to a single allocation instead of two.
    match hint {
        Some(h) => format!("{prefix} ... ({elided} {unit} {side_text}) \u{2014} {h}{suffix}"),
        None => format!("{prefix} ... ({elided} {unit} {side_text}){suffix}"),
    }
}

// BEGIN EXPORT CONTEXT

#[cfg(test)]
thread_local! {
    static EXPORT_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EXPORT_HEADER_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Route export words to the declaration that owns them. An absent prefix
/// does not prove that the declaration is private.
#[derive(Clone, Copy)]
pub(super) enum ExportContext<'tree> {
    Disabled,
    Unprefixed,
    Declaration(&'static str),
    Ambient(Node<'tree>, &'static str),
}

impl<'tree> ExportContext<'tree> {
    pub(super) fn for_language(language: Language) -> Self {
        match language {
            Language::TypeScript | Language::JavaScript => Self::Unprefixed,
            _ => Self::Disabled,
        }
    }

    pub(super) fn is_enabled(self) -> bool {
        !matches!(self, Self::Disabled)
    }

    pub(super) fn prefix(self) -> &'static str {
        match self {
            Self::Declaration(words) => words,
            _ => "",
        }
    }

    /// In TypeScript and JavaScript, scan each export header once, with no
    /// parent lookup. Route the result only to its declaration. With one
    /// cursor scan per header and constant work per edge, the total export
    /// work is linear in the tree size.
    pub(super) fn for_children(
        self,
        node: Node<'tree>,
        source: &str,
    ) -> impl Fn(Node<'tree>) -> Self {
        let fallback = match self {
            Self::Disabled => Self::Disabled,
            _ => Self::Unprefixed,
        };
        let target = if matches!(self, Self::Disabled) {
            None
        } else {
            #[cfg(test)]
            EXPORT_CHECKS.set(EXPORT_CHECKS.get() + 1);
            match self {
                Self::Ambient(declaration, words) => Some((declaration, Self::Declaration(words))),
                _ if node.kind() == "export_statement" => Self::export_target(node, source),
                _ => None,
            }
        };
        move |child| match target {
            Some((declaration, context)) if child == declaration => context,
            _ => fallback,
        }
    }

    /// Read the anonymous source tokens before the declaration. Reject syntax
    /// errors, missing tokens, invalid ranges and any other token sequence.
    fn export_target(statement: Node<'tree>, source: &str) -> Option<(Node<'tree>, Self)> {
        if statement.has_error() {
            return None;
        }
        let mut tokens = [(false, ""); 4];
        let (holder, count) = collect_header_tokens(statement, source, true, &mut tokens)?;
        let context = if holder.kind() == "ambient_declaration" {
            let (declaration, extra) =
                collect_header_tokens(holder, source, false, tokens.get_mut(count..)?)?;
            Self::Ambient(declaration, prefix_words(tokens.get(..count + extra)?)?)
        } else {
            Self::Declaration(prefix_words(tokens.get(..count)?)?)
        };
        Some((holder, context))
    }
}

/// Read the anonymous tokens up to the declaration and return that child.
/// The ambient wrapper has no declaration field. Stop at its first named non-extra child.
fn collect_header_tokens<'tree, 'src>(
    node: Node<'tree>,
    source: &'src str,
    needs_declaration_field: bool,
    tokens: &mut [(bool, &'src str)],
) -> Option<(Node<'tree>, usize)> {
    let mut cursor = node.walk();
    if !cursor.goto_first_child() {
        return None;
    }
    let mut count = 0;
    for _ in 0..node.child_count() {
        #[cfg(test)]
        EXPORT_HEADER_VISITS.set(EXPORT_HEADER_VISITS.get() + 1);
        let child = cursor.node();
        if child.is_named() {
            if !child.is_extra()
                && (!needs_declaration_field || cursor.field_name() == Some("declaration"))
            {
                return Some((child, count));
            }
        } else {
            let text = source.get(child.byte_range())?;
            *tokens.get_mut(count)? = (child.is_missing(), text);
            count += 1;
            if count == tokens.len() {
                return None;
            }
        }
        if !cursor.goto_next_sibling() {
            break;
        }
    }
    None
}

pub(super) fn prepend_inline_prefix(prefix: &str, text: &str) -> String {
    if prefix.is_empty() {
        text.to_owned()
    } else {
        format!("{prefix} {text}")
    }
}

fn prefix_words(tokens: &[(bool, &str)]) -> Option<&'static str> {
    match tokens {
        [(false, "export")] => Some("export"),
        [(false, "export"), (false, "default")] => Some("export default"),
        [(false, "export"), (false, "declare")] => Some("export declare"),
        _ => None,
    }
}

// END EXPORT CONTEXT

#[cfg(test)]
#[allow(clippy::unwrap_used)]
pub(crate) mod tests {
    use super::*;
    use crate::Parser;

    pub(crate) fn parse_test_source(language: Language, source: &str) -> tree_sitter::Tree {
        Parser::new(language).unwrap().parse(source).unwrap()
    }

    fn export_work(source: &str, language: Language) -> [(usize, usize); 2] {
        let tree = parse_test_source(language, source);
        assert!(!tree.root_node().has_error());
        let config = crate::TransformConfig::default();
        let views = [
            crate::transform::signatures::transform_signatures,
            crate::transform::types::transform_types,
        ];
        views.map(|view| {
            EXPORT_CHECKS.set(0);
            EXPORT_HEADER_VISITS.set(0);
            let output = view(source, &tree, language, &config).unwrap();
            assert!(!output.is_empty());
            (EXPORT_CHECKS.get(), EXPORT_HEADER_VISITS.get())
        })
    }

    #[test]
    fn export_header_work_is_linear_in_both_views() {
        use std::fmt::Write;

        const N: usize = 4_000;
        let mut source = "@d ".repeat(N);
        source.push_str("export const a0 = () => 1");
        for i in 1..N {
            write!(source, ", a{i} = () => 1").unwrap();
        }
        source.push_str(";\n");
        for i in 0..N {
            writeln!(
                source,
                "export function f{i}() {{}}\nexport interface I{i} {{}}"
            )
            .unwrap();
        }

        // N decorators, one export token and its declaration, then two
        // children per export statement on each of the 2N following lines.
        let limit = 5 * N + 2;
        let [signatures, types] = export_work(&source, Language::TypeScript);
        for (view, (_, visits)) in [("signatures", signatures), ("types", types)] {
            assert!(
                (1..=limit).contains(&visits),
                "{view}: {visits} export header visits; expected 1..={limit}"
            );
        }
    }

    #[test]
    fn rust_skips_export_work_in_both_views() {
        let source = "pub fn f() {}\npub struct T;\n".repeat(4_000);
        assert_eq!(export_work(&source, Language::Rust), [(0, 0); 2]);
    }

    fn blank_rust_prose(node: Node, bytes: &mut [u8], depth: usize) {
        assert!(depth <= crate::transform::minimal::MAX_AST_DEPTH);
        if matches!(
            node.kind(),
            "line_comment" | "block_comment" | "string_literal" | "raw_string_literal"
        ) {
            bytes[node.byte_range()].fill(b' ');
        } else {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                blank_rust_prose(child, bytes, depth + 1);
            }
        }
    }

    fn forbidden_export_accessor(source: &str) -> Option<&'static str> {
        let tree = Parser::new(Language::Rust).unwrap().parse(source).unwrap();
        assert!(
            !tree.root_node().has_error(),
            "invalid Rust source in contract"
        );
        let mut bytes = source.as_bytes().to_vec();
        blank_rust_prose(tree.root_node(), &mut bytes, 0);
        let code: String = String::from_utf8(bytes)
            .unwrap()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        [
            "parent",
            "prev_sibling",
            "next_sibling",
            "prev_named_sibling",
            "next_named_sibling",
            "child_with_descendant",
        ]
        .into_iter()
        .find(|name| code.contains(&format!(".{name}(")) || code.contains(&format!("::{name}(")))
    }

    #[test]
    fn export_accessor_guard_ignores_prose_and_cursor_moves() {
        let allowed = r##"fn f() {
            // node.parent()
            /* node.prev_sibling() */
            let _ = "node.next_sibling()";
            let _ = r#"node.prev_named_sibling()"#;
            cursor.goto_first_child();
            cursor.goto_next_sibling();
        }"##;
        assert_eq!(forbidden_export_accessor(allowed), None);
        assert_eq!(
            forbidden_export_accessor("fn f() { node . /* comment */ parent (); }"),
            Some("parent")
        );
    }

    #[test]
    fn export_context_uses_no_root_descending_accessors() {
        for (name, source) in [
            ("EXPORT", include_str!("utils.rs")),
            ("SIGNATURE", include_str!("signatures.rs")),
            ("TYPE", include_str!("types.rs")),
        ] {
            let begin = format!("// BEGIN {name} CONTEXT\n");
            let end = format!("// END {name} CONTEXT\n");
            let (_, rest) = source.split_once(begin.as_str()).unwrap();
            let (region, _) = rest.split_once(end.as_str()).unwrap();
            assert!(!region.trim().is_empty());
            assert_eq!(
                forbidden_export_accessor(region),
                None,
                "{name} context must use cursors, not root-descending accessors"
            );
        }
    }

    fn export_prefix(stmt: Node<'_>, path: &[Node<'_>], source: &str) -> &'static str {
        let mut context = ExportContext::for_language(Language::TypeScript);
        let mut parent = stmt;
        for &child in path {
            context = context.for_children(parent, source)(child);
            parent = child;
        }
        context.prefix()
    }

    #[test]
    fn export_default_value_gets_no_prefix() {
        let source = "export default (p) => 1";
        let tree = parse_test_source(Language::TypeScript, source);
        let stmt = tree.root_node().named_child(0).unwrap();
        let value = stmt.child_by_field_name("value").unwrap();
        assert_eq!(value.kind(), "arrow_function");
        assert_eq!(export_prefix(stmt, &[value], source), "");
    }

    #[test]
    fn unreadable_or_unknown_source_token_drops_the_whole_export_prefix() {
        let tree = parse_test_source(Language::TypeScript, "export default class C {}");
        let stmt = tree.root_node().named_child(0).unwrap();
        let decl = stmt.child_by_field_name("declaration").unwrap();
        // The second token ends past EOF, inside a UTF-8 character, or after an unknown word.
        for source in ["export", "export defaulé", "export unknown class C {}"] {
            assert_eq!(export_prefix(stmt, &[decl], source), "", "{source:?}");
        }
    }

    #[test]
    fn ambient_class_gets_export_declare() {
        let source = "export declare class K {}";
        let tree = parse_test_source(Language::TypeScript, source);
        let stmt = tree.root_node().named_child(0).unwrap();
        let ambient = stmt.child_by_field_name("declaration").unwrap();
        let class = ambient.named_child(0).unwrap();
        assert_eq!(
            export_prefix(stmt, &[ambient, class], source),
            "export declare"
        );
    }

    #[test]
    fn ambient_class_gets_prefix_but_its_comment_does_not() {
        let source = "export declare /* c */ class K {}";
        let tree = parse_test_source(Language::TypeScript, source);
        let stmt = tree.root_node().named_child(0).unwrap();
        let ambient = stmt.child_by_field_name("declaration").unwrap();
        let comment = ambient.named_child(0).unwrap();
        let class = ambient.named_child(1).unwrap();
        assert!(comment.is_extra());
        assert_eq!(
            export_prefix(stmt, &[ambient, class], source),
            "export declare",
            "class prefix"
        );
        assert_eq!(
            export_prefix(stmt, &[ambient, comment], source),
            "",
            "extra child prefix"
        );
    }

    #[test]
    fn clean_default_with_declare_gets_no_prefix() {
        let source = "export default declare class K {}";
        let tree = parse_test_source(Language::TypeScript, source);
        assert!(!tree.root_node().has_error());
        let stmt = tree.root_node().named_child(0).unwrap();
        let ambient = stmt.child_by_field_name("declaration").unwrap();
        let class = ambient.named_child(0).unwrap();
        assert_eq!(export_prefix(stmt, &[ambient, class], source), "");
    }

    #[test]
    fn prefix_words_accepts_only_three_sequences() {
        let cases = [
            (&[(false, "export")][..], Some("export"), "export only"),
            (
                &[(false, "export"), (false, "default")],
                Some("export default"),
                "default export",
            ),
            (
                &[(false, "export"), (false, "declare")],
                Some("export declare"),
                "ambient export",
            ),
            (&[(true, "export")], None, "missing token"),
            (&[(false, "export"), (false, "other")], None, "unknown word"),
            (
                &[(false, "default"), (false, "export")],
                None,
                "wrong order",
            ),
            (
                &[(false, "export"), (false, "default"), (false, "declare")],
                None,
                "default with declare",
            ),
            (&[], None, "empty input"),
        ];
        for (tokens, want, reason) in cases {
            assert_eq!(prefix_words(tokens), want, "{reason}: {tokens:?}");
        }
    }

    #[test]
    fn test_score_node_kind_priority_5() {
        assert_eq!(score_node_kind("type_alias_declaration"), 5);
        assert_eq!(score_node_kind("interface_declaration"), 5);
        assert_eq!(score_node_kind("struct_item"), 5);
        assert_eq!(score_node_kind("trait_item"), 5);
        assert_eq!(score_node_kind("enum_item"), 5);
        assert_eq!(score_node_kind("class_definition"), 5); // Python classes = type system
        assert_eq!(score_node_kind("atx_heading"), 5);
    }

    #[test]
    fn test_score_node_kind_priority_4() {
        assert_eq!(score_node_kind("function_declaration"), 4);
        assert_eq!(score_node_kind("function_item"), 4);
        assert_eq!(score_node_kind("method_declaration"), 4);
        assert_eq!(score_node_kind("function_definition"), 4);
    }

    #[test]
    fn test_score_node_kind_priority_3() {
        assert_eq!(score_node_kind("import_statement"), 3);
        assert_eq!(score_node_kind("use_declaration"), 3);
        assert_eq!(score_node_kind("import_declaration"), 3);
    }

    #[test]
    fn test_score_node_kind_priority_2() {
        assert_eq!(score_node_kind("class_declaration"), 2);
        assert_eq!(score_node_kind("impl_item"), 2);
    }

    #[test]
    fn test_score_node_kind_priority_1_default() {
        assert_eq!(score_node_kind("source_file"), 1);
        assert_eq!(score_node_kind("expression_statement"), 1);
        assert_eq!(score_node_kind("unknown_node"), 1);
    }

    #[test]
    fn test_node_kind_info_consistency() {
        // For every known kind, verify:
        // 1. to_static_node_kind returns the kind itself (not "unknown")
        // 2. score_node_kind(to_static_node_kind(kind)) == score_node_kind(kind)
        //    (scoring is idempotent through the mapping)
        let known_kinds = [
            // Priority 5
            "type_alias_declaration",
            "interface_declaration",
            "struct_item",
            "trait_item",
            "enum_item",
            "enum_declaration",
            "struct_specifier",
            "enum_specifier",
            "type_definition",
            "type_item",
            "type_alias_statement",
            "type_declaration",
            "using_declaration",
            "alias_declaration",
            "class_definition",
            "struct_declaration",
            "create_table",
            "type_alias",
            "object_declaration",
            "typealias_declaration",
            "protocol_declaration",
            "atx_heading",
            "setext_heading",
            // Priority 4
            "function_declaration",
            "function_item",
            "method_declaration",
            "function_definition",
            "method_definition",
            "declaration",
            "template_declaration",
            "arrow_function",
            "function_expression",
            "constructor_declaration",
            "method",
            "singleton_method",
            "init_declaration",
            "deinit_declaration",
            "secondary_constructor",
            "anonymous_initializer",
            // Priority 3
            "import_statement",
            "use_declaration",
            "import_declaration",
            "import",
            "package_header",
            "preproc_include",
            "export_statement",
            "use_item",
            "using_directive",
            "call",
            // Priority 2
            "class_declaration",
            "module_declaration",
            "impl_item",
            "class_specifier",
            "namespace_definition",
            "namespace_declaration",
            "interface_type",
            "struct_type",
            "class",
            "module",
            "statement",
            // Priority 1
            "program",
            "source_file",
            "expression_statement",
            "lexical_declaration",
            "variable_declaration",
            "comment",
            "line_comment",
            "block_comment",
        ];

        for kind in &known_kinds {
            let static_str = to_static_node_kind(kind);
            assert_ne!(
                static_str, "unknown",
                "Known kind '{}' should not map to 'unknown'",
                kind
            );
            assert_eq!(
                static_str, *kind,
                "to_static_node_kind('{}') should return itself",
                kind
            );
            assert_eq!(
                score_node_kind(static_str),
                score_node_kind(kind),
                "Scoring should be idempotent through mapping for '{}'",
                kind
            );
        }
    }

    #[test]
    fn test_class_definition_is_priority_5() {
        // Python classes ARE the type system — verify class_definition gets Priority 5
        // in both the mapping and the scoring
        let (static_str, priority) = node_kind_info("class_definition");
        assert_eq!(static_str, "class_definition");
        assert_eq!(
            priority, 5,
            "class_definition should be Priority 5 (type-level)"
        );
    }

    #[test]
    fn test_comment_prefix() {
        assert_eq!(get_comment_prefix(Language::TypeScript), "//");
        assert_eq!(get_comment_prefix(Language::JavaScript), "//");
        assert_eq!(get_comment_prefix(Language::Rust), "//");
        assert_eq!(get_comment_prefix(Language::Go), "//");
        assert_eq!(get_comment_prefix(Language::Java), "//");
        assert_eq!(get_comment_prefix(Language::C), "//");
        assert_eq!(get_comment_prefix(Language::Cpp), "//");
        assert_eq!(get_comment_prefix(Language::CSharp), "//");
        assert_eq!(get_comment_prefix(Language::Kotlin), "//");
        assert_eq!(get_comment_prefix(Language::Swift), "//");
        assert_eq!(get_comment_prefix(Language::Python), "#");
        assert_eq!(get_comment_prefix(Language::Ruby), "#");
        assert_eq!(get_comment_prefix(Language::Sql), "--");
        assert_eq!(get_comment_prefix(Language::Markdown), "<!--");
        assert_eq!(get_comment_prefix(Language::Json), "//");
        assert_eq!(get_comment_prefix(Language::Yaml), "#");
        assert_eq!(get_comment_prefix(Language::Toml), "#");
        assert_eq!(get_comment_prefix(Language::Bash), "#");
    }

    #[test]
    fn test_comment_suffix() {
        assert_eq!(get_comment_suffix(Language::TypeScript), "");
        assert_eq!(get_comment_suffix(Language::JavaScript), "");
        assert_eq!(get_comment_suffix(Language::Rust), "");
        assert_eq!(get_comment_suffix(Language::Go), "");
        assert_eq!(get_comment_suffix(Language::Java), "");
        assert_eq!(get_comment_suffix(Language::C), "");
        assert_eq!(get_comment_suffix(Language::Cpp), "");
        assert_eq!(get_comment_suffix(Language::CSharp), "");
        assert_eq!(get_comment_suffix(Language::Kotlin), "");
        assert_eq!(get_comment_suffix(Language::Swift), "");
        assert_eq!(get_comment_suffix(Language::Python), "");
        assert_eq!(get_comment_suffix(Language::Ruby), "");
        assert_eq!(get_comment_suffix(Language::Sql), "");
        assert_eq!(get_comment_suffix(Language::Markdown), " -->");
        assert_eq!(get_comment_suffix(Language::Json), "");
        assert_eq!(get_comment_suffix(Language::Yaml), "");
        assert_eq!(get_comment_suffix(Language::Toml), "");
        assert_eq!(get_comment_suffix(Language::Bash), "");
    }
}
