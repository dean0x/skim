//! Role oracle for Rust, Python, TypeScript, TSX, JavaScript and Go.
//!
//! [`role_site_list`] lists sites for a set of names: definitions, calls,
//! imports and other identifier references. [`role_sites`] lists the lines
//! for each role of one name. [`call_sites`] lists all calls with their holders.
//! [`definition_names`] lists each declared name with its line.
//!
//! The role names are those of the scoreboard's hand classification
//! (`SiteRole` in `rskim-bench`'s golden module) and of the search engine's
//! role rules. This crate reads neither: the rules are restated here from the
//! grammars (`node-types.json` of each pinned grammar), so a disagreement
//! between the engine and this oracle shows up as a scoreboard diff
//! (`tests/independence.rs` keeps the crate free of `rskim-*` dependencies).
//!
//! # Queries
//!
//! The grammar knowledge lives in query files,
//! `crates/rskim-oracle/queries/roles/<role>.<lang>.scm`, compiled in with
//! `include_str!`. Line 2 of each is `; Grammar: <crate> <version>`, and a test
//! keeps it equal to the version the workspace `Cargo.lock` resolves (the
//! convention of the structural queries, [`crate::structural`]). `.tsx` is
//! parsed with the TSX grammar.
//!
//! - `definition.<lang>.scm` captures the name node of each declaration kind:
//!   Rust `function_item`, `function_signature_item`, `struct_item`,
//!   `enum_item`, `union_item`, `trait_item`, `type_item`, `const_item`,
//!   `static_item`, `mod_item`, `macro_definition`, `enum_variant`,
//!   `field_declaration`; TypeScript, TSX and JavaScript
//!   `function_declaration`, `generator_function_declaration`,
//!   `function_signature`, `class_declaration`, `abstract_class_declaration`,
//!   `interface_declaration`, `type_alias_declaration`, `enum_declaration`,
//!   `method_definition` (the kinds the grammar has) and `variable_declarator`;
//!   Python `function_definition`, `class_definition`; Go
//!   `function_declaration`, `method_declaration`, `type_spec`, `const_spec`,
//!   `var_spec`. A query cannot say "not inside a block", so the name of a
//!   `variable_declarator` carries the capture `@name.outside_block` and
//!   counts only when no ancestor is a `statement_block`. Every other name is
//!   `@name`.
//! - `call.<lang>.scm` captures `@callee`, the identifier in callee position:
//!   `call_expression.function`, `macro_invocation.macro` (Rust),
//!   `call.function` (Python), `new_expression.constructor` (TypeScript, TSX,
//!   JavaScript), seen through the wrappers that pass the name on
//!   (`scoped_identifier.name`, `field_expression.field`,
//!   `member_expression.property`, `generic_function.function`,
//!   `attribute.attribute`, `selector_expression.field`). `call_sites` also
//!   reads Rust call-shaped tokens in macro arguments. `role_sites` keeps the
//!   explicit grammar-node criteria of the role-precision ratchet.
//! - `import.<lang>.scm` captures `@import`, the import node: Rust
//!   `use_declaration`; Python `import_statement` and `import_from_statement`;
//!   TypeScript, TSX and JavaScript `import_statement` and an
//!   `export_statement` that has a `source`; Go `import_declaration`. A query
//!   cannot reach every depth below a node, so the code then visits the
//!   identifier leaves under it (a leaf whose kind is `identifier` or ends in
//!   `_identifier`). The path string of an import is a string, not an
//!   identifier, so it never counts.
//! - `ref.<lang>.scm` captures `@ref` for identifier kinds. A leaf counts
//!   only if its byte range did not yield a definition, call or import site.
//! - `holder.<lang>.scm` captures `@holder`, the whole declaration of a
//!   function or container. `@holder.outside_block` also checks whether a
//!   variable is local before it can hold a call.
//!
//! A name counts where the identifier's text equals it exactly: a longer
//! identifier that contains the name does not, and neither does a comment or a
//! string. One line can appear in several role lists.
//!
//! # Limits
//!
//! The declaration kinds are those above. Not covered: Go `type_alias`,
//! Python `future_import_statement`, a TypeScript private name (`#name`), a
//! destructured binding, and a Go generic call (`f[T](x)`, which the grammar
//! shares with indexing).

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::LazyLock;

use anyhow::Context;
use tree_sitter::{Node, Point, Query, StreamingIterator, Tree};

use crate::structural::{OracleLang, OracleScratch, first_line};

/// The lines (1-based, sorted, de-duplicated) where one name has each role.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoleSites {
    /// Lines where the name is declared.
    pub defs: Vec<u32>,
    /// Lines where the name is in a callee position.
    pub calls: Vec<u32>,
    /// Lines where the name is an identifier below an import node.
    pub imports: Vec<u32>,
    /// Lines where the name is an identifier outside the other roles.
    pub refs: Vec<u32>,
}

/// Lines for each role of `name` in `source`. The call lines exclude Rust
/// macro-argument callees to preserve the role-precision sample set.
///
/// # Errors
///
/// As [`role_site_list`].
#[must_use = "the oracle can fail to report role lines"]
pub fn role_sites(lang: OracleLang, source: &str, name: &str) -> anyhow::Result<RoleSites> {
    let names = name_set(&[name])?;
    let mut lines = RoleSites::default();
    for site in extract_sites(lang, source, Some(&names), false)? {
        if site.macro_argument {
            continue;
        }
        let role_lines = match site.role {
            SiteRole::Def => &mut lines.defs,
            SiteRole::Call => &mut lines.calls,
            SiteRole::Import => &mut lines.imports,
            SiteRole::Ref => &mut lines.refs,
        };
        if role_lines.last() != Some(&site.line) {
            role_lines.push(site.line);
        }
    }
    Ok(lines)
}

/// Every name declared in `source`, parsed as `lang`, with the 1-based line of
/// its declaration: the names whose [`role_sites`] `defs` would list that line.
/// Sorted by `(name, line)` and de-duplicated.
///
/// # Errors
///
/// The parser returns no tree; a query does not compile, or needed more
/// in-progress matches than the oracle's limit.
pub fn definition_names(lang: OracleLang, source: &str) -> anyhow::Result<Vec<(String, u32)>> {
    let oracle = ORACLE
        .as_ref()
        .map_err(|message| anyhow::anyhow!("the role oracle does not compile: {message}"))?;
    let mut scratch = OracleScratch::new();
    let tree = scratch.parse(lang, source)?;
    oracle.definitions(lang, &mut scratch, &tree, source)
}

/// Distinct file-scope names from the independent definition query.
/// A role site's holder cannot establish scope: a declaration can hold its
/// own name, and an unnamed scope need not produce a holder.
///
/// # Errors
///
/// As [`definition_names`].
#[must_use = "the oracle can fail to report file-scope definitions"]
pub fn file_scope_names(lang: OracleLang, source: &str) -> anyhow::Result<BTreeSet<&str>> {
    let oracle = ORACLE
        .as_ref()
        .map_err(|message| anyhow::anyhow!("the role oracle does not compile: {message}"))?;
    let mut scratch = OracleScratch::new();
    let tree = scratch.parse(lang, source)?;
    let mut names = BTreeSet::new();
    oracle.visit(
        Role::Definition,
        lang,
        &mut scratch,
        &tree,
        source,
        |_, node| {
            if !node.is_missing() && at_file_scope(lang, node) {
                let name = text(node, source)?;
                if lang != OracleLang::Go || name != "_" {
                    names.insert(name);
                }
            }
            Ok(())
        },
    )?;
    Ok(names)
}

/// Recognize file-scope bindings for `graph impact PATH`. Use grammar
/// parents, not holder names or the product's declaration scan.
fn at_file_scope(lang: OracleLang, name: Node<'_>) -> bool {
    let Some(mut node) = name.parent() else {
        return false;
    };
    if lang == OracleLang::Go && node.kind() == "method_declaration" {
        return false;
    }
    for _ in 0..500 {
        let Some(parent) = node.parent() else {
            return true;
        };
        if parent.parent().is_none() {
            return true;
        }
        let transparent = match lang {
            OracleLang::Rust => false,
            OracleLang::Go => matches!(
                parent.kind(),
                "const_declaration" | "type_declaration" | "var_declaration" | "var_spec_list"
            ),
            // A module-level block does not create a Python scope.
            OracleLang::Python => !matches!(
                parent.kind(),
                "function_definition" | "class_definition" | "lambda"
            ),
            OracleLang::JavaScript | OracleLang::TypeScript | OracleLang::Tsx => {
                match parent.kind() {
                    "export_statement"
                    | "ambient_declaration"
                    | "lexical_declaration"
                    | "variable_declaration" => true,
                    // A module-level `for` initializer can declare a file binding with `var`.
                    "for_statement" => {
                        node.kind() == "variable_declaration"
                            && parent.child_by_field_name("initializer") == Some(node)
                    }
                    _ => false,
                }
            }
        };
        if !transparent {
            return false;
        }
        node = parent;
    }
    false
}

/// A named declaration that holds a site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    /// The declared name as it appears in the source.
    pub name: String,
    /// First line of the declaration (1-based).
    pub first_line: u32,
    /// Last line of the declaration (1-based, inclusive).
    pub last_line: u32,
}

/// The role of an identifier site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SiteRole {
    /// A declaration name.
    Def,
    /// A callee.
    Call,
    /// An identifier below an import node.
    Import,
    /// An identifier leaf outside the other roles.
    Ref,
}

/// One identifier site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleSite {
    /// Exact identifier text.
    pub name: String,
    /// The role of this site.
    pub role: SiteRole,
    /// Line of the identifier (1-based).
    pub line: u32,
    /// Byte column of the identifier (0-based).
    pub column: usize,
    /// The smallest declaration that holds the site byte, or `None`.
    pub holder: Option<Holder>,
    /// True only for callees read from Rust macro-argument tokens.
    pub macro_argument: bool,
}

/// Sites for `names` in `source`, sorted by `(line, byte column, role)`.
/// Match names exactly. Duplicate names do not duplicate sites. Separate
/// sites on the same line stay separate. An empty name slice gives no sites.
///
/// # Errors
///
/// A name is empty, the parser returns no tree, a query is absent or invalid,
/// a position is invalid, or tree-sitter drops matches at the cursor limit.
#[must_use = "the oracle can fail to report role sites"]
pub fn role_site_list(
    lang: OracleLang,
    source: &str,
    names: &[&str],
) -> anyhow::Result<Vec<RoleSite>> {
    let names = name_set(names)?;
    if names.is_empty() {
        return Ok(Vec::new());
    }
    extract_sites(lang, source, Some(&names), true)
}

fn name_set<'a>(names: &[&'a str]) -> anyhow::Result<BTreeSet<&'a str>> {
    anyhow::ensure!(
        !names.contains(&""),
        "the role oracle needs a non-empty name"
    );
    Ok(names.iter().copied().collect())
}

/// One callee capture, with its position and innermost holder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSite {
    /// Text of the callee identifier.
    pub callee: String,
    /// Line of the callee (1-based).
    pub line: u32,
    /// Byte column of the callee (0-based).
    pub column: usize,
    /// The smallest declaration that holds the callee byte, or `None`.
    pub holder: Option<Holder>,
}

/// Every callee capture in `source`, sorted by `(line, column, callee)`.
/// Separate captures on the same line are not merged.
///
/// # Errors
///
/// A query is absent or does not compile, the parser returns no tree, a
/// position does not fit, or the query exceeds the cursor's match limit.
#[must_use = "the oracle can fail to report call sites"]
pub fn call_sites(lang: OracleLang, source: &str) -> anyhow::Result<Vec<CallSite>> {
    Ok(extract_sites(lang, source, None, true)?
        .into_iter()
        .map(|site| CallSite {
            callee: site.name,
            line: site.line,
            column: site.column,
            holder: site.holder,
        })
        .collect())
}

/// With a name set, read all site roles. Without one, read all calls only.
/// The line projection does not need holder queries.
fn extract_sites(
    lang: OracleLang,
    source: &str,
    names: Option<&BTreeSet<&str>>,
    with_holders: bool,
) -> anyhow::Result<Vec<RoleSite>> {
    let oracle = ORACLE
        .as_ref()
        .map_err(|message| anyhow::anyhow!("the role oracle does not compile: {message}"))?;
    let mut scratch = OracleScratch::new();
    let tree = scratch.parse(lang, source)?;
    let mut sites: Vec<(Range<usize>, RoleSite)> = Vec::new();
    let roles: &[Role] = if names.is_some() {
        &[Role::Definition, Role::Call, Role::Import, Role::Ref]
    } else {
        &[Role::Call]
    };
    for &role in roles {
        // Refs are the complement of the other site roles at the same byte
        // range, not on the same line. Include the supplemental Rust calls.
        let excluded: BTreeSet<_> = if role == Role::Ref {
            sites
                .iter()
                .map(|(bytes, _)| (bytes.start, bytes.end))
                .collect()
        } else {
            BTreeSet::new()
        };
        let mut push = |role, node: Node<'_>, macro_argument| {
            let name = text(node, source)?;
            if names.is_some_and(|names| !names.contains(name)) {
                return Ok(());
            }
            sites.push((
                node.byte_range(),
                RoleSite {
                    name: name.to_owned(),
                    role,
                    line: first_line(node)?,
                    column: node.start_position().column,
                    holder: None,
                    macro_argument,
                },
            ));
            Ok(())
        };
        oracle.visit(
            role,
            lang,
            &mut scratch,
            &tree,
            source,
            |kind, node| match kind {
                Capture::Name | Capture::NameOutsideBlock if kind.is_definition(node) => {
                    push(SiteRole::Def, node, false)
                }
                Capture::Callee => push(SiteRole::Call, node, false),
                Capture::ImportNode => {
                    visit_identifier_leaves(node, |leaf| push(SiteRole::Import, leaf, false))
                }
                Capture::Ref
                    if is_identifier_leaf(node)
                        && !excluded.contains(&(node.start_byte(), node.end_byte())) =>
                {
                    push(SiteRole::Ref, node, false)
                }
                _ => Ok(()),
            },
        )?;
        if role == Role::Call && lang == OracleLang::Rust {
            let query = RUST_MACRO_CALLS
                .as_ref()
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            query.visit(&mut scratch, &tree, source, |_, node| {
                if rust_macro_argument_callee(node) {
                    push(SiteRole::Call, node, true)?;
                }
                Ok(())
            })?;
        }
    }

    sites.sort_unstable_by_key(|(_, site)| (site.line, site.column, site.role));
    if with_holders {
        let mut holders = Vec::new();
        oracle.visit(
            Role::Holder,
            lang,
            &mut scratch,
            &tree,
            source,
            |kind, node| {
                if (kind != Capture::HolderOutsideBlock || !holder_in_body(node))
                    && let Some(holder) = read_holder(node, source)?
                {
                    holders.push((node.byte_range(), holder));
                }
                Ok(())
            },
        )?;
        assign_holders(&mut sites, holders);
    }
    Ok(sites.into_iter().map(|(_, site)| site).collect())
}

// ============================================================================
// Registry
// ============================================================================

/// Query roles within the oracle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    Definition,
    Call,
    Holder,
    Import,
    Ref,
    Specifier,
}

impl Role {
    /// The role's part of a query file name, `<role>.<lang>.scm`.
    fn file_stem(self) -> &'static str {
        match self {
            Role::Definition => "definition",
            Role::Call => "call",
            Role::Holder => "holder",
            Role::Import => "import",
            Role::Ref => "ref",
            Role::Specifier => "specifier",
        }
    }

    /// What a capture named `capture` means in this role's queries; `None`
    /// for a name the role does not use.
    fn capture(self, capture: &str) -> Option<Capture> {
        match (self, capture) {
            (Role::Definition, "name") => Some(Capture::Name),
            (Role::Definition, "name.outside_block") => Some(Capture::NameOutsideBlock),
            (Role::Call, "callee") => Some(Capture::Callee),
            (Role::Holder, "holder") => Some(Capture::Holder),
            (Role::Holder, "holder.outside_block") => Some(Capture::HolderOutsideBlock),
            (Role::Import, "import") => Some(Capture::ImportNode),
            (Role::Ref, "ref") => Some(Capture::Ref),
            (Role::Specifier, "spec") => Some(Capture::Specifier),
            _ => None,
        }
    }

    /// The capture every query of this role must hold.
    fn required_capture(self) -> &'static str {
        match self {
            Role::Definition => "name",
            Role::Call => "callee",
            Role::Holder => "holder",
            Role::Import => "import",
            Role::Ref => "ref",
            Role::Specifier => "spec",
        }
    }
}

/// How a captured node becomes a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Capture {
    /// A declaration's name node.
    Name,
    /// A variable name outside every block, or with a direct function value.
    NameOutsideBlock,
    /// An identifier in callee position.
    Callee,
    /// A whole holder declaration.
    Holder,
    /// A variable declaration that can hold a call only if it is not local.
    HolderOutsideBlock,
    /// An import node; the identifier leaves below it are the sites.
    ImportNode,
    /// An identifier-kind candidate for a reference site.
    Ref,
    /// A static module specifier or Python imported name.
    Specifier,
}

impl Capture {
    fn is_definition(self, node: Node<'_>) -> bool {
        match self {
            Capture::Name => true,
            Capture::NameOutsideBlock => {
                !inside(node, BLOCK_KIND) || node.parent().is_some_and(has_direct_function_value)
            }
            _ => false,
        }
    }
}

/// One registered role query.
#[derive(Debug, Clone, Copy)]
struct RoleQuery {
    role: Role,
    lang: OracleLang,
    source: &'static str,
}

impl RoleQuery {
    /// `<role>.<lang>.scm`.
    fn file_name(&self) -> String {
        format!("{}.{}.scm", self.role.file_stem(), self.lang)
    }
}

/// Registry row: `(role, OracleLang variant, role file stem, file-name
/// language)`. The text is `include_str!`ed from
/// `queries/roles/<stem>.<file language>.scm`; a unit test checks that the file
/// is the one the row names and that every file is registered.
macro_rules! role_query {
    ($role:ident, $stem:literal, $lang:ident, $file_lang:literal) => {
        RoleQuery {
            role: Role::$role,
            lang: OracleLang::$lang,
            source: include_str!(concat!("../queries/roles/", $stem, ".", $file_lang, ".scm")),
        }
    };
}

/// Every role query, sorted by `(role, file-name language)` as the files are.
const ROLE_QUERIES: &[RoleQuery] = &[
    role_query!(Call, "call", Go, "go"),
    role_query!(Call, "call", JavaScript, "javascript"),
    role_query!(Call, "call", Python, "python"),
    role_query!(Call, "call", Rust, "rust"),
    role_query!(Call, "call", Tsx, "tsx"),
    role_query!(Call, "call", TypeScript, "typescript"),
    role_query!(Definition, "definition", Go, "go"),
    role_query!(Definition, "definition", JavaScript, "javascript"),
    role_query!(Definition, "definition", Python, "python"),
    role_query!(Definition, "definition", Rust, "rust"),
    role_query!(Definition, "definition", Tsx, "tsx"),
    role_query!(Definition, "definition", TypeScript, "typescript"),
    role_query!(Holder, "holder", Go, "go"),
    role_query!(Holder, "holder", JavaScript, "javascript"),
    role_query!(Holder, "holder", Python, "python"),
    role_query!(Holder, "holder", Rust, "rust"),
    role_query!(Holder, "holder", Tsx, "tsx"),
    role_query!(Holder, "holder", TypeScript, "typescript"),
    role_query!(Import, "import", Go, "go"),
    role_query!(Import, "import", JavaScript, "javascript"),
    role_query!(Import, "import", Python, "python"),
    role_query!(Import, "import", Rust, "rust"),
    role_query!(Import, "import", Tsx, "tsx"),
    role_query!(Import, "import", TypeScript, "typescript"),
    role_query!(Ref, "ref", Go, "go"),
    role_query!(Ref, "ref", JavaScript, "javascript"),
    role_query!(Ref, "ref", Python, "python"),
    role_query!(Ref, "ref", Rust, "rust"),
    role_query!(Ref, "ref", Tsx, "tsx"),
    role_query!(Ref, "ref", TypeScript, "typescript"),
    role_query!(Specifier, "specifier", JavaScript, "javascript"),
    role_query!(Specifier, "specifier", Python, "python"),
    role_query!(Specifier, "specifier", Tsx, "tsx"),
    role_query!(Specifier, "specifier", TypeScript, "typescript"),
];

/// Run the specifier query on a tree that the caller already parsed.
pub(crate) fn visit_specifier_nodes(
    lang: OracleLang,
    scratch: &mut OracleScratch,
    tree: &Tree,
    source: &str,
    mut on_node: impl FnMut(Node<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let oracle = ORACLE.as_ref().map_err(|e| anyhow::anyhow!("{e}"))?;
    oracle.visit(Role::Specifier, lang, scratch, tree, source, |_, node| {
        on_node(node)
    })
}

/// Node kind that marks a local variable in the definition query.
const BLOCK_KIND: &str = "statement_block";

/// Test the direct value of a `variable_declarator`, without unwrapping it.
/// Restate `is_function_variable` from `crates/rskim-core/src/decl.rs` so the
/// oracle checks the same rule without a dependency on the engine.
fn has_direct_function_value(node: Node<'_>) -> bool {
    node.child_by_field_name("value").is_some_and(|value| {
        matches!(
            value.kind(),
            "arrow_function" | "function_expression" | "generator_function"
        )
    })
}

// ============================================================================
// Compiled oracle
// ============================================================================

/// A query with the meaning of each of its captures, by capture index.
struct CompiledRole {
    role: Role,
    lang: OracleLang,
    file_name: String,
    query: Query,
    captures: Vec<Capture>,
}

/// Every role query, compiled once.
struct RoleOracle {
    queries: Vec<CompiledRole>,
}

/// Compiled on first use and shared (a `tree_sitter::Query` is `Send + Sync`).
/// The error is the rendered failure, since `anyhow::Error` is not `Clone`.
static ORACLE: LazyLock<Result<RoleOracle, String>> =
    LazyLock::new(|| RoleOracle::new().map_err(|e| format!("{e:#}")));

/// The Rust grammar leaves macro arguments as token trees, not call
/// expressions. A match yields a flagged call, not a ref.
const RUST_MACRO_CALL_QUERY: RoleQuery = RoleQuery {
    role: Role::Call,
    lang: OracleLang::Rust,
    source: "\
; Rust macro argument call candidates.
; Grammar: tree-sitter-rust 0.24.0.
(token_tree (identifier) @callee)",
};

static RUST_MACRO_CALLS: LazyLock<Result<CompiledRole, String>> = LazyLock::new(|| {
    compile_named(&RUST_MACRO_CALL_QUERY, "Rust macro arguments".into())
        .map_err(|e| format!("{e:#}"))
});

impl RoleOracle {
    /// Compile every registered query.
    ///
    /// # Errors
    ///
    /// A query that does not compile against its grammar, holds a capture its
    /// role does not use (a misspelt name would otherwise match nothing,
    /// silently), lacks the capture its role needs, or duplicates another
    /// `(role, language)` pair.
    fn new() -> anyhow::Result<Self> {
        Self::from_queries(ROLE_QUERIES)
    }

    fn from_queries(queries: &[RoleQuery]) -> anyhow::Result<Self> {
        let queries = queries
            .iter()
            .map(compile)
            .collect::<anyhow::Result<Vec<_>>>()?;
        for (i, a) in queries.iter().enumerate() {
            anyhow::ensure!(
                !queries[..i]
                    .iter()
                    .any(|b| b.role == a.role && b.lang == a.lang),
                "role query {} is registered twice",
                a.file_name
            );
        }
        Ok(RoleOracle { queries })
    }

    /// Every declared name with its 1-based line, sorted and de-duplicated.
    fn definitions(
        &self,
        lang: OracleLang,
        scratch: &mut OracleScratch,
        tree: &Tree,
        source: &str,
    ) -> anyhow::Result<Vec<(String, u32)>> {
        let mut names = Vec::new();
        self.visit(
            Role::Definition,
            lang,
            scratch,
            tree,
            source,
            |kind, node| {
                if kind.is_definition(node) {
                    names.push((text(node, source)?.to_string(), first_line(node)?));
                }
                Ok(())
            },
        )?;
        names.sort_unstable();
        names.dedup();
        Ok(names)
    }

    /// Run the `(role, lang)` query over `tree` and hand every captured node
    /// to `on_capture` with its meaning.
    ///
    /// # Errors
    ///
    /// No query for `(role, lang)`; a capture the query did not declare; an
    /// `on_capture` error (named with the query file); the query exceeded the
    /// cursor's match limit.
    fn visit(
        &self,
        role: Role,
        lang: OracleLang,
        scratch: &mut OracleScratch,
        tree: &Tree,
        source: &str,
        on_capture: impl FnMut(Capture, Node<'_>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        self.queries
            .iter()
            .find(|q| q.role == role && q.lang == lang)
            .ok_or_else(|| anyhow::anyhow!("no {} role query for {lang}", role.file_stem()))?
            .visit(scratch, tree, source, on_capture)
    }
}

impl CompiledRole {
    fn visit(
        &self,
        scratch: &mut OracleScratch,
        tree: &Tree,
        source: &str,
        mut on_capture: impl FnMut(Capture, Node<'_>) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        {
            let mut matches =
                scratch
                    .cursor
                    .matches(&self.query, tree.root_node(), source.as_bytes());
            while let Some(m) = matches.next() {
                for capture in m.captures {
                    let kind = usize::try_from(capture.index)
                        .ok()
                        .and_then(|index| self.captures.get(index))
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "role query {} matched capture {} it did not declare",
                                self.file_name,
                                capture.index
                            )
                        })?;
                    on_capture(*kind, capture.node)
                        .with_context(|| format!("role query {}", self.file_name))?;
                }
            }
        }
        anyhow::ensure!(
            !scratch.cursor.did_exceed_match_limit(),
            "role query {} needed more than the oracle's match limit of {} in-progress \
             matches, so tree-sitter dropped matches",
            self.file_name,
            scratch.cursor.match_limit()
        );
        Ok(())
    }
}

fn compile(spec: &RoleQuery) -> anyhow::Result<CompiledRole> {
    compile_named(spec, spec.file_name())
}

fn compile_named(spec: &RoleQuery, file_name: String) -> anyhow::Result<CompiledRole> {
    let query = Query::new(&spec.lang.grammar(), spec.source)
        .with_context(|| format!("compiling role query {file_name}"))?;
    let captures = query
        .capture_names()
        .iter()
        .map(|name| {
            spec.role.capture(name).ok_or_else(|| {
                anyhow::anyhow!(
                    "role query {file_name} has the capture @{name}, which a {} query does not use",
                    spec.role.file_stem()
                )
            })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    anyhow::ensure!(
        query
            .capture_index_for_name(spec.role.required_capture())
            .is_some(),
        "role query {file_name} has no @{} capture",
        spec.role.required_capture()
    );
    Ok(CompiledRole {
        role: spec.role,
        lang: spec.lang,
        file_name,
        query,
        captures,
    })
}

// ============================================================================
// Reading captures
// ============================================================================

/// Copy the token rule of `rskim/src/cmd/search/roles.rs::is_macro_argument_callee`.
/// The query gives the identifier and its direct token-tree parent. Check
/// the immediate siblings because query adjacency ignores anonymous tokens.
fn rust_macro_argument_callee(node: Node<'_>) -> bool {
    const DEFINITION_KEYWORDS: [&str; 6] = ["fn", "struct", "enum", "union", "trait", "type"];
    let Some(next) = node.next_sibling() else {
        return false;
    };
    next.kind() == "token_tree"
        && next.child(0).is_some_and(|open| open.kind() == "(")
        && !node
            .prev_sibling()
            .is_some_and(|prev| DEFINITION_KEYWORDS.contains(&prev.kind()))
}

/// Sweep source-ordered captures. Tree nodes have nested or disjoint byte
/// ranges. Open equal-start holders from outer to inner so the top of the
/// stack is the smallest live holder. Each holder enters and leaves once.
fn assign_holders(
    sites: &mut [(Range<usize>, RoleSite)],
    mut holders: Vec<(Range<usize>, Holder)>,
) {
    holders.sort_unstable_by_key(|(bytes, _)| (bytes.start, Reverse(bytes.end)));
    let mut pending = holders.iter().peekable();
    let mut open: Vec<&(Range<usize>, Holder)> = Vec::new();

    for (range, site) in sites {
        let byte = range.start;
        for _ in 0..open.len() {
            if open.last().is_none_or(|(bytes, _)| bytes.end > byte) {
                break;
            }
            open.pop();
        }
        for _ in 0..pending.len() {
            let Some(holder) = pending.next_if(|(bytes, _)| bytes.start <= byte) else {
                break;
            };
            if holder.0.contains(&byte) {
                debug_assert!(
                    open.last().is_none_or(|(bytes, _)| {
                        bytes.start <= holder.0.start && holder.0.end <= bytes.end
                    }),
                    "open holder ranges must nest"
                );
                open.push(holder);
            }
        }
        site.holder = open.last().map(|(_, holder)| holder.clone());
    }
}

/// Copy of `usable_name` and the source text check in `push_declarations`
/// (`crates/rskim-core/src/decl.rs`). Holder kinds each have one usable name.
fn read_holder(node: Node<'_>, source: &str) -> anyhow::Result<Option<Holder>> {
    let mut cursor = node.walk();
    for name in node.children_by_field_name("name", &mut cursor) {
        if !name.is_named()
            || name.is_missing()
            || (node.kind() == "variable_declarator" && name.kind() != "identifier")
        {
            continue;
        }
        let name = text(name, source)?;
        if !name.is_empty() {
            return Ok(Some(Holder {
                name: name.to_owned(),
                first_line: first_line(node)?,
                last_line: holder_last_line(node.start_position(), node.end_position())?,
            }));
        }
    }
    Ok(None)
}

/// Copy of the last-row rule in `crates/rskim-core/src/decl.rs` (180–186).
fn holder_last_line(start: Point, end: Point) -> anyhow::Result<u32> {
    let row = if end.column == 0 && end.row > start.row {
        end.row - 1
    } else {
        end.row
    };
    row.checked_add(1)
        .and_then(|line| u32::try_from(line).ok())
        .with_context(|| format!("holder ends on row {row}, which does not fit a u32 line number"))
}

/// Apply the nested-variable drop only to `@holder.outside_block` captures.
/// This copies `placement` and `ancestor_role` for TS/JS from
/// `crates/rskim-core/src/decl.rs`: a block makes a local only when no
/// container is nearer. Call assignment uses byte ranges, not this walk.
fn holder_in_body(node: Node<'_>) -> bool {
    // Copy of `AstWalkConfig::DEFAULT_MAX_DEPTH` in rskim-core/src/ast_walk.rs.
    const MAX_HOPS: usize = 500;
    for ancestor in std::iter::successors(node.parent(), Node::parent).take(MAX_HOPS) {
        match ancestor.kind() {
            BLOCK_KIND => return true,
            "class_declaration"
            | "abstract_class_declaration"
            | "interface_declaration"
            | "enum_declaration" => return false,
            _ => {}
        }
    }
    false
}

/// Visit identifier leaves in one pre-order pass bounded by the subtree's
/// node count. Bound each climb by the cursor's depth.
fn visit_identifier_leaves(
    root: Node<'_>,
    mut visit: impl FnMut(Node<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let nodes = root.descendant_count();
    let mut cursor = root.walk();
    for _ in 0..nodes {
        let node = cursor.node();
        if is_identifier_leaf(node) {
            visit(node)?;
        }
        if cursor.goto_first_child() {
            continue;
        }
        for _ in 0..=cursor.depth() {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return Ok(());
            }
        }
    }
    anyhow::bail!("the walk below an import node did not end within its {nodes} nodes")
}

/// Whether `node` is a named leaf whose kind is `identifier` or ends in
/// `_identifier` (`type_identifier`, `package_identifier`, ...).
fn is_identifier_leaf(node: Node<'_>) -> bool {
    node.is_named()
        && node.child_count() == 0
        && (node.kind() == "identifier" || node.kind().ends_with("_identifier"))
}

/// Whether an ancestor of `node` has kind `kind`.
fn inside(node: Node<'_>, kind: &str) -> bool {
    std::iter::successors(node.parent(), Node::parent).any(|ancestor| ancestor.kind() == kind)
}

/// The text of `node` in `source`.
pub(crate) fn text<'s>(node: Node<'_>, source: &'s str) -> anyhow::Result<&'s str> {
    source
        .get(node.start_byte()..node.end_byte())
        .ok_or_else(|| anyhow::anyhow!("node {:?} is outside the source", node.kind()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code — unwrap/expect/panic acceptable for test assertions
#[path = "roles_tests.rs"]
mod tests;
