//! The role of a hit: what a matching line says about the name it holds.
//!
//! A hit gets one [`Role`]. The rules read three things: the declaration rule
//! of `rskim-core` (the byte range of a declared name), the syntax tree (the
//! callee position of a call, the import node above an identifier) and the
//! classifier (comment and string ranges). One file is labelled once: one
//! bounded parse serves all three.
//!
//! # Rule order for one match
//!
//! 1. `def` when the match range equals the name range of a declaration.
//! 2. `call` when the identifier is in a callee position (see [`call_kinds`]).
//! 3. `comment` or `string` from the classifier field at the match start.
//! 4. `import` when an ancestor of the match is an import node.
//! 5. `ref` for any other code.
//!
//! A hit in a file with no grammar, and a hit in Markdown prose, is `text`.
//! The Markdown classifier marks prose as a `Comment` field, and
//! [`Labels::new`] maps that field to `Other`, because a Markdown file has no
//! comments. A hit in a data format outside a comment or a string is `text`;
//! a data format keeps its real comment and string roles.
//!
//! A hit with an identifier character before or after it, in an identifier
//! query, is `partial`; it is decided from the line and never needs a parse. A
//! file that could not be labelled gives `unlabelled`. A line takes the best
//! role among its matches, in the tier order of [`Role`].

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use rskim_core::{
    AstWalkConfig, AstWalkIter, DeclScan, Declaration, Language, Parser, declarations,
    enclosing_declaration, top_level_declarations,
};
use tree_sitter::{Node, Tree, TreeCursor};

use super::classifier::{classify_data_format, classify_tree};
use super::field::SearchField;
use super::scan::MAX_NAME_BYTES;

/// How many wrapper nodes (a scoped name, a member access) are climbed from an
/// identifier to a call node.
const MAX_CALLEE_HOPS: usize = 8;

/// How many ancestors are searched for an import node.
const MAX_IMPORT_HOPS: usize = 256;

// ============================================================================
// Roles
// ============================================================================

/// The role of a hit. The variants are in tier order: a lower tier is a better
/// role, and a line takes the lowest tier among its matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Role {
    /// A declared name.
    Def,
    /// An identifier in callee position.
    Call,
    /// Any other code.
    Ref,
    /// The file could not be labelled.
    Unlabelled,
    /// An identifier below an import node.
    Import,
    /// Inside a string literal.
    StringLit,
    /// Inside a comment.
    Comment,
    /// A file with no grammar, or prose and data outside a comment or string.
    Text,
    /// Part of a longer identifier.
    Partial,
}

impl Role {
    /// Every role, in tier order.
    pub(super) const ALL: [Role; 9] = [
        Role::Def,
        Role::Call,
        Role::Ref,
        Role::Unlabelled,
        Role::Import,
        Role::StringLit,
        Role::Comment,
        Role::Text,
        Role::Partial,
    ];

    /// The name of the role in the output.
    pub(super) fn key(self) -> &'static str {
        match self {
            Role::Def => "def",
            Role::Call => "call",
            Role::Ref => "ref",
            Role::Unlabelled => "unlabelled",
            Role::Import => "import",
            Role::StringLit => "string",
            Role::Comment => "comment",
            Role::Text => "text",
            Role::Partial => "partial",
        }
    }

    /// The tier of the role: `0` for `def` up to `8` for `partial`.
    pub(super) fn tier(self) -> u32 {
        self as u32
    }
}

/// How many matching lines had each role.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct RoleCounts([u32; Role::ALL.len()]);

impl RoleCounts {
    /// Count one more line with `role`.
    pub(super) fn add(&mut self, role: Role) {
        let slot = &mut self.0[role as usize];
        *slot = slot.saturating_add(1);
    }

    /// The count of one role.
    pub(super) fn get(&self, role: Role) -> u32 {
        self.0[role as usize]
    }

    /// The count over all roles.
    #[cfg(test)]
    pub(super) fn total(&self) -> u32 {
        self.0.iter().fold(0u32, |sum, n| sum.saturating_add(*n))
    }

    /// The best role with a non-zero count.
    pub(super) fn best(&self) -> Option<Role> {
        Role::ALL.into_iter().find(|r| self.get(*r) > 0)
    }
}

// ============================================================================
// Files that could not be labelled
// ============================================================================

/// Why a matched file has no labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(in crate::cmd) enum Unlabelled {
    /// The parse budget (files or bytes) was spent before this file.
    Budget,
    /// The file is above the per-file parse cap.
    ParseCap,
    /// The parser failed.
    ParseFailed,
    /// The file changed between the match read and the label read.
    Changed,
    /// The declaration walk stopped at a node or depth cap, so a name may be
    /// missing.
    WalkCap,
}

impl Unlabelled {
    /// The name of the reason in the output.
    pub(in crate::cmd) fn key(self) -> &'static str {
        match self {
            Unlabelled::Budget => "budget",
            Unlabelled::ParseCap => "parse_cap",
            Unlabelled::ParseFailed => "parse_failed",
            Unlabelled::Changed => "changed",
            Unlabelled::WalkCap => "walk_cap",
        }
    }
}

// ============================================================================
// Labels of one file
// ============================================================================

/// The declaration a line sits in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Holder {
    pub(super) name: String,
    /// 1-based first and last line of the declaration.
    pub(super) first_line: u32,
    pub(super) last_line: u32,
}

/// What the rules decided for one matching line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LineHit {
    pub(super) role: Role,
    /// Byte offset in the line of the match that gave the role.
    pub(super) column: usize,
    /// The enclosing declaration, `None` at the top level.
    pub(super) holder: Option<Holder>,
    /// For a `def`: the 1-based first and last line of the declaration.
    pub(super) def_lines: Option<(u32, u32)>,
}

/// The labels of one file, or the reason it has none.
pub(super) enum Labelling {
    Labelled(Labels),
    Unlabelled(Unlabelled),
}

/// A call shape that can support a same-file assignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::cmd) enum CallShape {
    Plain,
    OwnMember,
    Other,
}

impl CallShape {
    pub(super) const ALL: [Self; 3] = [Self::Plain, Self::OwnMember, Self::Other];

    /// One distinct bit per shape, independent of assignment rules.
    pub(super) fn bit(self) -> u8 {
        match self {
            Self::Plain => 1 << 0,
            Self::OwnMember => 1 << 1,
            Self::Other => 1 << 2,
        }
    }
}

/// The one callable declaration of the queried name.
pub(super) struct SingleDef<'a> {
    pub(super) name: &'a str,
    pub(super) line: u32,
    pub(super) is_method: bool,
}

/// Count and byte bounds for name evidence from one labelled file.
#[derive(Clone, Copy)]
pub(super) struct NameCap {
    pub(super) count: usize,
    pub(super) bytes: usize,
}

/// A distinct callee name and its first call line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CalledName {
    pub(super) name: String,
    pub(super) line: u32,
}

/// A callable declaration whose name holds a query word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WordDeclaration {
    pub(super) name: String,
    pub(super) line: u32,
    pub(super) first_line: u32,
    pub(super) end_line: u32,
}

/// Kept name evidence and exact counts at the cuts.
pub(super) struct NameScan<T> {
    pub(super) kept: Vec<T>,
    pub(super) dropped: u64,
    pub(super) long_names: u64,
}

impl<T> Default for NameScan<T> {
    fn default() -> Self {
        Self {
            kept: Vec::new(),
            dropped: 0,
            long_names: 0,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::cmd) struct CallSite {
    pub(in crate::cmd) name: Range<usize>,
    pub(in crate::cmd) line: u32,
    /// Zero-based byte offset in the line, as in search.
    pub(in crate::cmd) column: usize,
    pub(in crate::cmd) shape: CallShape,
    /// The macro namespace, not an ordinary call inside a macro's arguments.
    pub(in crate::cmd) is_macro: bool,
    pub(in crate::cmd) macro_argument: bool,
    pub(in crate::cmd) below_import: bool,
    /// Index in `CallSites::Complete::declarations`.
    pub(in crate::cmd) holder: Option<usize>,
}

pub(in crate::cmd) struct GraphDeclaration<'a> {
    pub(in crate::cmd) declaration: &'a Declaration,
    pub(in crate::cmd) callable: bool,
    pub(in crate::cmd) is_method: bool,
    holds_sites: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::cmd) enum UseRole {
    Ref,
    Import,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::cmd) struct UseSite {
    pub(in crate::cmd) name: Range<usize>,
    pub(in crate::cmd) line: u32,
    pub(in crate::cmd) column: usize,
    pub(in crate::cmd) role: UseRole,
    /// Index in `CallSites::Complete::declarations`.
    pub(in crate::cmd) holder: Option<usize>,
}

pub(in crate::cmd) enum CallSites<'a> {
    Complete {
        sites: Vec<CallSite>,
        uses: Vec<UseSite>,
        /// Raw use count if the file exceeded its cap. In this case `uses` is empty.
        capped_uses: Option<usize>,
        declarations: Vec<GraphDeclaration<'a>>,
        long_names: u64,
        /// Identifier occurrences under import nodes. The node cap bounds this map.
        import_names: HashMap<&'a str, u64>,
        /// Import identifiers above the name cap, separate from long callees.
        long_import_names: u64,
        /// The parser recovered a tree. Keep formed calls, but check for misses.
        syntax_error: bool,
    },
    /// The file exceeded its call-site cap. Do not use a partial result.
    CallCap,
    /// No complete graph walk is available. Do not treat the file as empty.
    WalkCap,
}

/// What the rules read from one labelled file.
pub(in crate::cmd) struct Labels {
    parts: Parts,
}

enum Parts {
    /// No grammar: every hit is `text`.
    Text,
    /// Markdown and the data formats: the classifier fields only.
    Fields(Vec<(Range<usize>, SearchField)>),
    /// A code file for graph: no search name index or classifier fields.
    Graph {
        lang: Language,
        tree: Tree,
        decls: Vec<Declaration>,
    },
    /// A code file: syntax tree, declarations and classifier fields.
    Code {
        lang: Language,
        tree: Tree,
        decls: Vec<Declaration>,
        /// `(start, end)` of each declared name, to its index in `decls`.
        names: HashMap<(usize, usize), usize>,
        fields: Vec<(Range<usize>, SearchField)>,
    },
}

pub(in crate::cmd) struct SeedDecls {
    pub(in crate::cmd) names: Vec<String>,
    pub(in crate::cmd) truncated: bool,
    pub(in crate::cmd) syntax_error: bool,
}

/// Use the parser's input guard before either graph declaration walk.
fn parse_graph(source: &str, lang: Language, ext: &str) -> Result<(Tree, DeclScan), Unlabelled> {
    let mut parser = Parser::new_for_extension(lang, ext).map_err(|_| Unlabelled::ParseFailed)?;
    let tree = parser.parse(source).map_err(|_| Unlabelled::ParseFailed)?;
    let scan = declarations(&tree, source, lang);
    Ok((tree, scan))
}

impl Labels {
    /// Return only top-level names and loss flags. Keep partial declarations.
    pub(in crate::cmd) fn seed_scan(
        source: &str,
        lang: Language,
        ext: &str,
    ) -> Result<SeedDecls, Unlabelled> {
        let (tree, scan) = parse_graph(source, lang, ext)?;
        let syntax_error = tree.root_node().has_error();
        drop(tree);
        Ok(SeedDecls {
            names: top_level_declarations(scan.decls)
                .map(|decl| decl.name)
                .collect(),
            truncated: scan.truncated,
            syntax_error,
        })
    }

    /// Parse and collect declarations without the search classifier or name index.
    pub(in crate::cmd) fn for_graph(
        source: &str,
        lang: Language,
        ext: &str,
    ) -> Result<Self, Unlabelled> {
        let (tree, scan) = parse_graph(source, lang, ext)?;
        if scan.truncated {
            return Err(Unlabelled::WalkCap);
        }
        Ok(Self {
            parts: Parts::Graph {
                lang,
                tree,
                decls: scan.decls,
            },
        })
    }

    /// Extract calls from the same source passed to `for_graph`.
    pub(in crate::cmd) fn call_sites<'a>(
        &'a self,
        source: &'a str,
        max_calls: usize,
        use_names: Option<&dyn Fn(&str) -> bool>,
        max_uses: usize,
    ) -> CallSites<'a> {
        let Parts::Graph { lang, tree, decls } = &self.parts else {
            return CallSites::WalkCap;
        };
        // Evaluate callable_kind and is_method once per declaration, before the cursor walk.
        let declarations = decls
            .iter()
            .map(|decl| GraphDeclaration {
                declaration: decl,
                callable: callable_kind(decl, *lang, tree),
                is_method: is_method(decl, *lang, tree),
                // With one declaration, the core holder rule tests eligibility in O(1).
                holds_sites: enclosing_declaration(
                    std::slice::from_ref(decl),
                    decl.byte_range.start,
                )
                .is_some(),
            })
            .collect();
        walk_call_sites(
            tree,
            source,
            *lang,
            declarations,
            max_calls,
            use_names,
            max_uses,
        )
    }

    /// Labels for a file with no grammar: every hit is `text`.
    pub(super) fn text() -> Self {
        Labels { parts: Parts::Text }
    }

    /// Parse and classify `source`.
    ///
    /// `ext` selects the grammar variant (`tsx`).
    ///
    /// The parse has no time bound, so the labels depend only on `source`.
    /// The caller bounds the work by size: the per-file parse cap and the
    /// parse budget of the query, and the walk caps below.
    ///
    /// # Errors
    ///
    /// The [`Unlabelled`] reason: the parser failed, or the declaration walk
    /// was cut by a node or depth cap (a name past the cap would be missing,
    /// so the file gets no labels at all).
    pub(super) fn new(source: &str, lang: Language, ext: &str) -> Result<Self, Unlabelled> {
        if let Some(fields) = classify_data_format(source, lang) {
            return Ok(Labels {
                parts: Parts::Fields(fields),
            });
        }
        let mut parser =
            Parser::new_for_extension(lang, ext).map_err(|_| Unlabelled::ParseFailed)?;
        let tree = parser.parse(source).map_err(|_| Unlabelled::ParseFailed)?;
        if lang == Language::Markdown {
            // The Markdown classifier marks prose as `Comment`. A Markdown
            // file has no comments, so its prose is `text`.
            let fields = classify_tree(&tree, source, lang)
                .into_iter()
                .map(|(range, field)| match field {
                    SearchField::Comment => (range, SearchField::Other),
                    other => (range, other),
                })
                .collect();
            return Ok(Labels {
                parts: Parts::Fields(fields),
            });
        }
        // The declaration walk is bounded by node and depth caps; a file past
        // them is refused before the classifier walks it.
        let scan = declarations(&tree, source, lang);
        if scan.truncated {
            return Err(Unlabelled::WalkCap);
        }
        let fields = classify_tree(&tree, source, lang);
        let mut names = HashMap::new();
        for (index, decl) in scan.decls.iter().enumerate() {
            names
                .entry((decl.name_bytes.start, decl.name_bytes.end))
                .or_insert(index);
        }
        Ok(Labels {
            parts: Parts::Code {
                lang,
                tree,
                decls: scan.decls,
                names,
                fields,
            },
        })
    }

    /// Read distinct callees in source order without another parse.
    ///
    /// The default walk is complete only because `Labels::new` refuses a capped
    /// declaration walk over this same tree. The distinct-name set borrows from
    /// the bounded source and includes dropped names, so repeats count once.
    /// Overlong names never enter that set; `long_names` counts their occurrences.
    pub(super) fn called_names(
        &self,
        source: &str,
        test: impl Fn(&str) -> bool,
        cap: NameCap,
    ) -> NameScan<CalledName> {
        let mut result = NameScan::default();
        let Parts::Code { tree, lang, .. } = &self.parts else {
            return result;
        };
        let walk_cap = AstWalkConfig::default();
        debug_assert!(
            tree.root_node().descendant_count() <= walk_cap.max_nodes as usize,
            "Labels::new refuses a capped declaration walk"
        );
        let mut seen = HashSet::new();
        for item in AstWalkIter::new(tree.walk(), walk_cap) {
            debug_assert!(
                item.depth.saturating_add(1) < walk_cap.max_depth || item.node.child_count() == 0,
                "Labels::new refuses a depth-capped declaration walk"
            );
            let node = item.node;
            // A scoped identifier wraps its name token. The walk visits both;
            // only the token supplies a name link and consumes the name quota.
            if !is_identifier(node)
                || node
                    .child_by_field_name("name")
                    .is_some_and(|child| passes_through(node, child))
            {
                continue;
            }
            let Some(name) = source.get(node.byte_range()) else {
                continue;
            };
            if !test(name) || !is_callee(node, *lang) {
                continue;
            }
            if name.len() > cap.bytes {
                result.long_names += 1;
            } else if seen.insert(name) {
                if result.kept.len() < cap.count {
                    result.kept.push(CalledName {
                        name: name.to_owned(),
                        line: row_to_line(node.start_position().row),
                    });
                } else {
                    result.dropped += 1;
                }
            }
        }
        result
    }

    /// Read callable declarations from the complete declaration scan.
    /// Byte and site cuts are separate; a long name consumes no site quota.
    pub(super) fn word_declarations(
        &self,
        test: impl Fn(&str) -> bool,
        cap: NameCap,
    ) -> NameScan<WordDeclaration> {
        let mut result = NameScan::default();
        let Parts::Code {
            tree, lang, decls, ..
        } = &self.parts
        else {
            return result;
        };
        for decl in decls {
            if !callable_kind(decl, *lang, tree) || !test(&decl.name) {
                continue;
            }
            if decl.name.len() > cap.bytes {
                result.long_names += 1;
            } else if result.kept.len() < cap.count {
                let Some(name_node) = node_at(tree, decl.name_bytes.start) else {
                    continue;
                };
                result.kept.push(WordDeclaration {
                    name: decl.name.clone(),
                    line: row_to_line(name_node.start_position().row),
                    first_line: row_to_line(decl.first_row),
                    end_line: row_to_line(decl.last_row),
                });
            } else {
                result.dropped += 1;
            }
        }
        result
    }

    /// Read the exact callee token at `start`. Only direct calls and one own
    /// receiver wrapper support assignment. Generic and macro calls stay Other.
    pub(super) fn call_shape<'a>(
        &self,
        source: &'a str,
        start: usize,
    ) -> (CallShape, Option<&'a str>) {
        let Parts::Code { lang, tree, .. } = &self.parts else {
            return (CallShape::Other, None);
        };
        let Some(node) = node_at(tree, start).filter(|n| is_identifier(*n) && is_callee(*n, *lang))
        else {
            return (CallShape::Other, None);
        };
        let name = source.get(node.byte_range());
        if !assignment_language(*lang) {
            return (CallShape::Other, name);
        }
        let mut current = node;
        for _ in 0..MAX_CALLEE_HOPS {
            let Some(parent) = current.parent() else {
                break;
            };
            if let Some((_, field)) = call_kinds(*lang)
                .iter()
                .find(|(kind, _)| *kind == parent.kind())
            {
                return (
                    decide_call_shape(parent, field, current, node, source, *lang),
                    name,
                );
            }
            // Exactly one member wrapper is eligible. In particular, a generic
            // function wrapper or a nested receiver cannot widen this rule.
            if current.id() != node.id() || !passes_through(parent, current) {
                break;
            }
            current = parent;
        }
        (CallShape::Other, name)
    }

    /// Count declarations from the verified parse, even if they share a line.
    pub(super) fn declaration_count(&self, is_name: impl Fn(&str) -> bool) -> u64 {
        match &self.parts {
            Parts::Code { decls, .. } => {
                decls.iter().filter(|decl| is_name(&decl.name)).count() as u64
            }
            Parts::Text | Parts::Fields(_) | Parts::Graph { .. } => 0,
        }
    }

    /// Require one declaration, not just one callable declaration or def line.
    /// A field or a second declaration on the same line still makes it ambiguous.
    pub(super) fn single_callable_def(
        &self,
        is_name: impl Fn(&str) -> bool,
    ) -> Option<SingleDef<'_>> {
        let Parts::Code {
            lang, tree, decls, ..
        } = &self.parts
        else {
            return None;
        };
        let matching = decls.iter().filter(|decl| is_name(&decl.name));
        let decl =
            unique_callable_declaration(*lang, matching, |decl| callable_kind(decl, *lang, tree))?;
        Some(SingleDef {
            name: &decl.name,
            line: row_to_line(node_at(tree, decl.name_bytes.start)?.start_position().row),
            is_method: is_method(decl, *lang, tree),
        })
    }

    /// The role of one match, as a byte range of the source, by the rule
    /// order of this module. `partial` is not decided here.
    pub(super) fn role(&self, range: &Range<usize>) -> Role {
        match &self.parts {
            Parts::Text | Parts::Graph { .. } => Role::Text,
            Parts::Fields(fields) => match field_at(fields, range.start) {
                SearchField::Comment => Role::Comment,
                SearchField::StringLiteral => Role::StringLit,
                _ => Role::Text,
            },
            Parts::Code {
                lang,
                tree,
                names,
                fields,
                ..
            } => {
                if names.contains_key(&(range.start, range.end)) {
                    return Role::Def;
                }
                let node = node_at(tree, range.start);
                if node.is_some_and(|n| is_identifier(n) && is_callee(n, *lang)) {
                    return Role::Call;
                }
                match field_at(fields, range.start) {
                    SearchField::Comment => Role::Comment,
                    SearchField::StringLiteral => Role::StringLit,
                    _ if node.is_some_and(|n| is_identifier(n) && below_import(n, *lang)) => {
                        Role::Import
                    }
                    _ => Role::Ref,
                }
            }
        }
    }

    /// The innermost function or container that holds `byte`.
    pub(super) fn holder(&self, byte: usize) -> Option<Holder> {
        let Parts::Code { decls, .. } = &self.parts else {
            return None;
        };
        let decl = enclosing_declaration(decls, byte)?;
        Some(Holder {
            name: decl.name.clone(),
            first_line: row_to_line(decl.first_row),
            last_line: row_to_line(decl.last_row),
        })
    }

    /// The 1-based first and last line of the declaration whose name is
    /// exactly `range`.
    pub(super) fn def_lines(&self, range: &Range<usize>) -> Option<(u32, u32)> {
        let Parts::Code { decls, names, .. } = &self.parts else {
            return None;
        };
        let decl = decls.get(*names.get(&(range.start, range.end))?)?;
        Some((row_to_line(decl.first_row), row_to_line(decl.last_row)))
    }
}

/// Select one callable declaration in an assignment language. Pass every
/// declaration of the name, including those that are not callable.
pub(in crate::cmd) fn unique_callable_declaration<T>(
    lang: Language,
    mut matching: impl Iterator<Item = T>,
    is_callable: impl FnOnce(&T) -> bool,
) -> Option<T> {
    if !assignment_language(lang) {
        return None;
    }
    let declaration = matching.next()?;
    if matching.next().is_some() || !is_callable(&declaration) {
        return None;
    }
    Some(declaration)
}

// BEGIN GRAPH CURSOR WALK
#[derive(Default)]
struct MacroTokens<'tree> {
    previous: Option<Node<'tree>>,
    before_previous: Option<&'static str>,
    pending_use: Option<UseSite>,
}

impl<'tree> MacroTokens<'tree> {
    fn advance(&mut self, node: Node<'tree>) -> Option<Node<'tree>> {
        let previous = self.previous.replace(node);
        let before_previous = self.before_previous.take();
        self.before_previous = previous.map(|token| token.kind());
        previous.filter(|token| {
            token.kind() == "identifier" && macro_argument_tokens(before_previous, node)
        })
    }
}

struct CallFrame<'tree> {
    import_depth: Option<usize>,
    macro_tokens: Option<MacroTokens<'tree>>,
}

struct UseRows<'a> {
    selected: Option<&'a dyn Fn(&str) -> bool>,
    definitions: HashSet<(usize, usize)>,
    limit: usize,
    count: usize,
    rows: Vec<UseSite>,
}

impl UseRows<'_> {
    fn is_definition(&self, node: Node<'_>) -> bool {
        self.definitions
            .contains(&(node.start_byte(), node.end_byte()))
    }

    fn selects(&self, node: Node<'_>, source: &str) -> bool {
        self.selected.is_some_and(|selected| {
            node.child_count() == 0
                && !node.is_missing()
                && is_identifier(node)
                && !self.is_definition(node)
                && source.get(node.byte_range()).is_some_and(|text| {
                    !text.is_empty() && text.len() <= MAX_NAME_BYTES && selected(text)
                })
        })
    }

    /// Count every raw site, but keep no rows after the first overflow.
    fn record(&mut self, site: Option<UseSite>) {
        let Some(site) = site else { return };
        self.count += 1;
        if self.count <= self.limit {
            self.rows.push(site);
        } else if self.count == self.limit + 1 {
            self.rows.clear();
        }
    }
}

struct PendingCall<'tree> {
    token: Node<'tree>,
    shape: CallShape,
    is_macro: bool,
}

fn walk_call_sites<'a>(
    tree: &Tree,
    source: &'a str,
    lang: Language,
    declarations: Vec<GraphDeclaration<'a>>,
    max_calls: usize,
    use_names: Option<&dyn Fn(&str) -> bool>,
    max_uses: usize,
) -> CallSites<'a> {
    let mut uses = UseRows {
        selected: use_names,
        definitions: use_names.map_or_else(HashSet::new, |_| {
            declarations
                .iter()
                .map(|decl| {
                    let name = &decl.declaration.name_bytes;
                    (name.start, name.end)
                })
                .collect()
        }),
        limit: max_uses,
        count: 0,
        rows: Vec::new(),
    };
    let cap = AstWalkConfig::default();
    let mut cursor = tree.walk();
    let mut frames: Vec<CallFrame<'_>> = Vec::with_capacity(cap.max_depth as usize);
    let mut pending = Vec::new();
    let mut holders = OpenDeclarations::default();
    let mut sites = Vec::new();
    let mut long_names = 0;
    let mut import_names = HashMap::new();
    let mut long_import_names = 0;
    let kinds = call_kinds(lang);
    let assign = assignment_language(lang);
    for _ in 0..cap.max_nodes {
        let node = cursor.node();
        let depth = frames.len();
        if depth >= cap.max_depth as usize {
            break;
        }
        let import_depth = if is_import_node(node, lang) {
            Some(depth)
        } else {
            frames.last().and_then(|frame| frame.import_depth)
        };
        let in_import = import_depth.is_some_and(|import| depth - import < MAX_IMPORT_HOPS);
        if in_import
            && is_identifier(node)
            && !node.is_missing()
            && let Some(text) = source
                .get(node.byte_range())
                .filter(|text| !text.is_empty())
        {
            if text.len() > MAX_NAME_BYTES {
                long_import_names += 1;
            } else {
                *import_names.entry(text).or_default() += 1;
            }
        }

        // A Rust token_tree stores a macro argument call as adjacent siblings.
        // When the cursor enters the argument list, the previous two tokens
        // identify the call without a second cursor or a reverse sibling scan.
        let macro_tokens = frames
            .last_mut()
            .and_then(|frame| frame.macro_tokens.as_mut());
        let macro_token = if let Some(tokens) = macro_tokens {
            let call = tokens.advance(node);
            let previous_use = tokens.pending_use.take();
            if call.is_none() {
                uses.record(previous_use);
            }
            call
        } else {
            None
        };
        let macro_call = macro_token.map(|token| PendingCall {
            token,
            shape: CallShape::Other,
            is_macro: false,
        });
        // Resolve the call now, but emit it when the cursor visits the token.
        // A call in the receiver may occur before this call's callee.
        if let Some((_, field)) = kinds.iter().find(|(kind, _)| *kind == node.kind())
            && let Some(call) = pending_call(node, field, source, lang, assign)
        {
            pending.push(call);
        }
        let tree_call = if pending.last().is_some_and(|call| call.token == node) {
            pending.pop()
        } else {
            None
        };
        let has_tree_call = tree_call.is_some();
        for (call, macro_argument) in [(macro_call, true), (tree_call, false)] {
            let Some(call) = call else { continue };
            if uses.is_definition(call.token) {
                continue;
            }
            let name = call.token.byte_range();
            let Some(text) = source.get(name.clone()).filter(|text| !text.is_empty()) else {
                continue;
            };
            if text.len() > MAX_NAME_BYTES {
                long_names += 1;
                continue;
            }
            if sites.len() == max_calls {
                return CallSites::CallCap;
            }
            let point = call.token.start_position();
            sites.push(CallSite {
                holder: holders.at(&declarations, name.start),
                name,
                line: row_to_line(point.row),
                column: point.column,
                shape: call.shape,
                is_macro: call.is_macro,
                macro_argument,
                below_import: in_import,
            });
        }
        if !has_tree_call && uses.selects(node, source) {
            let name = node.byte_range();
            let point = node.start_position();
            let site = UseSite {
                holder: holders.at(&declarations, name.start),
                name,
                line: row_to_line(point.row),
                column: point.column,
                role: if in_import {
                    UseRole::Import
                } else {
                    UseRole::Ref
                },
            };
            if let Some(tokens) = frames
                .last_mut()
                .and_then(|frame| frame.macro_tokens.as_mut())
            {
                tokens.pending_use = Some(site);
            } else {
                uses.record(Some(site));
            }
        }
        let frame = CallFrame {
            import_depth,
            macro_tokens: (lang == Language::Rust && node.kind() == "token_tree")
                .then(MacroTokens::default),
        };
        if !advance_call_cursor(&mut cursor, &mut frames, frame, &mut uses) {
            return CallSites::Complete {
                sites,
                capped_uses: (uses.count > uses.limit).then_some(uses.count),
                uses: uses.rows,
                declarations,
                long_names,
                import_names,
                long_import_names,
                syntax_error: tree.root_node().has_error(),
            };
        }
    }
    // A complete declaration scan must have admitted this same bounded tree.
    CallSites::WalkCap
}

fn advance_call_cursor<'tree>(
    cursor: &mut TreeCursor<'tree>,
    frames: &mut Vec<CallFrame<'tree>>,
    frame: CallFrame<'tree>,
    uses: &mut UseRows<'_>,
) -> bool {
    if cursor.goto_first_child() {
        frames.push(frame);
        return true;
    }
    for _ in 0..=frames.len() {
        if cursor.goto_next_sibling() {
            return true;
        }
        if !cursor.goto_parent() {
            return false;
        }
        uses.record(
            frames
                .pop()
                .and_then(|frame| frame.macro_tokens)
                .and_then(|tokens| tokens.pending_use),
        );
    }
    false
}

fn pending_call<'tree>(
    call: Node<'tree>,
    field: &str,
    source: &str,
    lang: Language,
    assign: bool,
) -> Option<PendingCall<'tree>> {
    let candidate = call
        .child_by_field_name(field)
        .or_else(|| call.named_child(0))?;
    let mut token = candidate;
    // One hop is from the call to the candidate. Each later hop crosses one wrapper.
    for hop in 1..=MAX_CALLEE_HOPS {
        let child = (0..token.named_child_count())
            .filter_map(|index| token.named_child(index))
            .find(|child| passes_through(token, *child));
        if let Some(child) = child {
            token = child;
            continue;
        }
        // These wrappers end in "identifier", but neither leaf is a callee
        // under the search rules. Do not store the whole path as a graph name.
        if !is_identifier(token)
            || token.is_missing()
            || matches!(
                (lang, token.kind()),
                (Language::Cpp, "qualified_identifier")
                    | (Language::Java, "scoped_type_identifier")
            )
        {
            return None;
        }
        let shape = if assign && hop <= 2 {
            decide_call_shape(call, field, candidate, token, source, lang)
        } else {
            CallShape::Other
        };
        return Some(PendingCall {
            token,
            shape,
            is_macro: call.kind() == "macro_invocation",
        });
    }
    None
}

#[derive(Default)]
struct OpenDeclarations {
    next: usize,
    open: Vec<usize>,
}

impl OpenDeclarations {
    /// Each declaration enters and leaves the stack at most once. Source
    /// order places the innermost eligible declaration last, even at ties.
    fn at(&mut self, declarations: &[GraphDeclaration<'_>], byte: usize) -> Option<usize> {
        for _ in 0..self.open.len() {
            let index = *self.open.last()?;
            if declarations[index].declaration.byte_range.end > byte {
                break;
            }
            self.open.pop();
        }
        for (index, decl) in declarations.iter().enumerate().skip(self.next) {
            let range = &decl.declaration.byte_range;
            if range.start > byte {
                break;
            }
            self.next = index + 1;
            if decl.holds_sites && range.end > byte {
                self.open.push(index);
            }
        }
        self.open.last().copied()
    }
}
// END GRAPH CURSOR WALK

fn row_to_line(row: usize) -> u32 {
    u32::try_from(row.saturating_add(1)).unwrap_or(u32::MAX)
}

impl Labelling {
    /// Decide the role of one matching line.
    ///
    /// `line_start` is the byte offset of `line` in the file. `matches` are
    /// the byte ranges of the matches in `line`. With `identifier_query`, a
    /// match with an identifier character right before or after it is
    /// `partial`. Returns `None` when `matches` is empty.
    pub(super) fn classify_line(
        &self,
        line: &str,
        line_start: usize,
        matches: impl IntoIterator<Item = Range<usize>>,
        identifier_query: bool,
    ) -> Option<LineHit> {
        let mut best: Option<(Role, Range<usize>)> = None;
        for range in matches {
            let role = if identifier_query && is_partial(line, &range) {
                Role::Partial
            } else {
                match self {
                    Labelling::Labelled(labels) => {
                        labels.role(&(line_start + range.start..line_start + range.end))
                    }
                    Labelling::Unlabelled(_) => Role::Unlabelled,
                }
            };
            if best.as_ref().is_none_or(|(b, _)| role < *b) {
                best = Some((role, range));
            }
        }
        let (role, range) = best?;
        let absolute = line_start + range.start..line_start + range.end;
        let (holder, def_lines) = match self {
            Labelling::Labelled(labels) if role != Role::Partial => (
                labels.holder(absolute.start),
                (role == Role::Def)
                    .then(|| labels.def_lines(&absolute))
                    .flatten(),
            ),
            _ => (None, None),
        };
        Some(LineHit {
            role,
            column: range.start,
            holder,
            def_lines,
        })
    }
}

/// Whether the match has an identifier character right before or after it.
pub(super) fn is_partial(line: &str, range: &Range<usize>) -> bool {
    line[..range.start]
        .chars()
        .next_back()
        .is_some_and(is_identifier_char)
        || line[range.end..]
            .chars()
            .next()
            .is_some_and(is_identifier_char)
}

/// A character that can continue an identifier.
pub(super) fn is_identifier_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

// ============================================================================
// Tree rules
// ============================================================================

/// The classifier field at `byte`. The ranges are sorted and contiguous, so a
/// byte outside them (an empty source) has no field.
fn field_at(fields: &[(Range<usize>, SearchField)], byte: usize) -> SearchField {
    let index = fields.partition_point(|(range, _)| range.end <= byte);
    match fields.get(index) {
        Some((range, field)) if range.start <= byte => *field,
        _ => SearchField::Other,
    }
}

/// The leaf node that holds the byte `start`.
fn node_at(tree: &Tree, start: usize) -> Option<Node<'_>> {
    let root = tree.root_node();
    root.descendant_for_byte_range(
        start,
        start.saturating_add(1).min(root.end_byte()).max(start),
    )
}

/// Whether `node` is a name token.
fn is_identifier(node: Node<'_>) -> bool {
    let kind = node.kind();
    kind.ends_with("identifier")
        || matches!(
            kind,
            "variable_name" | "attribute_name" | "constant" | "word"
        )
}

/// The call node kinds of a language, each with the field that holds the
/// callee. A call node without such a field takes its first named child.
fn call_kinds(lang: Language) -> &'static [(&'static str, &'static str)] {
    match lang {
        Language::Rust => &[
            ("call_expression", "function"),
            ("macro_invocation", "macro"),
        ],
        Language::Python => &[("call", "function")],
        Language::Ruby => &[("call", "method")],
        Language::TypeScript | Language::JavaScript => &[
            ("call_expression", "function"),
            ("new_expression", "constructor"),
        ],
        Language::Go | Language::C | Language::Kotlin | Language::Swift => {
            &[("call_expression", "function")]
        }
        Language::Cpp => &[("call_expression", "function"), ("new_expression", "type")],
        Language::Java => &[
            ("method_invocation", "name"),
            ("object_creation_expression", "type"),
        ],
        Language::CSharp => &[
            ("invocation_expression", "function"),
            ("object_creation_expression", "type"),
        ],
        Language::Bash => &[("command", "name")],
        Language::Markdown | Language::Json | Language::Yaml | Language::Toml | Language::Sql => {
            &[]
        }
    }
}

/// Whether the extension-selected language has call syntax for graph.
pub(in crate::cmd) fn has_call_grammar(lang: Language) -> bool {
    !call_kinds(lang).is_empty()
}

/// Whether the identifier `node` names the callee of a call.
///
/// The name passes up through the wrappers of [`passes_through`] (a scoped
/// path, a member access): the receiver of a member access is not the callee.
///
/// In Rust, tree-sitter parses a macro argument as a flat `token_tree`, with
/// no `call_expression`. There an identifier is a callee when the next token
/// is a parenthesised `token_tree` and the token before it is not a definition
/// keyword (see [`is_macro_argument_callee`]).
fn is_callee(node: Node<'_>, lang: Language) -> bool {
    if lang == Language::Rust && is_macro_argument_callee(node) {
        return true;
    }
    let calls = call_kinds(lang);
    let mut current = node;
    for _ in 0..MAX_CALLEE_HOPS {
        let Some(parent) = current.parent() else {
            return false;
        };
        if let Some((_, field)) = calls.iter().find(|(kind, _)| *kind == parent.kind()) {
            let callee = parent
                .child_by_field_name(field)
                .or_else(|| parent.named_child(0));
            return callee.is_some_and(|c| c.id() == current.id());
        }
        if !passes_through(parent, current) {
            return false;
        }
        current = parent;
    }
    false
}

/// Whether the identifier `node` is a call inside a Rust macro argument.
///
/// The rule is by token shape: the parent is a `token_tree`, the next sibling
/// token is a `token_tree` that opens with `(`, and the previous sibling token
/// is not a definition keyword. So `f(x)`, `a::f(x)` and `x.f(y)` are calls.
/// A `name!(..)` is not matched, because `!` follows the name. The limit: the
/// rule reads tokens, not syntax, so token soup inside a `macro_rules!` body
/// (a pattern or a template that only looks like a call) can also match.
fn is_macro_argument_callee(node: Node<'_>) -> bool {
    if node.kind() != "identifier" || node.parent().is_none_or(|p| p.kind() != "token_tree") {
        return false;
    }
    node.next_sibling().is_some_and(|next| {
        macro_argument_tokens(node.prev_sibling().map(|prev| prev.kind()), next)
    })
}

fn macro_argument_tokens(before: Option<&str>, after: Node<'_>) -> bool {
    const DEFINITION_KEYWORDS: [&str; 6] = ["fn", "struct", "enum", "union", "trait", "type"];
    after.kind() == "token_tree"
        && after.child(0).is_some_and(|open| open.kind() == "(")
        && !before.is_some_and(|kind| DEFINITION_KEYWORDS.contains(&kind))
}

/// Whether `child` is the part of `wrapper` that names the thing: the part a
/// call passes through to its name.
fn passes_through(wrapper: Node<'_>, child: Node<'_>) -> bool {
    let is_field = |field: &str| {
        wrapper
            .child_by_field_name(field)
            .is_some_and(|c| c.id() == child.id())
    };
    match wrapper.kind() {
        "scoped_identifier" | "member_access_expression" => is_field("name"),
        "field_expression" | "selector_expression" => is_field("field"),
        "member_expression" => is_field("property"),
        "generic_function" => is_field("function"),
        "attribute" => is_field("attribute"),
        "command_name" | "navigation_suffix" => true,
        "navigation_expression" => wrapper
            .named_child(wrapper.named_child_count().saturating_sub(1))
            .is_some_and(|last| last.id() == child.id()),
        _ => false,
    }
}

/// Assignment is deliberately narrower than the role classifier.
fn assignment_language(lang: Language) -> bool {
    matches!(
        lang,
        Language::Rust
            | Language::TypeScript
            | Language::JavaScript
            | Language::Python
            | Language::Go
    )
}

// BEGIN SHARED CALL SHAPE
/// Decide assignment from the call and its direct callee candidate. The
/// candidate is either the name token itself or its one eligible wrapper.
fn decide_call_shape(
    call: Node<'_>,
    field: &str,
    candidate: Node<'_>,
    token: Node<'_>,
    source: &str,
    lang: Language,
) -> CallShape {
    // The pinned Rust, Go, Python, JS, TS and TSX schemas require exactly
    // one callee field. The malformed-call probes found no first-child
    // fallback. Keep this check so a recovered fallback cannot get an assignment.
    if matches!(call.kind(), "macro_invocation" | "new_expression")
        || call.child_by_field_name("type_arguments").is_some()
        || call
            .child_by_field_name(field)
            .is_none_or(|callee| callee.id() != candidate.id())
    {
        return CallShape::Other;
    }
    if candidate.id() == token.id() {
        CallShape::Plain
    } else if own_receiver(candidate, source, lang) {
        CallShape::OwnMember
    } else {
        CallShape::Other
    }
}

fn own_receiver(wrapper: Node<'_>, source: &str, lang: Language) -> bool {
    let (field, expected) = match (lang, wrapper.kind()) {
        (Language::Rust, "field_expression") => ("value", "self"),
        (Language::Rust, "scoped_identifier") => ("path", "Self"),
        (Language::TypeScript | Language::JavaScript, "member_expression") => ("object", "this"),
        (Language::Python, "attribute") => ("object", "self"),
        _ => return false,
    };
    wrapper
        .child_by_field_name(field)
        .and_then(|n| source.get(n.byte_range()))
        == Some(expected)
}
// END SHARED CALL SHAPE

fn declaration_node<'a>(decl: &Declaration, tree: &'a Tree) -> Option<Node<'a>> {
    tree.root_node()
        .descendant_for_byte_range(decl.byte_range.start, decl.byte_range.end)
}

/// Callable subset of the declaration-kind tables in rskim-core/src/decl.rs.
/// A variable declaration counts only when its value is a function expression.
fn callable_kind(decl: &Declaration, lang: Language, tree: &Tree) -> bool {
    match lang {
        Language::Rust => matches!(decl.kind, "function_item" | "function_signature_item"),
        Language::TypeScript | Language::JavaScript => match decl.kind {
            "function_declaration"
            | "generator_function_declaration"
            | "function_signature"
            | "method_definition" => true,
            "variable_declarator" => declaration_node(decl, tree)
                .and_then(|n| n.child_by_field_name("value"))
                .is_some_and(|n| {
                    matches!(
                        n.kind(),
                        "arrow_function" | "function_expression" | "generator_function"
                    )
                }),
            _ => false,
        },
        Language::Python => decl.kind == "function_definition",
        Language::Go => matches!(decl.kind, "function_declaration" | "method_declaration"),
        _ => decl.kind.contains("function") || decl.kind.contains("method"),
    }
}

/// Method subset of the declaration-kind tables in rskim-core/src/decl.rs.
/// Rust modules are containers too, so the immediate impl/trait parent decides.
fn is_method(decl: &Declaration, lang: Language, tree: &Tree) -> bool {
    match lang {
        Language::Rust => declaration_node(decl, tree)
            .and_then(|n| n.parent())
            .filter(|n| n.kind() == "declaration_list")
            .and_then(|n| n.parent())
            .is_some_and(|n| matches!(n.kind(), "impl_item" | "trait_item")),
        Language::TypeScript | Language::JavaScript => decl.kind == "method_definition",
        Language::Python => decl.container.is_some(),
        Language::Go => decl.kind == "method_declaration",
        _ => false,
    }
}

/// Whether an ancestor of `node` (or `node`) is an import node of `lang`.
fn below_import(node: Node<'_>, lang: Language) -> bool {
    std::iter::successors(Some(node), |n| n.parent())
        .take(MAX_IMPORT_HOPS)
        .any(|n| is_import_node(n, lang))
}

fn is_import_node(node: Node<'_>, lang: Language) -> bool {
    let kind = node.kind();
    match lang {
        Language::Rust => kind == "use_declaration",
        Language::Python => matches!(
            kind,
            "import_statement" | "import_from_statement" | "future_import_statement"
        ),
        Language::TypeScript | Language::JavaScript => {
            kind == "import_statement"
                || (kind == "export_statement" && node.child_by_field_name("source").is_some())
        }
        Language::Go | Language::Java => kind == "import_declaration",
        Language::CSharp => kind == "using_directive",
        Language::C
        | Language::Cpp
        | Language::Ruby
        | Language::Kotlin
        | Language::Swift
        | Language::Bash
        | Language::Sql
        | Language::Markdown
        | Language::Json
        | Language::Yaml
        | Language::Toml => false,
    }
}

// ============================================================================
// The declaration keyword
// ============================================================================

/// The words that start a declaration in `lang`. A matched line that holds one
/// of them before the match is a likely definition, and its file is parsed
/// first.
pub(super) fn declaration_keywords(lang: Language) -> &'static [&'static str] {
    match lang {
        Language::Rust => &[
            "fn",
            "struct",
            "enum",
            "trait",
            "type",
            "const",
            "static",
            "mod",
            "union",
            "macro_rules",
        ],
        Language::TypeScript | Language::JavaScript => &[
            "function",
            "class",
            "interface",
            "type",
            "enum",
            "const",
            "let",
            "var",
        ],
        Language::Python => &["def", "class"],
        Language::Go => &["func", "type", "const", "var"],
        Language::Java | Language::CSharp | Language::Kotlin | Language::Swift => &[
            "class",
            "interface",
            "enum",
            "struct",
            "record",
            "fun",
            "func",
        ],
        Language::Ruby => &["def", "class", "module"],
        Language::C | Language::Cpp => &["struct", "enum", "class", "typedef"],
        Language::Markdown
        | Language::Json
        | Language::Yaml
        | Language::Toml
        | Language::Sql
        | Language::Bash => &[],
    }
}

/// Whether the text before a match holds one of `keywords` as a whole word.
pub(super) fn has_declaration_keyword(before: &str, keywords: &[&str]) -> bool {
    !keywords.is_empty()
        && before
            .split(|c: char| !is_identifier_char(c))
            .any(|word| keywords.contains(&word))
}

#[cfg(test)]
#[path = "roles_tests.rs"]
mod tests;
