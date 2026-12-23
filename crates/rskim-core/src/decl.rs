//! The declaration rule: which syntax nodes declare a name, and what holds a byte.
//!
//! # Design
//!
//! One walk over a tree-sitter tree turns declaring nodes into [`Declaration`]
//! values. Rust, TypeScript, TSX, JavaScript, Python and Go have an explicit
//! kind list. Every other tree-sitter language uses one generic rule: a node
//! of structural priority 4 or 5 (functions and type definitions) or priority 2
//! (containers) that has a `name` field. A language whose declaring nodes carry
//! no `name` field (for example the C family, whose function names sit under a
//! `declarator` field) yields no declaration for those nodes. A local variable
//! yields no declaration unless its TypeScript or JavaScript value is directly
//! a function. Such a variable declares a name but does not hold bytes.
//!
//! The walk uses [`AstWalkIter`] with the default caps. [`DeclScan::truncated`]
//! tells the caller that a cap cut the walk, so a missing name may be missing
//! because the walk never reached it.
//!
//! This module reads no files and keeps no state.

use crate::ast_walk::{AstWalkConfig, AstWalkIter};
use crate::{Language, node_kind_priority};
use std::ops::Range;
use tree_sitter::{Node, Tree};

/// How many wrapper nodes (references, pointers, generics, paths) are peeled
/// to reach the name of a receiver or impl type.
const MAX_TYPE_UNWRAP: usize = 8;

/// Kinds that declare a name but are neither a function nor a container.
/// [`enclosing_declaration`] skips them.
const LEAF_KINDS: &[&str] = &[
    "const_item",
    "static_item",
    "type_item",
    "field_declaration",
    "enum_variant",
    "type_alias_declaration",
    "const_spec",
    "var_spec",
];

/// Kinds that declare a variable. Local variables require a direct function value.
const VARIABLE_KINDS: &[&str] = &["variable_declarator", "var_spec", "const_spec"];

/// Test for a TypeScript or JavaScript variable with a direct function value.
/// Do not unwrap other expressions, such as parentheses or type assertions.
#[must_use]
pub fn is_function_variable(node: Node<'_>) -> bool {
    node.kind() == "variable_declarator"
        && node.child_by_field_name("value").is_some_and(|value| {
            matches!(
                value.kind(),
                "arrow_function" | "function_expression" | "generator_function"
            )
        })
}

/// One declared name and where it sits in the source.
///
/// Declarations come out of [`declarations`] in source order, so an outer
/// declaration comes before the declarations nested in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    /// The declared name, as written in the source.
    pub name: String,
    /// The tree-sitter node kind that declares it, for example `function_item`.
    pub kind: &'static str,
    /// Byte range of the name in the source.
    pub name_bytes: Range<usize>,
    /// 0-based row of the first line of the declaration.
    pub first_row: usize,
    /// 0-based row of the last line of the declaration.
    pub last_row: usize,
    /// The name of the container this declaration is a member of: the impl
    /// type, trait, module, struct, enum, class or interface that holds it.
    /// `None` at the top level and for declarations nested in a function body.
    pub container: Option<String>,
    /// Byte range of the whole declaration. [`enclosing_declaration`] uses it
    /// to decide whether a byte lies inside.
    pub byte_range: Range<usize>,
    /// Byte range of the nearest enclosing block for a nested TypeScript or
    /// JavaScript function. Direct functions and signatures in TypeScript
    /// `declare global` have `None`, as do other unscoped declarations.
    pub scope: Option<Range<usize>>,
}

impl Declaration {
    /// Whether this declaration can hold a byte within its range.
    ///
    /// Leaf declarations and function variables inside blocks do not hold bytes.
    /// Holder lookup and the top-level sweep use the same rule.
    #[must_use]
    pub fn holds_bytes(&self) -> bool {
        !(LEAF_KINDS.contains(&self.kind)
            || self.scope.is_some() && self.kind == "variable_declarator")
    }
}

/// The result of one declaration walk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclScan {
    /// The declarations found, in source order.
    pub decls: Vec<Declaration>,
    /// `true` when the walk stopped at the depth cap or the node cap. A
    /// declaration past the cap is absent from `decls`.
    pub truncated: bool,
}

/// Collect the declarations of `tree`, which was parsed from `source`.
///
/// A declaration whose name range lies outside `source` is dropped, so a
/// source that is not the one the tree came from gives fewer declarations
/// rather than a wrong name.
///
/// # Examples
///
/// ```
/// use rskim_core::{Language, Parser, declarations};
///
/// let source = "struct Point { x: i32 }\nfn norm() {}\n";
/// let mut parser = Parser::new(Language::Rust)?;
/// let tree = parser.parse(source)?;
/// let scan = declarations(&tree, source, Language::Rust);
///
/// let names: Vec<&str> = scan.decls.iter().map(|d| d.name.as_str()).collect();
/// assert_eq!(names, ["Point", "x", "norm"]);
/// assert!(!scan.truncated);
/// # Ok::<(), rskim_core::SkimError>(())
/// ```
#[must_use]
pub fn declarations(tree: &Tree, source: &str, lang: Language) -> DeclScan {
    scan_declarations(tree, source, lang, false)
}

/// Collect named declarations outside any enclosing function, container or local scope.
///
/// This scan checks scopes even when they do not produce a declaration. It uses
/// the same walk caps as [`declarations`].
///
/// The range sweep is internal because it requires ranges in tree order.
///
/// ```compile_fail,E0432
/// use rskim_core::top_level_declarations;
/// ```
#[must_use]
pub fn scan_top_level_declarations(tree: &Tree, source: &str, lang: Language) -> DeclScan {
    let scan = scan_declarations(tree, source, lang, true);
    let decls = top_level_declarations(scan.decls)
        // A Go blank identifier and an anonymous Rust constant declare no name.
        .filter(|d| {
            d.name != "_"
                || !(lang == Language::Go || lang == Language::Rust && d.kind == "const_item")
        })
        .collect();
    DeclScan {
        decls,
        truncated: scan.truncated,
    }
}

fn scan_declarations(tree: &Tree, source: &str, lang: Language, top_level_only: bool) -> DeclScan {
    let cap = AstWalkConfig::default();
    // Walk one node past the node cap. The first node past it proves the cap
    // cut the walk; a tree of exactly `max_nodes` nodes is complete.
    let probe = AstWalkConfig {
        max_nodes: cap.max_nodes.saturating_add(1),
        ..cap
    };
    let mut decls = Vec::new();
    let mut truncated = false;
    // Pre-order visits a scope before its children. Keep only the outermost
    // scope depth until the walk reaches a sibling or ascends above it.
    let mut scope_depth = None;

    for (index, item) in AstWalkIter::new(tree.walk(), probe).enumerate() {
        if index >= cap.max_nodes as usize {
            truncated = true;
            break;
        }
        // The iterator skips the children of a node at the last allowed depth.
        if item.depth.saturating_add(1) >= cap.max_depth && item.node.child_count() > 0 {
            truncated = true;
        }
        if top_level_only {
            if scope_depth.is_some_and(|depth| item.depth > depth) {
                continue;
            }
            scope_depth = seed_scope(lang, item.node).then_some(item.depth);
        }
        push_declarations(item.node, source, lang, &mut decls);
    }

    DeclScan { decls, truncated }
}

/// The innermost function or container that holds `byte`.
///
/// `decls` must be in the order [`declarations`] returns. A declaration that
/// is neither a function nor a container (a constant, a field, an enum
/// variant, a type alias) never holds a byte: the function or container around
/// it does. Returns `None` for a byte outside every such declaration.
#[must_use]
pub fn enclosing_declaration(decls: &[Declaration], byte: usize) -> Option<&Declaration> {
    // Source order: no declaration that starts after `byte` can hold it.
    let candidates = decls.get(..decls.partition_point(|d| d.byte_range.start <= byte))?;
    candidates
        .iter()
        .rev()
        .find(|d| d.holds_bytes() && d.byte_range.contains(&byte))
}

/// Select declarations with no container and no enclosing declaration that holds sites.
///
/// This range sweep cannot see scopes absent from the declaration list. Use
/// [`scan_top_level_declarations`] to check the tree for those scopes.
/// Pass declarations in the order [`declarations`] returns. Their node ranges
/// are disjoint or nested. Each holder range goes on the stack once and
/// comes off at most once, so the sweep takes linear time.
fn top_level_declarations<D: std::borrow::Borrow<Declaration>>(
    decls: impl IntoIterator<Item = D>,
) -> impl Iterator<Item = D> {
    let mut ends: Vec<usize> = Vec::new();
    decls.into_iter().filter(move |item| {
        let decl = item.borrow();
        let start = decl.byte_range.start;
        for _ in 0..ends.len() {
            if ends.last().is_some_and(|&end| end > start) {
                break;
            }
            ends.pop();
        }
        let top_level = decl.container.is_none() && ends.is_empty();
        if decl.holds_bytes() && !decl.byte_range.is_empty() {
            ends.push(decl.byte_range.end);
        }
        top_level
    })
}

/// Push one [`Declaration`] for each name `node` declares, in source order.
///
/// Most declaring nodes have one `name` field. A Go `const_spec` or `var_spec`
/// can have several (`const Max, Min = 1, 2`); each name is a declaration with
/// the rows and byte range of the whole spec.
fn push_declarations(node: Node<'_>, source: &str, lang: Language, out: &mut Vec<Declaration>) {
    let kind = node.kind();
    if !is_declaration_kind(lang, kind) {
        return;
    }
    let mut cursor = node.walk();
    let names: Vec<(Range<usize>, &str)> = node
        .children_by_field_name("name", &mut cursor)
        .filter(|name| usable_name(node, *name))
        .filter_map(|name| {
            let bytes = name.byte_range();
            let text = source.get(bytes.clone()).filter(|n| !n.is_empty())?;
            Some((bytes, text))
        })
        .collect();
    if names.is_empty() {
        return;
    }

    let (container, scope) = match placement(node, source, lang) {
        Placement::Member(container) => (container, None),
        Placement::Nested(block) => {
            let scoped_function = matches!(lang, Language::TypeScript | Language::JavaScript)
                && (matches!(
                    kind,
                    "function_declaration"
                        | "generator_function_declaration"
                        | "function_signature"
                ) || is_function_variable(node));
            if !scoped_function && VARIABLE_KINDS.contains(&kind) {
                return;
            }
            (None, scoped_function.then_some(block))
        }
    };

    let start = node.start_position();
    let end = node.end_position();
    // A node that ends after its trailing newline ends at column 0 of the
    // next row; that row holds none of the declaration.
    let last_row = if end.column == 0 && end.row > start.row {
        end.row - 1
    } else {
        end.row
    };

    out.extend(names.into_iter().map(|(name_bytes, name)| Declaration {
        name: name.to_owned(),
        kind,
        name_bytes,
        first_row: start.row,
        last_row,
        container: container.clone(),
        byte_range: node.byte_range(),
        scope: scope.clone(),
    }));
}

fn is_declaration_kind(lang: Language, kind: &str) -> bool {
    match lang {
        Language::Rust => matches!(
            kind,
            "function_item"
                | "function_signature_item"
                | "struct_item"
                | "enum_item"
                | "union_item"
                | "trait_item"
                | "type_item"
                | "const_item"
                | "static_item"
                | "mod_item"
                | "macro_definition"
                | "enum_variant"
                | "field_declaration"
        ),
        Language::TypeScript | Language::JavaScript => matches!(
            kind,
            "function_declaration"
                | "generator_function_declaration"
                | "function_signature"
                | "class_declaration"
                | "abstract_class_declaration"
                | "interface_declaration"
                | "type_alias_declaration"
                | "enum_declaration"
                | "method_definition"
                | "variable_declarator"
        ),
        Language::Python => matches!(kind, "function_definition" | "class_definition"),
        Language::Go => matches!(
            kind,
            "function_declaration" | "method_declaration" | "type_spec" | "const_spec" | "var_spec"
        ),
        _ => matches!(node_kind_priority(kind), 2 | 4 | 5),
    }
}

/// Whether `name`, a child of the declaring `node` under its `name` field,
/// spells a declared name.
///
/// Walking a repeated field also yields the `,` between the names, so an
/// anonymous node is no name.
fn usable_name(node: Node<'_>, name: Node<'_>) -> bool {
    // A destructuring pattern (`const { a, b } = x`) names no single thing.
    name.is_named()
        && !name.is_missing()
        && !(node.kind() == "variable_declarator" && name.kind() != "identifier")
}

/// Where a declaration sits relative to the code around it.
enum Placement {
    /// Directly in a container, or a global declaration with `None`.
    Member(Option<String>),
    /// Inside a scope, with the byte range of that scope's node.
    Nested(Range<usize>),
}

/// What an ancestor node means for the declarations below it.
enum Role {
    Container,
    Scope,
    Transparent,
}

/// In TypeScript, only `declare global` has a `statement_block` directly
/// under `ambient_declaration`. A direct function declaration or signature
/// in that block, with or without `export`, has global scope. Do not pass this
/// rule to deeper blocks.
fn placement(node: Node<'_>, source: &str, lang: Language) -> Placement {
    let max_hops = AstWalkConfig::DEFAULT_MAX_DEPTH as usize;
    let parent = node.parent();
    let statement_parent = parent
        .filter(|n| n.kind() == "export_statement")
        .map_or(parent, |export| export.parent());
    for ancestor in std::iter::successors(parent, |n| n.parent()).take(max_hops) {
        match ancestor_role(lang, ancestor.kind()) {
            Role::Container => return Placement::Member(container_name(ancestor, source)),
            Role::Scope => {
                if lang == Language::TypeScript
                    && matches!(node.kind(), "function_declaration" | "function_signature")
                    && Some(ancestor) == statement_parent
                    && ancestor
                        .parent()
                        .is_some_and(|n| n.kind() == "ambient_declaration")
                {
                    return Placement::Member(None);
                }
                return Placement::Nested(ancestor.byte_range());
            }
            Role::Transparent => {}
        }
    }
    // Go declares the container of a method on the method itself: its
    // receiver type. Go has no container node.
    if lang == Language::Go {
        return Placement::Member(go_receiver_type(node, source));
    }
    Placement::Member(None)
}

fn ancestor_role(lang: Language, kind: &str) -> Role {
    let (is_container, is_scope) = match lang {
        Language::Rust => (
            matches!(
                kind,
                "impl_item"
                    | "trait_item"
                    | "mod_item"
                    | "struct_item"
                    | "enum_item"
                    | "union_item"
                    | "enum_variant"
            ),
            kind == "block",
        ),
        Language::TypeScript | Language::JavaScript => (
            matches!(
                kind,
                "class_declaration"
                    | "abstract_class_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
            ),
            kind == "statement_block",
        ),
        Language::Python => (kind == "class_definition", kind == "function_definition"),
        Language::Go => (false, kind == "block"),
        _ => {
            let priority = node_kind_priority(kind);
            (matches!(priority, 2 | 5), priority == 4)
        }
    };
    if is_container {
        Role::Container
    } else if is_scope {
        Role::Scope
    } else {
        Role::Transparent
    }
}

fn seed_scope(lang: Language, node: Node<'_>) -> bool {
    let kind = node.kind();
    // The declaration walk's placement rule only needs to find named
    // containers and function bodies. Seeds also exclude nondeclaring bodies.
    // A Python block is not one: a def under a module-level if, try or with
    // is a module global.
    !matches!(ancestor_role(lang, kind), Role::Transparent)
        || match lang {
            Language::TypeScript | Language::JavaScript => {
                matches!(kind, "class" | "object" | "switch_body")
                    || (kind == "for_statement"
                        && node
                            .child_by_field_name("initializer")
                            .is_some_and(|init| init.kind() == "lexical_declaration"))
            }
            _ => false,
        }
}

fn container_name(container: Node<'_>, source: &str) -> Option<String> {
    let name_node = if container.kind() == "impl_item" {
        type_name_node(container.child_by_field_name("type")?)?
    } else {
        container.child_by_field_name("name")?
    };
    source.get(name_node.byte_range()).map(str::to_owned)
}

fn go_receiver_type(method: Node<'_>, source: &str) -> Option<String> {
    if method.kind() != "method_declaration" {
        return None;
    }
    let receiver = method.child_by_field_name("receiver")?;
    let receiver_type = receiver.named_child(0)?.child_by_field_name("type")?;
    let name_node = type_name_node(receiver_type)?;
    source.get(name_node.byte_range()).map(str::to_owned)
}

/// The identifier of a type, without references, pointers, generic arguments
/// or path prefixes: `&a::b::Foo<T>` gives `Foo`. Other types have no name.
fn type_name_node(mut ty: Node<'_>) -> Option<Node<'_>> {
    for _ in 0..MAX_TYPE_UNWRAP {
        ty = match ty.kind() {
            "type_identifier" => return Some(ty),
            "generic_type" | "reference_type" => ty.child_by_field_name("type")?,
            "scoped_type_identifier" => ty.child_by_field_name("name")?,
            "pointer_type" => ty.named_child(0)?,
            _ => return None,
        };
    }
    None
}

#[cfg(test)]
mod top_level_tests {
    use super::*;
    use crate::Parser;
    use std::cell::Cell;

    #[test]
    fn top_level_sweep_agrees_with_enclosing_declaration_on_six_grammars() -> crate::Result<()> {
        let fixtures = [
            (
                Language::Rust,
                "rs",
                "struct A { field: i32 }\nimpl A { fn method() {} }\nmod m { fn member() {} }\nfn outer() { fn inner() {} }\nconst LAST: i32 = 0;",
                &["A", "m", "outer", "LAST"][..],
            ),
            (
                Language::Python,
                "py",
                "class A:\n  def method(self): pass\ndef outer():\n  def inner(): pass\ndef last(): pass\n",
                &["A", "outer", "last"][..],
            ),
            (
                Language::Go,
                "go",
                "package p\ntype A struct {}\nfunc (a A) method() {}\nconst X, Y = 1, 2\n",
                &["A", "X", "Y"][..],
            ),
            (
                Language::JavaScript,
                "js",
                "class A { method() {} }\nfunction outer() { function inner() {} }\nconst x = 1;",
                &["A", "outer", "x"][..],
            ),
            (
                Language::TypeScript,
                "ts",
                "interface A {}\nclass B { method() {} }\nfunction outer() { function inner() {} }\ntype Last = A;",
                &["A", "B", "outer", "Last"][..],
            ),
            (
                Language::TypeScript,
                "tsx",
                "const View = () => <div />;\nclass A { method() {} }\nfunction outer() { function inner() {} }",
                &["View", "A", "outer"][..],
            ),
        ];
        for (lang, ext, source, expected) in fixtures {
            let tree = Parser::new_for_extension(lang, ext)?.parse(source)?;
            assert!(!tree.root_node().has_error(), "{ext}");
            let scan = declarations(&tree, source, lang);
            let reference: Vec<_> = scan
                .decls
                .iter()
                .enumerate()
                .filter_map(|(index, decl)| {
                    (decl.container.is_none()
                        && enclosing_declaration(&scan.decls[..index], decl.byte_range.start)
                            .is_none())
                    .then_some(decl.name.as_str())
                })
                .collect();
            assert_eq!(reference, expected, "{ext}");
            assert_eq!(
                top_level_declarations(&scan.decls)
                    .map(|decl| decl.name.as_str())
                    .collect::<Vec<_>>(),
                reference,
                "{ext}"
            );
        }
        Ok(())
    }

    #[test]
    fn local_function_variables_do_not_hold_sites_or_hide_declarations_in_the_sweep()
    -> crate::Result<()> {
        let prefix = "run(() => { const local = () => { function inner() {} ";
        let source = format!("{prefix}hit(); }}; }});");
        let lang = Language::TypeScript;
        let tree = Parser::new(lang)?.parse(&source)?;
        assert!(!tree.root_node().has_error());
        let scan = declarations(&tree, &source, lang);
        let reference: Vec<_> = scan
            .decls
            .iter()
            .enumerate()
            .filter_map(|(index, decl)| {
                enclosing_declaration(&scan.decls[..index], decl.byte_range.start)
                    .is_none()
                    .then_some(decl.name.as_str())
            })
            .collect();
        assert_eq!(reference, ["local", "inner"]);
        assert_eq!(
            top_level_declarations(&scan.decls)
                .map(|decl| decl.name.as_str())
                .collect::<Vec<_>>(),
            reference
        );
        assert!(enclosing_declaration(&scan.decls, prefix.len()).is_none());
        assert!(
            scan_top_level_declarations(&tree, &source, lang)
                .decls
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn only_direct_functions_in_declare_global_have_global_scope() -> crate::Result<()> {
        let source = "\
export {};
    declare global /* comment */ {
        function signature(): void;
        function implementation() { function inner() {} }
        export function exported(): void;
        export default function fallback(): void;
        const variable = () => {};
        let ordinary: number;
        namespace N { export function member(): void; }
    }
    declare namespace Other { function unrelated(): void; }
    function outside() {}
";
        let lang = Language::TypeScript;
        for ext in ["ts", "tsx"] {
            let tree = Parser::new_for_extension(lang, ext)?.parse(source)?;
            assert!(!tree.root_node().has_error(), "{ext}");
            let scan = declarations(&tree, source, lang);
            let names: Vec<_> = scan.decls.iter().map(|decl| decl.name.as_str()).collect();
            assert_eq!(
                names,
                [
                    "signature",
                    "implementation",
                    "inner",
                    "exported",
                    "fallback",
                    "variable",
                    "member",
                    "unrelated",
                    "outside"
                ]
            );
            for decl in &scan.decls {
                assert_eq!(decl.container, None, "{ext}: {}", decl.name);
                assert_eq!(
                    decl.scope.is_none(),
                    matches!(
                        decl.name.as_str(),
                        "signature" | "implementation" | "exported" | "fallback" | "outside"
                    ),
                    "{ext}: {}",
                    decl.name
                );
            }
            let seeds = scan_top_level_declarations(&tree, source, lang);
            let names: Vec<_> = seeds.decls.iter().map(|decl| decl.name.as_str()).collect();
            assert_eq!(names, ["outside"], "{ext}");
        }
        Ok(())
    }

    #[test]
    fn seed_sweep_ignores_unnamed_class_scope_without_changing_declarations() -> crate::Result<()> {
        let source = "export default class { member() {} }\nfunction namedFn() {}";
        let lang = Language::TypeScript;
        let tree = Parser::new(lang)?.parse(source)?;
        let scan = declarations(&tree, source, lang);
        assert_eq!(
            scan.decls
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["member", "namedFn"]
        );
        assert_eq!(
            enclosing_declaration(&scan.decls, scan.decls[0].name_bytes.start)
                .map(|d| d.name.as_str()),
            Some("member")
        );
        assert_eq!(
            scan_top_level_declarations(&tree, source, lang)
                .decls
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["namedFn"]
        );
        Ok(())
    }

    #[test]
    fn top_level_sweep_reads_each_of_100000_flat_declarations_once() {
        let visits = Cell::new(0);
        let decls = (0..100_000)
            .map(|start| Declaration {
                name: String::new(),
                kind: "function_item",
                name_bytes: start..start + 1,
                first_row: start,
                last_row: start,
                container: None,
                byte_range: start..start + 1,
                scope: None,
            })
            .inspect(|_| visits.set(visits.get() + 1));
        assert_eq!(top_level_declarations(decls).count(), 100_000);
        assert_eq!(visits.get(), 100_000);
    }
}
