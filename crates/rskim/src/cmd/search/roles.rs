//! The role of a hit: what a matching line says about the name it holds.
//!
//! A hit gets one [`Role`]. The rules read three things: the declaration rule
//! of `rskim-core` (the byte range of a declared name), the syntax tree (the
//! callee position of a call, the import node above an identifier) and the
//! classifier (comment and string ranges). All three use the same tree.
//! A Rust item parse also keeps the original tokens of each erased macro call.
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

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, OnceLock};

use rskim_core::{
    AstWalkConfig, AstWalkIter, Declaration, Language, MacroItemParse, MarkdownSectionEnd, Parser,
    declarations, enclosing_declaration, is_function_variable, markdown_search_sections,
    parse_macro_items, scan_top_level_declarations,
};
use tree_sitter::{Node, Point, Tree, TreeCursor};

use crate::output::counted_form;

use super::classifier::{classify_data_format, classify_tree};
use super::doc_comment::{CommentMatch, CommentedFunction, word_mask, word_masks};
use super::field::SearchField;
use super::matcher::name_tokens;
use super::scan::{MAX_NAME_BYTES, clip_line};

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
    /// The file matches only by the counted word rule, and the parse reserve of
    /// such files was spent before it.
    CountedBudget,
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
            Unlabelled::CountedBudget => "counted_budget",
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

/// The declaration or Markdown section a line sits in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Holder {
    pub(super) name: String,
    /// 1-based first and last line of the holder.
    pub(super) first_line: u32,
    pub(super) last_line: u32,
    /// Last line of the Markdown heading, not of its section. `None` for code.
    pub(super) heading_last_line: Option<u32>,
}

impl Holder {
    fn with_last_row(decl: &Declaration, last_row: usize, heading_last_row: Option<usize>) -> Self {
        Self {
            name: decl.name.clone(),
            first_line: row_to_line(decl.first_row),
            last_line: row_to_line(last_row),
            heading_last_line: heading_last_row.map(row_to_line),
        }
    }
}

/// What the rules decided for one matching line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LineHit {
    pub(super) role: Role,
    /// Byte offset in the line of the match that gave the role.
    pub(super) column: usize,
    /// The enclosing declaration or Markdown section, `None` at the top level.
    pub(super) holder: Option<Holder>,
    /// For a `def`: the 1-based first and last line of the declaration.
    pub(super) def_lines: Option<(u32, u32)>,
    /// Whether the definition has a block scope.
    pub(super) def_scoped: bool,
    pub(super) def_macro: Option<Arc<str>>,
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
    pub(super) scope: Option<&'a Range<usize>>,
}

/// The word view points to at most this many definitions of one file.
const MAX_SHOWN_PLACES: usize = 2;

/// A definition with more lines gives no body words to the added place: a long
/// body holds most query words by chance.
const MAX_BODY_WORD_LINES: usize = 200;

/// The definitions that the word view points to in one file, each one time.
/// The two winners can be the same definition: that is one place. A match line
/// that shows a name, and so hides its pointer, does not change the count.
pub(super) fn shown_places<'a>(
    best_declaration: Option<&'a BestDeclaration>,
    best_name: Option<&'a BestDeclaration>,
) -> impl Iterator<Item = &'a BestDeclaration> {
    let second = best_name.filter(|name| {
        best_declaration.is_none_or(|first| {
            (&first.range, &first.site, first.name_column)
                != (&name.range, &name.site, name.name_column)
        })
    });
    best_declaration.into_iter().chain(second)
}

/// Whether one byte range is around or inside the other.
fn nests(a: &Range<usize>, b: &Range<usize>) -> bool {
    (a.start <= b.start && b.end <= a.end) || (b.start <= a.start && a.end <= b.end)
}

fn takes_body_words(decl: &Declaration) -> bool {
    decl.last_row.saturating_sub(decl.first_row) < MAX_BODY_WORD_LINES
}

#[cfg(test)]
thread_local! {
    pub(super) static BODY_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static ROLE_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The definitions that can be the added place or the extra place of one file,
/// and the body words found for them. The line pass supplies the words, so this
/// needs no second read and no second walk.
pub(super) struct AddedSearch<'s, 'a> {
    scored: &'s WordDefinitions<'a>,
    tree: &'a Tree,
    rivals: Vec<&'s Rival<'a>>,
    /// Fewer than two places show, so there is room for the added place.
    added_open: bool,
    /// The byte ranges that can take a body word: sorted and disjoint.
    spans: Vec<Range<usize>>,
    /// The counted words, as bits of `distinct_words`.
    counted: u16,
    /// For each distinct word, the file byte offsets of its whole-word hits.
    hits: Vec<Vec<usize>>,
}

impl<'a> AddedSearch<'_, 'a> {
    /// Keep the whole-word hits of one line. A word is a whole name token, as in
    /// a name or a comment. Give the lines in file order.
    pub(super) fn note_line(&mut self, line_start: usize, line: &str) {
        let next = self.spans.partition_point(|span| span.end <= line_start);
        if self
            .spans
            .get(next)
            .is_none_or(|span| span.start >= line_start + line.len())
        {
            return;
        }
        for token in name_tokens(line) {
            // A token is a slice of `line`.
            let at = line_start + (token.as_ptr() as usize - line.as_ptr() as usize);
            for (index, (word, hits)) in self
                .scored
                .distinct_words
                .iter()
                .zip(&mut self.hits)
                .enumerate()
            {
                if self.counted & (1 << index) != 0 && token.eq_ignore_ascii_case(word) {
                    hits.push(at);
                }
            }
        }
    }

    /// The counted words of `rival` in its name, comment and body. Each word
    /// that the name and comment lack costs one lookup.
    fn all_words(&self, rival: &Rival<'_>) -> u16 {
        let decl = rival.declaration;
        let mut all = rival.name_mask | rival.comment_mask;
        if !takes_body_words(decl) {
            return all;
        }
        for (index, hits) in self.hits.iter().enumerate() {
            let bit = 1 << index;
            if self.counted & bit == 0 || all & bit != 0 {
                continue;
            }
            #[cfg(test)]
            BODY_LOOKUPS.with(|lookups| lookups.set(lookups.get() + 1));
            let from = hits.partition_point(|&at| at < decl.byte_range.start);
            if hits.get(from).is_some_and(|&at| at < decl.byte_range.end) {
                all |= bit;
            }
        }
        all
    }

    /// Choose both places. Each takes a definition with at least two counted
    /// words in name, comment and body. Most words in all three win, then in
    /// name and comment, then in the name, then the shorter definition, then
    /// the first one. The added place also needs a counted word in its name.
    /// The extra place is not around or inside the added place.
    pub(super) fn choose(self) -> ChosenPlaces {
        // The words of each rival are found one time, for both places.
        let found: Vec<_> = self
            .rivals
            .iter()
            .filter_map(|&rival| {
                let decl = rival.declaration;
                let all = self.all_words(rival).count_ones();
                let order = (
                    Reverse(all),
                    Reverse((rival.name_mask | rival.comment_mask).count_ones()),
                    Reverse(rival.name_mask.count_ones()),
                    decl.byte_range.len(),
                    decl.name_bytes.start,
                );
                (all >= 2).then_some((order, rival))
            })
            .collect();
        let added = found
            .iter()
            .filter(|(_, rival)| self.added_open && rival.name_mask != 0)
            .min_by_key(|&&(order, _)| order)
            .map(|&(_, rival)| rival);
        let extra = found
            .iter()
            .filter(|(_, rival)| {
                added.is_none_or(|added| {
                    !nests(&added.declaration.byte_range, &rival.declaration.byte_range)
                })
            })
            .min_by_key(|&&(order, _)| order)
            .map(|&(_, rival)| rival);
        let site = |rival: Option<&Rival<'a>>| {
            rival.and_then(|rival| self.scored.code_site(self.tree, &rival.definition(), true))
        };
        ChosenPlaces {
            added: site(added),
            extra: site(extra),
        }
    }
}

/// The places that one search chooses for a file.
#[derive(Default)]
pub(super) struct ChosenPlaces {
    /// A definition with a counted word in its name. None if two places show.
    pub(super) added: Option<BestDeclaration>,
    /// A definition that needs no word in its name.
    pub(super) extra: Option<BestDeclaration>,
}

/// A scoped declaration can only mark a call inside its block.
pub(crate) fn scope_holds(scope: Option<&Range<usize>>, byte: usize) -> bool {
    scope.is_none_or(|range| range.contains(&byte))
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

/// A declaration that the word view can point to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WordDeclaration {
    pub(super) name: String,
    pub(super) line: u32,
    pub(super) first_line: u32,
    pub(super) end_line: u32,
}

/// The declaration or heading with the best match in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BestDeclaration {
    pub(super) site: WordDeclaration,
    pub(super) is_heading: bool,
    /// The winner's comment evidence that its name does not supply.
    pub(super) doc_words: Vec<String>,
    pub(super) doc_limited: bool,
    /// Zero-based byte offset of the name on its line.
    pub(super) name_column: usize,
    /// The bytes of the whole declaration or heading.
    pub(super) range: Range<usize>,
}

#[derive(Default)]
pub(super) struct WordDefinitions<'a> {
    source: Option<WordViewSource<'a>>,
    pub(super) matches: Vec<WordDefinition<'a>>,
    /// Each definition with a name within the cap, for the added place and the
    /// extra place. They stay apart from `matches`, which also supplies the
    /// bodies of `--def`.
    rivals: Vec<Rival<'a>>,
    pub(super) distinct_words: Vec<&'a str>,
    pub(super) long_names: u64,
    pub(super) rank_name_words: usize,
    pub(super) counted_words: usize,
}

enum WordViewSource<'a> {
    Code(&'a Tree, &'a MacroLookup),
    Heading(&'a Declaration),
}

pub(super) struct WordDefinition<'a> {
    pub(super) declaration: Cow<'a, Declaration>,
    name_mask: u16,
    comment_mask: u16,
    pub(super) doc_limited: bool,
}

/// A definition that the added place or the extra place can take. It is small,
/// because a file keeps one for each of its definitions.
struct Rival<'a> {
    declaration: &'a Declaration,
    name_mask: u16,
    comment_mask: u16,
    doc_limited: bool,
}

impl<'a> Rival<'a> {
    fn definition(&self) -> WordDefinition<'a> {
        WordDefinition {
            declaration: Cow::Borrowed(self.declaration),
            name_mask: self.name_mask,
            comment_mask: self.comment_mask,
            doc_limited: self.doc_limited,
        }
    }
}

impl<'a> WordDefinition<'a> {
    /// A whole-identifier match has one name word and no comment evidence.
    pub(super) fn exact(declaration: &'a Declaration) -> Self {
        Self {
            declaration: Cow::Borrowed(declaration),
            name_mask: 1,
            comment_mask: 0,
            doc_limited: false,
        }
    }

    /// Total distinct words first, then words in the name alone.
    pub(super) fn score(&self) -> (usize, usize) {
        (
            (self.name_mask | self.comment_mask).count_ones() as usize,
            self.name_mask.count_ones() as usize,
        )
    }

    pub(super) fn adds_comment_words(&self) -> bool {
        self.comment_mask & !self.name_mask != 0
    }

    pub(super) fn is_name_match(&self) -> bool {
        matches!(self.declaration, Cow::Borrowed(_)) && self.name_mask.count_ones() >= 2
    }

    /// Keep the first query spelling of each word supplied only by the comment.
    pub(super) fn doc_words(&self, distinct_words: &[&str]) -> Vec<String> {
        let mask = self.comment_mask & !self.name_mask;
        if mask == 0 {
            return Vec::new();
        }
        distinct_words
            .iter()
            .enumerate()
            .filter(|(index, _)| mask & (1 << index) != 0)
            .map(|(_, &word)| word.to_owned())
            .collect()
    }
}

impl<'a> WordDefinitions<'a> {
    fn collect_code_matches(
        &mut self,
        decls: &'a [Declaration],
        comments: &[CommentMatch],
        counted: u16,
        max_name_bytes: usize,
    ) {
        for (index, decl) in decls.iter().enumerate() {
            if !word_definition_kind(decl) {
                continue;
            }
            if decl.name.len() > max_name_bytes {
                self.long_names += 1;
                continue;
            }
            if self.distinct_words.len() < 2 {
                continue;
            }
            let name_mask = word_mask(&self.distinct_words, &decl.name);
            let name_words = name_mask.count_ones() as usize;
            if name_words >= 2 {
                self.rank_name_words = self.rank_name_words.max(name_words);
            }
            let comment = comments.get(index).copied().unwrap_or_default();
            let candidate = WordDefinition {
                declaration: Cow::Borrowed(decl),
                name_mask: name_mask & counted,
                comment_mask: comment.mask & counted,
                doc_limited: comment.limited,
            };
            self.rivals.push(Rival {
                declaration: decl,
                name_mask: candidate.name_mask,
                comment_mask: candidate.comment_mask,
                doc_limited: candidate.doc_limited,
            });
            if candidate.score().0 >= 2 {
                self.matches.push(candidate);
            }
        }
    }

    /// C declarators supplement only the comment answer, not the file rank or name view.
    fn add_commented_function(
        &mut self,
        source: &str,
        function: CommentedFunction<'_>,
        counted: u16,
        max_name_bytes: usize,
    ) {
        let name_bytes = function.name.byte_range();
        let Some(name) = source.get(name_bytes.clone()) else {
            return;
        };
        if name.len() > max_name_bytes {
            self.long_names += 1;
            return;
        }
        let name_mask = word_mask(&self.distinct_words, name) & counted;
        let mask = function.comment.mask & counted;
        if (mask | name_mask).count_ones() < 2 || mask & !name_mask == 0 {
            return;
        }
        let node = function.node;
        self.matches.push(WordDefinition {
            declaration: Cow::Owned(Declaration {
                name: name.to_owned(),
                kind: node.kind(),
                name_bytes,
                first_row: node.start_position().row,
                last_row: node.end_position().row,
                container: None,
                byte_range: node.byte_range(),
                scope: None,
            }),
            name_mask,
            comment_mask: mask,
            doc_limited: function.comment.limited,
        });
    }

    /// Headings only supply a word-view site, not rank or body evidence.
    fn for_headings(headings: &'a [Declaration], words: &[&str], max_name_bytes: usize) -> Self {
        let mut best: Option<(&Declaration, u32)> = None;
        let mut long_names = 0;
        // A clipped heading with its byte marker still exceeds this cap.
        let max_name_bytes = max_name_bytes.min(MAX_NAME_BYTES);
        for heading in headings {
            if heading.name.len() > max_name_bytes {
                long_names += 1;
                continue;
            }
            if words.len() < 2 {
                continue;
            }
            let count = word_mask(words, &heading.name).count_ones();
            if count >= 2
                && best.is_none_or(|(current, best_count)| {
                    count > best_count
                        || (count == best_count
                            && heading.byte_range.start > current.byte_range.start
                            && heading.byte_range.end <= current.byte_range.end)
                })
            {
                best = Some((heading, count));
            }
        }
        Self {
            source: best.map(|(heading, _)| WordViewSource::Heading(heading)),
            long_names,
            ..Self::default()
        }
    }

    /// Start the search for the added place and the extra place beside the
    /// shown winners. `None` means that there is no work: the query has fewer
    /// than two counted words, or no definition is clear of the shown places.
    pub(super) fn added_search<'s>(
        &'s self,
        best_declaration: Option<&BestDeclaration>,
        best_name: Option<&BestDeclaration>,
    ) -> Option<AddedSearch<'s, 'a>> {
        let WordViewSource::Code(tree, _) = self.source.as_ref()? else {
            return None;
        };
        let counted = definition_words(&self.distinct_words)
            .fold(0u16, |mask, (index, _)| mask | (1 << index));
        let mut shown = shown_places(best_declaration, best_name);
        let shown: [Option<&BestDeclaration>; MAX_SHOWN_PLACES] =
            std::array::from_fn(|_| shown.next());
        if counted.count_ones() < 2 {
            return None;
        }
        let rivals: Vec<_> = self
            .rivals
            .iter()
            // Neither place is around or inside a shown one.
            .filter(|rival| {
                let range = &rival.declaration.byte_range;
                !shown
                    .iter()
                    .flatten()
                    .any(|place| nests(&place.range, range))
            })
            .collect();
        if rivals.is_empty() {
            return None;
        }
        let mut spans: Vec<Range<usize>> = rivals
            .iter()
            .filter(|rival| {
                takes_body_words(rival.declaration)
                    && (rival.name_mask | rival.comment_mask) != counted
            })
            .map(|rival| rival.declaration.byte_range.clone())
            .collect();
        spans.sort_unstable_by_key(|span| span.start);
        spans.dedup_by(|next, kept| {
            let overlaps = next.start <= kept.end;
            if overlaps {
                kept.end = kept.end.max(next.end);
            }
            overlaps
        });
        Some(AddedSearch {
            scored: self,
            tree,
            rivals,
            added_open: shown.iter().any(Option::is_none),
            spans,
            counted,
            hits: vec![Vec::new(); self.distinct_words.len()],
        })
    }

    /// Byte order is name position order. Look up the point only for the winner.
    pub(super) fn best_word_declaration(&self) -> Option<BestDeclaration> {
        let (tree, macros) = match self.source.as_ref()? {
            WordViewSource::Code(tree, macros) => (tree, macros),
            WordViewSource::Heading(heading) => {
                let name_column = heading
                    .name_bytes
                    .start
                    .checked_sub(heading.byte_range.start)?;
                let first_line = row_to_line(heading.first_row);
                return Some(BestDeclaration {
                    site: WordDeclaration {
                        name: heading.name.clone(),
                        line: first_line,
                        first_line,
                        end_line: row_to_line(heading.last_row),
                    },
                    is_heading: true,
                    doc_words: Vec::new(),
                    doc_limited: false,
                    name_column,
                    range: heading.byte_range.clone(),
                });
            }
        };
        let best = self.matches.iter().min_by_key(|candidate| {
            (
                Reverse(candidate.score()),
                macros
                    .origin_at(candidate.declaration.name_bytes.start)
                    .is_some(),
                candidate.declaration.name_bytes.start,
            )
        })?;
        self.code_site(tree, best, true)
    }

    /// Match names independently of comments. Supplemental C sites are comment-only.
    pub(super) fn best_name_declaration(&self) -> Option<BestDeclaration> {
        let WordViewSource::Code(tree, macros) = self.source.as_ref()? else {
            return None;
        };
        let best = self
            .matches
            .iter()
            .filter(|site| site.is_name_match())
            .min_by_key(|site| {
                let start = site.declaration.name_bytes.start;
                (
                    Reverse(site.score().1),
                    macros.origin_at(start).is_some(),
                    start,
                )
            })?;
        self.code_site(tree, best, false)
    }

    fn code_site(
        &self,
        tree: &Tree,
        best: &WordDefinition<'_>,
        with_comment: bool,
    ) -> Option<BestDeclaration> {
        let decl = best.declaration.as_ref();
        let point = node_at(tree, decl.name_bytes.start)?.start_position();
        Some(BestDeclaration {
            site: WordDeclaration {
                name: decl.name.clone(),
                line: row_to_line(point.row),
                first_line: row_to_line(decl.first_row),
                end_line: row_to_line(decl.last_row),
            },
            is_heading: false,
            doc_words: if with_comment {
                best.doc_words(&self.distinct_words)
            } else {
                Vec::new()
            },
            doc_limited: with_comment && best.doc_limited,
            name_column: point.column,
            range: decl.byte_range.clone(),
        })
    }
}

fn distinct_query_words(words: &[impl AsRef<str>]) -> Vec<&str> {
    let mut distinct: Vec<&str> = Vec::new();
    for word in words.iter().map(AsRef::as_ref) {
        if !distinct.iter().any(|seen| seen.eq_ignore_ascii_case(word)) {
            distinct.push(word);
        }
    }
    distinct
}

const COMMON_WORDS: &str = "a an the is are was were be been do does did can could will would should \
    has have had how what when where which who why it its this that these those and or but if so \
    of in on at by for from to with into as i me my we our you your they their there here";

/// Select from distinct words in order. If fewer than two content words
/// remain, keep all terms. Keep indices separate from the bounded masks so
/// the query parser can apply the rule before it enforces the word limit.
pub(super) fn definition_words<'a>(words: &'a [&str]) -> impl Iterator<Item = (usize, &'a str)> {
    let content = |&(_, word): &(usize, &str)| {
        !COMMON_WORDS
            .split_ascii_whitespace()
            .any(|common| common.eq_ignore_ascii_case(word))
    };
    let terms = words.iter().copied().enumerate();
    let keep_all = terms.clone().filter(content).take(2).count() < 2;
    terms.filter(move |term| keep_all || content(term))
}

fn word_definition_kind(decl: &Declaration) -> bool {
    // Do not promote fields, variants or module names above other matching lines.
    !matches!(
        decl.kind,
        "field_declaration"
            | "enum_variant"
            | "mod_item"
            | "module"
            | "module_declaration"
            | "namespace_definition"
            | "namespace_declaration"
    )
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

/// A static import's evaluation kind, owned by its statement or Python scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::cmd) enum SpecifierKind {
    Value,
    Type,
    Load,
    TypeChecking,
    Local,
}

/// Rejection reasons do not carry any of the rejected text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::cmd) enum SpecifierRejection {
    Shape,
    Refused,
    Long,
}

/// Each form carries only the data needed for its own probe rules.
#[derive(Debug, Eq, PartialEq)]
pub(in crate::cmd) enum SpecifierTarget<'a> {
    Js(Range<usize>),
    PythonModule { dots: usize, name: Cow<'a, str> },
    PythonMember { dots: usize, name: Cow<'a, str> },
    Rejected(SpecifierRejection),
}

/// A raw site, before path probes or deduplication.
#[derive(Debug, Eq, PartialEq)]
pub(in crate::cmd) struct SpecifierSite<'a> {
    pub(in crate::cmd) target: SpecifierTarget<'a>,
    pub(in crate::cmd) kind: SpecifierKind,
    pub(in crate::cmd) line: u32,
    /// Distinguish package fallback imports from separate statements on one line.
    pub(in crate::cmd) statement_byte: u32,
}

pub(in crate::cmd) enum CallSites<'a> {
    Complete {
        sites: Vec<CallSite>,
        uses: Vec<UseSite>,
        specifiers: Vec<SpecifierSite<'a>>,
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
    /// The file exceeded its raw specifier cap. Discard all its rows.
    SpecifierCap,
    /// No complete graph walk is available. Do not treat the file as empty.
    WalkCap,
}

/// What the rules read from one labelled file.
pub(in crate::cmd) struct Labels {
    parts: Parts,
    macros: Option<Box<MacroLookup>>,
}

#[derive(Default)]
struct MacroLookup {
    tokens: Vec<MacroToken>,
    origins: Vec<MacroOrigin>,
    not_read: Vec<Range<usize>>,
    extra_bytes: usize,
}

static NO_MACROS: MacroLookup = MacroLookup {
    tokens: Vec::new(),
    origins: Vec::new(),
    not_read: Vec::new(),
    extra_bytes: 0,
};

struct MacroToken {
    bytes: Range<usize>,
    point: Point,
    is_call: bool,
}

struct MacroOrigin {
    bytes: Range<usize>,
    name: Arc<str>,
    parent: Option<usize>,
}

/// A name from a file has no length limit of its own, and each output line that
/// shows it repeats it. Above [`MAX_NAME_BYTES`], keep the start and state the
/// bytes cut. The name stays raw for JSON; text views escape it on output.
fn clip_name(name: String) -> String {
    if name.len() <= MAX_NAME_BYTES {
        return name;
    }
    let (prefix, hidden) = clip_line(&name, MAX_NAME_BYTES);
    let unit = counted_form(hidden == 1, "byte", "bytes");
    format!("{prefix}…[+{hidden} {unit}]")
}

impl MacroLookup {
    /// The final tree has spaces where these tokens stood. Keep one ordered
    /// index for hit roles and both cursor walks, with original coordinates.
    fn from_parse(parsed: MacroItemParse, source: &str) -> (Tree, Option<Box<Self>>) {
        if parsed.calls.is_empty() && parsed.not_read.is_empty() && parsed.extra_bytes == 0 {
            return (parsed.tree, None);
        }
        let mut lookup = Self {
            not_read: parsed.not_read,
            extra_bytes: parsed.extra_bytes,
            ..Self::default()
        };
        for call in parsed.calls {
            lookup
                .tokens
                .extend(call.path_tokens.into_iter().map(|bytes| MacroToken {
                    bytes,
                    point: Point::default(),
                    is_call: false,
                }));
            lookup.tokens.push(MacroToken {
                bytes: call.name_bytes,
                point: Point::default(),
                is_call: true,
            });
            lookup.origins.push(MacroOrigin {
                parent: lookup.origin_at(call.byte_range.start),
                bytes: call.byte_range,
                name: Arc::from(clip_name(call.name)),
            });
        }
        if !lookup.tokens.is_empty() {
            let mut ends = memchr::memchr_iter(b'\n', source.as_bytes()).peekable();
            let (mut row, mut line_start) = (0, 0);
            for token in &mut lookup.tokens {
                for end in std::iter::from_fn(|| ends.next_if(|&end| end < token.bytes.start)) {
                    row += 1;
                    line_start = end + 1;
                }
                token.point = Point::new(row, token.bytes.start - line_start);
            }
        }
        (parsed.tree, Some(Box::new(lookup)))
    }

    fn token_at(&self, byte: usize) -> Option<&MacroToken> {
        let index = self.tokens.partition_point(|token| token.bytes.end <= byte);
        self.tokens
            .get(index)
            .filter(|token| token.bytes.contains(&byte))
    }

    fn origin_at(&self, byte: usize) -> Option<usize> {
        let mut index = self
            .origins
            .partition_point(|origin| origin.bytes.start <= byte)
            .checked_sub(1)?;
        // A preceding sibling may have ended. Only its ancestors can hold the byte.
        for _ in 0..self.origins.len() {
            let origin = &self.origins[index];
            if origin.bytes.contains(&byte) {
                return Some(index);
            }
            index = origin.parent?;
        }
        None
    }

    fn origin_name(&self, byte: usize) -> Option<Arc<str>> {
        self.origin_at(byte)
            .map(|index| Arc::clone(&self.origins[index].name))
    }
}

enum Parts {
    /// No grammar: every hit is `text`.
    Text,
    /// Markdown and data formats have no code declarations.
    Fields {
        fields: Vec<(Range<usize>, SearchField)>,
        sections: Option<MarkdownSections>,
    },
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
        /// The import ranges of the file, collected in one walk on first use.
        imports: OnceLock<Vec<Range<usize>>>,
        /// The holder segments of the file, collected on first use.
        holders: OnceLock<HolderIndex>,
    },
}

enum MarkdownSections {
    Indexed {
        headings: Vec<Declaration>,
        heading_last_rows: Vec<usize>,
        holder_ends: Option<Vec<MarkdownSectionEnd>>,
        holders: OnceLock<HolderIndex>,
    },
    /// An incomplete walk or shared heading row makes all ranges unreliable.
    NotShown,
}

impl MarkdownSections {
    /// Keep the selection ranges and bound the names that hits clone.
    fn new(tree: &Tree, source: &str) -> Self {
        let (scan, holder_ends) = markdown_search_sections(tree, source);
        let mut headings = scan.decls;
        // The core derives starts and ends from LF rows. A bare CR can put
        // two headings on one row and give the first one an incorrect end.
        if scan.truncated
            || headings
                .windows(2)
                .any(|pair| pair[0].byte_range.start >= pair[1].byte_range.start)
        {
            return Self::NotShown;
        }
        for heading in &mut headings {
            heading.name = clip_name(std::mem::take(&mut heading.name));
        }
        let heading_last_rows = headings
            .iter()
            .map(|heading| heading_last_row(tree, heading))
            .collect();
        Self::Indexed {
            headings,
            heading_last_rows,
            holder_ends,
            holders: OnceLock::new(),
        }
    }

    fn holder(&self, byte: usize) -> Option<Holder> {
        let Self::Indexed {
            headings,
            heading_last_rows,
            holder_ends,
            holders,
        } = self
        else {
            return None;
        };
        let index = holders
            .get_or_init(|| match holder_ends {
                Some(ends) => HolderIndex::with_ends(headings, |i, _| ends[i].end_byte),
                None => HolderIndex::new(headings),
            })
            .at(byte)?;
        let heading = &headings[index];
        let last_row = holder_ends
            .as_ref()
            .map_or(heading.last_row, |ends| ends[index].last_row);
        Some(Holder::with_last_row(
            heading,
            last_row,
            Some(heading_last_rows[index]),
        ))
    }
}

fn heading_last_row(tree: &Tree, heading: &Declaration) -> usize {
    if heading.kind == "atx_heading" {
        return heading.first_row;
    }
    // The section starts at column zero, which can be outside a quoted or
    // indented heading node. Start at its name instead.
    let node = std::iter::successors(node_at(tree, heading.name_bytes.start), |node| {
        node.parent()
    })
    .take(AstWalkConfig::DEFAULT_MAX_DEPTH as usize + 1)
    .find(|node| node.kind() == heading.kind && node.start_position().row == heading.first_row);
    node.map_or(heading.first_row, |node| {
        // A quote or list continuation can extend the heading node into the
        // first body row. The underline still marks the last heading row.
        let mut cursor = node.walk();
        if let Some(underline) = node
            .children(&mut cursor)
            .find(|child| matches!(child.kind(), "setext_h1_underline" | "setext_h2_underline"))
        {
            return underline.start_position().row;
        }
        let end = node.end_position();
        end.row - usize::from(end.column == 0 && end.row > heading.first_row)
    })
}

#[derive(Default)]
struct HolderIndex {
    /// At each start byte, the index in `decls` of the active holder, if any.
    segments: Vec<(usize, Option<usize>)>,
}

impl HolderIndex {
    /// Sweep the disjoint or nested declaration ranges in source order. Each
    /// holder goes on and off the stack once. The last declaration wins at
    /// equal starts, even if its range equals that of another holder.
    fn new(decls: &[Declaration]) -> Self {
        Self::with_ends(decls, |_, decl| decl.byte_range.end)
    }

    fn with_ends(decls: &[Declaration], end_at: impl Fn(usize, &Declaration) -> usize) -> Self {
        let mut index = Self::default();
        let mut open = Vec::new();
        #[cfg(test)]
        HOLDER_WORK.with(|work| {
            let (builds, visits, steps) = work.get();
            work.set((builds + 1, visits, steps));
        });
        for (i, decl) in decls.iter().enumerate() {
            #[cfg(test)]
            HOLDER_WORK.with(|work| {
                let (builds, visits, steps) = work.get();
                work.set((builds, visits + 1, steps));
            });
            let start = decl.byte_range.start;
            let end = end_at(i, decl);
            if start >= end || !decl.holds_bytes() {
                continue;
            }
            index.close_through(&mut open, start);
            debug_assert!(open.last().is_none_or(|&(outer_end, _)| end <= outer_end));
            open.push((end, i));
            index.set_at(start, Some(i));
        }
        index.close_through(&mut open, usize::MAX);
        index
    }

    fn close_through(&mut self, open: &mut Vec<(usize, usize)>, byte: usize) {
        for _ in 0..open.len() {
            let Some((end, _)) = open.pop_if(|entry| entry.0 <= byte) else {
                break;
            };
            self.set_at(end, open.last().map(|&(_, i)| i));
        }
    }

    fn set_at(&mut self, start: usize, holder: Option<usize>) {
        // A boundary can close several holders and open another. Keep only
        // the final holder at the byte because all ranges are half-open.
        if let Some((last_start, last_holder)) = self.segments.last_mut()
            && *last_start == start
        {
            *last_holder = holder;
        } else {
            debug_assert!(self.segments.last().is_none_or(|&(byte, _)| byte < start));
            self.segments.push((start, holder));
        }
    }

    /// One binary search finds the last boundary at or before `byte`.
    fn at(&self, byte: usize) -> Option<usize> {
        let next = self.segments.partition_point(|&(start, _)| {
            #[cfg(test)]
            HOLDER_WORK.with(|work| {
                let (builds, visits, steps) = work.get();
                work.set((builds, visits, steps + 1));
            });
            start <= byte
        });
        self.segments.get(next.checked_sub(1)?)?.1
    }
}

pub(in crate::cmd) struct SeedDecls {
    pub(in crate::cmd) names: Vec<String>,
    pub(in crate::cmd) truncated: bool,
    pub(in crate::cmd) syntax_error: bool,
    /// Brace macro blocks at item sites that stay unread, so their names are not listed.
    pub(in crate::cmd) unread_macros: usize,
}

/// Cycles only needs the original static import tree.
fn parse_graph(source: &str, lang: Language, ext: &str) -> Result<Tree, Unlabelled> {
    Parser::new_for_extension(lang, ext)
        .and_then(|mut parser| parser.parse(source))
        .map_err(|_| Unlabelled::ParseFailed)
}

/// Search labels and graph seeds and edges use the same bounded item parse.
fn parse_for_labels(source: &str, lang: Language, ext: &str) -> Result<MacroItemParse, Unlabelled> {
    let mut parser = Parser::new_for_extension(lang, ext).map_err(|_| Unlabelled::ParseFailed)?;
    parse_macro_items(&mut parser, source).map_err(|_| Unlabelled::ParseFailed)
}

impl Labels {
    /// Return only top-level names, loss flags and the unread block count.
    /// Keep partial declarations.
    pub(in crate::cmd) fn seed_scan(
        source: &str,
        lang: Language,
        ext: &str,
    ) -> Result<SeedDecls, Unlabelled> {
        let MacroItemParse { tree, not_read, .. } = parse_for_labels(source, lang, ext)?;
        let scan = scan_top_level_declarations(&tree, source, lang);
        Ok(SeedDecls {
            names: scan.decls.into_iter().map(|decl| decl.name).collect(),
            truncated: scan.truncated,
            syntax_error: tree.root_node().has_error(),
            unread_macros: not_read.len(),
        })
    }

    /// Parse and collect declarations without the search classifier or name index.
    pub(in crate::cmd) fn for_graph(
        source: &str,
        lang: Language,
        ext: &str,
    ) -> Result<Self, Unlabelled> {
        let (tree, macros) = MacroLookup::from_parse(parse_for_labels(source, lang, ext)?, source);
        let scan = declarations(&tree, source, lang);
        if scan.truncated {
            return Err(Unlabelled::WalkCap);
        }
        Ok(Self {
            parts: Parts::Graph {
                lang,
                tree,
                decls: scan.decls,
            },
            macros,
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
            (max_calls, max_uses),
            use_names,
            self.macros(),
        )
    }

    /// Parse once for static imports, without a declaration scan.
    pub(in crate::cmd) fn specifier_sites<'a>(
        source: &'a str,
        lang: Language,
        ext: &str,
        max_specifiers: usize,
    ) -> Result<CallSites<'a>, Unlabelled> {
        let tree = parse_graph(source, lang, ext)?;
        Ok(walk_specifier_sites(&tree, source, lang, max_specifiers))
    }

    /// Labels for a file with no grammar: every hit is `text`.
    pub(super) fn text() -> Self {
        Labels {
            parts: Parts::Text,
            macros: None,
        }
    }

    fn macros(&self) -> &MacroLookup {
        self.macros.as_deref().unwrap_or(&NO_MACROS)
    }

    pub(super) fn extra_parse_bytes(&self) -> usize {
        self.macros().extra_bytes
    }

    /// Count each unread invocation once, even if it has several matches.
    pub(in crate::cmd) fn macro_blocks_not_read(
        &self,
        source: &str,
        matches: impl Fn(&str) -> bool,
    ) -> usize {
        self.macros()
            .not_read
            .iter()
            .filter_map(|range| source.get(range.clone()))
            .filter(|block| matches(block))
            .count()
    }

    /// A Markdown section cut leaves the other labels intact.
    pub(super) fn markdown_sections_not_shown(&self) -> bool {
        matches!(
            self.parts,
            Parts::Fields {
                sections: Some(MarkdownSections::NotShown),
                ..
            }
        )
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
                parts: Parts::Fields {
                    fields,
                    sections: None,
                },
                macros: None,
            });
        }
        let (tree, macros) = MacroLookup::from_parse(parse_for_labels(source, lang, ext)?, source);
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
                parts: Parts::Fields {
                    fields,
                    sections: Some(MarkdownSections::new(&tree, source)),
                },
                macros,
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
                imports: OnceLock::new(),
                holders: OnceLock::new(),
            },
            macros,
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
        let mut record = |bytes, row| {
            let Some(name) = source.get(bytes).filter(|name: &&str| test(name)) else {
                return;
            };
            if name.len() > cap.bytes {
                result.long_names += 1;
            } else if seen.insert(name) {
                if result.kept.len() < cap.count {
                    result.kept.push(CalledName {
                        name: name.to_owned(),
                        line: row_to_line(row),
                    });
                } else {
                    result.dropped += 1;
                }
            }
        };
        let mut tokens = self
            .macros()
            .tokens
            .iter()
            .filter(|token| token.is_call)
            .peekable();
        for item in AstWalkIter::new(tree.walk(), walk_cap) {
            debug_assert!(
                item.depth.saturating_add(1) < walk_cap.max_depth || item.node.child_count() == 0,
                "Labels::new refuses a depth-capped declaration walk"
            );
            let node = item.node;
            for token in std::iter::from_fn(|| {
                tokens.next_if(|token| token.bytes.start <= node.start_byte())
            }) {
                record(token.bytes.clone(), token.point.row);
            }
            // A scoped identifier wraps its name token. The walk visits both;
            // only the token supplies a name link and consumes the name quota.
            if is_identifier(node)
                && !node
                    .child_by_field_name("name")
                    .is_some_and(|child| passes_through(node, child))
                // `is_callee` walks to the parents. The name test is much
                // cheaper and rejects most names, so it goes first.
                && source.get(node.byte_range()).is_some_and(&test)
                && is_callee(node, *lang)
            {
                record(node.byte_range(), node.start_position().row);
            }
        }
        debug_assert!(
            tokens.next().is_none(),
            "an exposed block has an item after its call token"
        );
        result
    }

    /// Declarations from the search parse. Text and graph labels have no sites here.
    pub(super) fn matching_declarations(
        &self,
        is_name: impl Fn(&str) -> bool,
    ) -> impl Iterator<Item = &Declaration> {
        let decls = match &self.parts {
            Parts::Code { decls, .. } => decls.as_slice(),
            Parts::Text | Parts::Fields { .. } | Parts::Graph { .. } => &[],
        };
        decls.iter().filter(move |decl| is_name(&decl.name))
    }

    /// Score code once for the word view and bodies. Headings serve only the word view.
    pub(super) fn word_definitions<'a>(
        &'a self,
        source: &str,
        words: &'a [impl AsRef<str>],
        max_name_bytes: usize,
    ) -> WordDefinitions<'a> {
        let Parts::Code {
            tree,
            lang,
            decls,
            fields,
            ..
        } = &self.parts
        else {
            return match &self.parts {
                Parts::Fields {
                    sections: Some(MarkdownSections::Indexed { headings, .. }),
                    ..
                } => WordDefinitions::for_headings(
                    headings,
                    &distinct_query_words(words),
                    max_name_bytes,
                ),
                _ => WordDefinitions::default(),
            };
        };
        let mut result = WordDefinitions {
            source: Some(WordViewSource::Code(tree, self.macros())),
            distinct_words: distinct_query_words(words),
            ..WordDefinitions::default()
        };
        let eligible =
            |decl: &Declaration| word_definition_kind(decl) && decl.name.len() <= max_name_bytes;
        // The classifier can rule out a walk but cannot locate a distinct comment opener.
        let evidence_field = if *lang == Language::Python {
            SearchField::StringLiteral
        } else {
            SearchField::Comment
        };
        let evidence = (result.distinct_words.len() >= 2
            && (matches!(lang, Language::C | Language::Cpp) || decls.iter().any(eligible))
            && fields.iter().any(|(_, field)| *field == evidence_field))
        .then(|| word_masks(tree, source, *lang, decls, &result.distinct_words, eligible));
        let comments = evidence
            .as_ref()
            .map_or(&[][..], |evidence| evidence.matches.as_slice());
        let counted = definition_words(&result.distinct_words)
            .fold(0u16, |mask, (index, _)| mask | (1 << index));
        result.counted_words = counted.count_ones() as usize;
        result.collect_code_matches(decls, comments, counted, max_name_bytes);
        if let Some(evidence) = evidence {
            for function in evidence.c_functions {
                result.add_commented_function(source, function, counted, max_name_bytes);
            }
        }
        result
    }

    /// Read callable declarations that can hold bytes from the complete scan.
    /// Function variables inside blocks cannot be link targets or consume the quota.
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
            if !decl.holds_bytes() || !callable_kind(decl, *lang, tree) || !test(&decl.name) {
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
        if let Some(token) = self.macros().token_at(start) {
            return (
                CallShape::Other,
                token
                    .is_call
                    .then(|| source.get(token.bytes.clone()))
                    .flatten(),
            );
        }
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
        self.matching_declarations(is_name).count() as u64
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
            scope: decl.scope.as_ref(),
        })
    }

    /// The role of one match, as a byte range of the source, by the rule
    /// order of this module. `partial` is not decided here.
    pub(super) fn role(&self, range: &Range<usize>) -> Role {
        #[cfg(test)]
        ROLE_LOOKUPS.with(|lookups| lookups.set(lookups.get() + 1));
        match &self.parts {
            Parts::Text | Parts::Graph { .. } => Role::Text,
            Parts::Fields { fields, .. } => match field_at(fields, range.start) {
                SearchField::Comment => Role::Comment,
                SearchField::StringLiteral => Role::StringLit,
                _ => Role::Text,
            },
            Parts::Code {
                lang,
                tree,
                fields,
                imports,
                ..
            } => {
                if self.declares(range) {
                    return Role::Def;
                }
                let byte = range.start;
                if let Some(token) = self.macros().token_at(byte) {
                    return if token.is_call { Role::Call } else { Role::Ref };
                }
                let identifier = node_at(tree, byte).filter(|&node| is_identifier(node));
                if identifier.is_some_and(|node| is_callee(node, *lang)) {
                    return Role::Call;
                }
                match field_at(fields, byte) {
                    SearchField::Comment => Role::Comment,
                    SearchField::StringLiteral => Role::StringLit,
                    _ if identifier.is_some()
                        && import_at(imports.get_or_init(|| import_ranges(tree, *lang)), byte) =>
                    {
                        Role::Import
                    }
                    _ => Role::Ref,
                }
            }
        }
    }

    /// Whether `range` is exactly a declared name of a code file: the first
    /// rule of [`Self::role`], which needs no look at the tree.
    fn declares(&self, range: &Range<usize>) -> bool {
        matches!(
            &self.parts,
            Parts::Code { names, .. } if names.contains_key(&(range.start, range.end))
        )
    }

    fn is_markdown(&self) -> bool {
        matches!(
            self.parts,
            Parts::Fields {
                sections: Some(_),
                ..
            }
        )
    }

    /// The innermost declaration or Markdown section that holds `byte`.
    pub(super) fn holder(&self, byte: usize) -> Option<Holder> {
        match &self.parts {
            Parts::Code { decls, holders, .. } => {
                let index = holders.get_or_init(|| HolderIndex::new(decls)).at(byte)?;
                let decl = &decls[index];
                Some(Holder::with_last_row(decl, decl.last_row, None))
            }
            Parts::Fields {
                sections: Some(sections),
                ..
            } => sections.holder(byte),
            _ => None,
        }
    }

    /// Look up the declaration whose name is exactly `range`. Use the same
    /// declaration for the line range and the quota priority.
    fn definition_at(&self, range: &Range<usize>) -> Option<&Declaration> {
        let Parts::Code { decls, names, .. } = &self.parts else {
            return None;
        };
        decls.get(*names.get(&(range.start, range.end))?)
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
        self.selected.is_some()
            && node.child_count() == 0
            && !node.is_missing()
            && is_identifier(node)
            && !self.is_definition(node)
            && self.selects_name(source.get(node.byte_range()))
    }

    fn selects_name(&self, text: Option<&str>) -> bool {
        self.selected.is_some_and(|selected| {
            text.is_some_and(|text| {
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
    limits: (usize, usize),
    use_names: Option<&dyn Fn(&str) -> bool>,
    macros: &MacroLookup,
) -> CallSites<'a> {
    let (max_calls, max_uses) = limits;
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
    let mut pending = Vec::new();
    let mut holders = OpenDeclarations::default();
    let mut sites = Vec::new();
    let mut long_names = 0;
    let mut import_names = HashMap::new();
    let mut long_import_names = 0;
    let kinds = call_kinds(lang);
    let assign = assignment_language(lang);
    let mut tokens = macros.tokens.iter().peekable();
    let walked = walk_graph(
        tree,
        &mut uses,
        |cursor, frames: &mut [CallFrame<'_>], uses| {
            let node = cursor.node();
            let depth = frames.len();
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
            let mut record_call = |site: CallSite| {
                let Some(text) = source
                    .get(site.name.clone())
                    .filter(|text| !text.is_empty())
                else {
                    return Ok(());
                };
                if text.len() > MAX_NAME_BYTES {
                    long_names += 1;
                } else if sites.len() == max_calls {
                    return Err(());
                } else {
                    sites.push(site);
                }
                Ok(())
            };
            // This is a source-order merge, not an append after the walk.
            // A blanked name spends the same row quota as a tree call.
            for token in std::iter::from_fn(|| {
                tokens.next_if(|token| token.bytes.start <= node.start_byte())
            }) {
                let name = token.bytes.clone();
                let line = row_to_line(token.point.row);
                let column = token.point.column;
                if token.is_call {
                    record_call(CallSite {
                        holder: holders.at(&declarations, name.start),
                        name,
                        line,
                        column,
                        shape: CallShape::Other,
                        is_macro: true,
                        macro_argument: false,
                        below_import: false,
                    })?;
                } else if uses.selects_name(source.get(name.clone())) {
                    uses.record(Some(UseSite {
                        holder: holders.at(&declarations, name.start),
                        name,
                        line,
                        column,
                        role: UseRole::Ref,
                    }));
                }
            }
            for (call, macro_argument) in [(macro_call, true), (tree_call, false)] {
                let Some(call) = call else { continue };
                if uses.is_definition(call.token) {
                    continue;
                }
                let name = call.token.byte_range();
                let point = call.token.start_position();
                record_call(CallSite {
                    holder: holders.at(&declarations, name.start),
                    name,
                    line: row_to_line(point.row),
                    column: point.column,
                    shape: call.shape,
                    is_macro: call.is_macro,
                    macro_argument,
                    below_import: in_import,
                })?;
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
            Ok(CallFrame {
                import_depth,
                macro_tokens: (lang == Language::Rust && node.kind() == "token_tree")
                    .then(MacroTokens::default),
            })
        },
        |frame, uses| uses.record(frame.macro_tokens.and_then(|tokens| tokens.pending_use)),
    );
    debug_assert!(
        walked.is_err() || tokens.next().is_none(),
        "every exposed block has a later item"
    );
    match walked {
        Ok(()) => CallSites::Complete {
            sites,
            specifiers: Vec::new(),
            capped_uses: (uses.count > uses.limit).then_some(uses.count),
            uses: uses.rows,
            declarations,
            long_names,
            import_names,
            long_import_names,
            syntax_error: tree.root_node().has_error(),
        },
        Err(WalkCut::SiteCap) => CallSites::CallCap,
        Err(WalkCut::TreeCap) => CallSites::WalkCap,
    }
}

/// Keep the walk bound distinct from the visitor's row bound.
enum WalkCut {
    TreeCap,
    SiteCap,
}

/// One bounded cursor walk for both collectors. Only the active mode has frames.
fn walk_graph<'tree, F, S>(
    tree: &'tree Tree,
    state: &mut S,
    mut enter: impl FnMut(&TreeCursor<'tree>, &mut [F], &mut S) -> Result<F, ()>,
    mut leave: impl FnMut(F, &mut S),
) -> Result<(), WalkCut> {
    let cap = AstWalkConfig::default();
    let mut cursor = tree.walk();
    let mut frames = Vec::with_capacity(cap.max_depth as usize);
    for _ in 0..cap.max_nodes {
        if frames.len() >= cap.max_depth as usize {
            break;
        }
        let frame = enter(&cursor, &mut frames, state).map_err(|()| WalkCut::SiteCap)?;
        if !advance_graph_cursor(&mut cursor, &mut frames, frame, |frame| leave(frame, state)) {
            return Ok(());
        }
    }
    Err(WalkCut::TreeCap)
}

/// Pop each frame before the visitor sees a node outside that frame's subtree.
fn advance_graph_cursor<F>(
    cursor: &mut TreeCursor<'_>,
    frames: &mut Vec<F>,
    frame: F,
    mut leave: impl FnMut(F),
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
        if let Some(frame) = frames.pop() {
            leave(frame);
        }
    }
    false
}

/// Visit only static import sites. Calls, use rows and declarations stay empty.
fn walk_specifier_sites<'a>(
    tree: &Tree,
    source: &'a str,
    lang: Language,
    limit: usize,
) -> CallSites<'a> {
    let mut specifiers = Vec::new();
    let walked = walk_graph(
        tree,
        &mut specifiers,
        |cursor, frames: &mut [SpecifierFrame], rows| {
            let node = cursor.node();
            let field = cursor.field_name();
            let parent = frames.last_mut();
            let (frame, site) = if lang == Language::Python {
                python_specifier_step(node, field, parent.map(|frame| frame.python), source)
            } else {
                js_specifier_step(node, field, parent.map(|frame| &mut frame.js), source)
            };
            if let Some(site) = site {
                if rows.len() == limit {
                    return Err(());
                }
                rows.push(site);
            }
            Ok(frame)
        },
        |_, _| {},
    );
    match walked {
        Ok(()) => CallSites::Complete {
            sites: Vec::new(),
            uses: Vec::new(),
            specifiers,
            capped_uses: None,
            declarations: Vec::new(),
            long_names: 0,
            import_names: HashMap::new(),
            long_import_names: 0,
            syntax_error: tree.root_node().has_error(),
        },
        Err(WalkCut::SiteCap) => CallSites::SpecifierCap,
        Err(WalkCut::TreeCap) => CallSites::WalkCap,
    }
}

/// Parent frames carry kind and form; the visitor never climbs from a site.
#[derive(Default)]
struct SpecifierFrame {
    js: JsFrame,
    python: PythonFrame,
}

/// `type` can update a statement, not the nested clause that owns an inline type.
#[derive(Clone, Copy, Default)]
enum JsFrame {
    #[default]
    Other,
    Statement {
        kind: SpecifierKind,
        byte: usize,
        allows_require: bool,
    },
    Require {
        kind: SpecifierKind,
        byte: usize,
    },
}

/// A static string must occupy the source field of a statement or require clause.
fn js_specifier_step<'a>(
    node: Node<'_>,
    field: Option<&str>,
    parent: Option<&mut JsFrame>,
    source: &'a str,
) -> (SpecifierFrame, Option<SpecifierSite<'a>>) {
    let mut frame = SpecifierFrame::default();
    if matches!(node.kind(), "import_statement" | "export_statement") {
        frame.js = JsFrame::Statement {
            kind: SpecifierKind::Value,
            byte: node.start_byte(),
            allows_require: node.kind() == "import_statement",
        };
    }
    let Some(parent) = parent else {
        return (frame, None);
    };
    match parent {
        JsFrame::Statement { kind, .. }
            if node.kind() == "type" && !node.is_named() && !node.is_missing() =>
        {
            *kind = SpecifierKind::Type;
        }
        JsFrame::Statement {
            kind,
            byte,
            allows_require: true,
        } if node.kind() == "import_require_clause" => {
            frame.js = JsFrame::Require {
                kind: *kind,
                byte: *byte,
            };
        }
        JsFrame::Statement { kind, byte, .. } | JsFrame::Require { kind, byte }
            if field == Some("source") && node.kind() == "string" =>
        {
            let target = js_fragment(node, source)
                .map_or_else(SpecifierTarget::Rejected, SpecifierTarget::Js);
            return (frame, Some(specifier_site(node, target, *kind, *byte)));
        }
        _ => {}
    }
    (frame, None)
}

/// Keep byte offsets only. Do not decode escapes, entities or percent forms.
fn js_fragment(node: Node<'_>, source: &str) -> Result<Range<usize>, SpecifierRejection> {
    let raw = source
        .get(node.byte_range())
        .ok_or(SpecifierRejection::Shape)?;
    if raw.chars().any(char::is_control) {
        return Err(SpecifierRejection::Refused);
    }
    let fragment = node
        .named_child(0)
        .filter(|child| {
            child.kind() == "string_fragment" && node.named_child_count() == 1 && !node.has_error()
        })
        .ok_or(SpecifierRejection::Shape)?;
    let text = source
        .get(fragment.byte_range())
        .filter(|text| !text.is_empty())
        .ok_or(SpecifierRejection::Shape)?;
    if text.starts_with('/') || text.contains(['\\', ':']) {
        return Err(SpecifierRejection::Refused);
    }
    if text.split('&').skip(1).any(js_entity_suffix) {
        return Err(SpecifierRejection::Shape);
    }
    Ok(fragment.byte_range())
}

/// A module string can contain a reference even when the grammar leaves it in a fragment.
fn js_entity_suffix(segment: &str) -> bool {
    let Some((body, _)) = segment.split_once(';') else {
        return false;
    };
    match body.as_bytes() {
        [b'#', b'x' | b'X', digits @ ..] => {
            (1..=6).contains(&digits.len()) && digits.iter().all(u8::is_ascii_hexdigit)
        }
        [b'#', digits @ ..] => {
            (1..=5).contains(&digits.len()) && digits.iter().all(u8::is_ascii_digit)
        }
        letters => (1..=30).contains(&letters.len()) && letters.iter().all(u8::is_ascii_alphabetic),
    }
}

/// Only a statement can give meaning to the names directly below it.
#[derive(Clone, Copy, Default)]
enum PythonNames {
    #[default]
    None,
    Modules,
    Members(usize),
}

/// Store the inherited kind and the rules for the next field, not the whole ancestry.
#[derive(Clone, Copy)]
struct PythonFrame {
    kind: SpecifierKind,
    body_kind: Option<SpecifierKind>,
    consequence_kind: Option<SpecifierKind>,
    names: PythonNames,
    byte: usize,
}

impl Default for PythonFrame {
    fn default() -> Self {
        Self {
            kind: SpecifierKind::Load,
            body_kind: None,
            consequence_kind: None,
            names: PythonNames::None,
            byte: 0,
        }
    }
}

/// New scope applies to the body or consequence field only, not its siblings.
fn python_specifier_step<'a>(
    node: Node<'_>,
    field: Option<&str>,
    parent: Option<PythonFrame>,
    source: &'a str,
) -> (SpecifierFrame, Option<SpecifierSite<'a>>) {
    let parent = parent.unwrap_or_default();
    let kind = match field {
        Some("body") => parent.body_kind.unwrap_or(parent.kind),
        Some("consequence") => parent.consequence_kind.unwrap_or(parent.kind),
        _ => parent.kind,
    };
    let mut python = PythonFrame {
        kind,
        ..PythonFrame::default()
    };
    let site = match node.kind() {
        "function_definition" => {
            python.body_kind = Some(SpecifierKind::Local);
            None
        }
        "if_statement" if kind != SpecifierKind::Local && python_checking_guard(node, source) => {
            python.consequence_kind = Some(SpecifierKind::TypeChecking);
            None
        }
        "import_statement" => {
            python.names = PythonNames::Modules;
            python.byte = node.start_byte();
            None
        }
        "import_from_statement" => node.child_by_field_name("module_name").and_then(|module| {
            python.byte = node.start_byte();
            match python_from_target(module, source) {
                Ok((dots, None)) => {
                    python.names = PythonNames::Members(dots);
                    None
                }
                Ok((0, Some(ref name))) if name == "__future__" => None,
                result => Some(specifier_site(
                    module,
                    result.map_or_else(SpecifierTarget::Rejected, |(dots, name)| {
                        SpecifierTarget::PythonModule {
                            dots,
                            name: name.unwrap_or_default(),
                        }
                    }),
                    kind,
                    python.byte,
                )),
            }
        }),
        _ => python_name_site(node, field, parent, kind, source),
    };
    (
        SpecifierFrame {
            python,
            ..SpecifierFrame::default()
        },
        site,
    )
}

/// Check an exact identifier or a one-part alias qualifier.
fn python_checking_guard(node: Node<'_>, source: &str) -> bool {
    let Some(condition) = node.child_by_field_name("condition") else {
        return false;
    };
    let name = match condition.kind() {
        "identifier" => Some(condition),
        "attribute"
            if condition
                .child_by_field_name("object")
                .is_some_and(|node| node.kind() == "identifier") =>
        {
            condition.child_by_field_name("attribute")
        }
        _ => None,
    };
    name.and_then(|name| source.get(name.byte_range())) == Some("TYPE_CHECKING")
}

/// Split a relative module into its literal dot count and optional dotted name.
fn python_from_target<'a>(
    module: Node<'_>,
    source: &'a str,
) -> Result<(usize, Option<Cow<'a, str>>), SpecifierRejection> {
    if module.kind() != "relative_import" {
        return python_dotted_name(module, source).map(|name| (0, Some(name)));
    }
    let mut parts = (0..module.named_child_count())
        .filter_map(|index| module.named_child(index))
        .filter(|node| !node.is_extra());
    let prefix = parts
        .next()
        .filter(|node| node.kind() == "import_prefix" && !node.has_error())
        .ok_or(SpecifierRejection::Shape)?;
    let dots = (0..prefix.child_count())
        .filter_map(|index| prefix.child(index))
        .filter(|node| node.kind() == "." && !node.is_missing())
        .count();
    if dots == 0 {
        return Err(SpecifierRejection::Shape);
    }
    let name = parts
        .next()
        .map(|name| python_dotted_name(name, source))
        .transpose()?;
    Ok((dots, name))
}

/// Only explicit modules and names from a dots-only import produce rows here.
fn python_name_site<'a>(
    node: Node<'_>,
    field: Option<&str>,
    parent: PythonFrame,
    kind: SpecifierKind,
    source: &'a str,
) -> Option<SpecifierSite<'a>> {
    if let PythonNames::Members(dots) = parent.names
        && node.kind() == "wildcard_import"
    {
        let target = SpecifierTarget::PythonModule {
            dots,
            name: Cow::Borrowed(""),
        };
        return Some(specifier_site(node, target, kind, parent.byte));
    }
    if field != Some("name") || matches!(parent.names, PythonNames::None) {
        return None;
    }
    let name = match node.kind() {
        "aliased_import" => node.child_by_field_name("name")?,
        "dotted_name" => node,
        _ => return None,
    };
    let target =
        python_dotted_name(name, source).map_or_else(
            SpecifierTarget::Rejected,
            |name| match parent.names {
                PythonNames::Modules | PythonNames::None => {
                    SpecifierTarget::PythonModule { dots: 0, name }
                }
                PythonNames::Members(dots) => SpecifierTarget::PythonMember { dots, name },
            },
        );
    Some(specifier_site(name, target, kind, parent.byte))
}

/// Keep a source slice for ordinary names. Join identifier tokens only for names with extras.
fn python_dotted_name<'a>(
    node: Node<'_>,
    source: &'a str,
) -> Result<Cow<'a, str>, SpecifierRejection> {
    if node.kind() != "dotted_name" || node.has_error() || node.is_missing() {
        return Err(SpecifierRejection::Shape);
    }
    let raw = source
        .get(node.byte_range())
        .ok_or(SpecifierRejection::Shape)?;
    if !raw
        .chars()
        .any(|ch| ch == '\\' || ch == '#' || ch.is_whitespace())
    {
        return Ok(Cow::Borrowed(raw));
    }
    let mut normalized = String::new();
    for index in 0..node.named_child_count() {
        let Some(part) = node
            .named_child(index)
            .filter(|part| part.kind() == "identifier")
        else {
            continue;
        };
        let part = source
            .get(part.byte_range())
            .ok_or(SpecifierRejection::Shape)?;
        if normalized.len() + usize::from(!normalized.is_empty()) + part.len() > MAX_NAME_BYTES {
            return Err(SpecifierRejection::Long);
        }
        if !normalized.is_empty() {
            normalized.push('.');
        }
        normalized.push_str(part);
    }
    if normalized.is_empty() {
        return Err(SpecifierRejection::Shape);
    }
    Ok(Cow::Owned(normalized))
}

/// Record source order so the resolver can limit package fallback to once per statement.
fn specifier_site<'a>(
    node: Node<'_>,
    target: SpecifierTarget<'a>,
    kind: SpecifierKind,
    statement_byte: usize,
) -> SpecifierSite<'a> {
    SpecifierSite {
        target,
        kind,
        line: row_to_line(node.start_position().row),
        // The per-file source cap is far below u32::MAX.
        statement_byte: statement_byte as u32,
    }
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
    /// Whether one of `matches`, byte ranges in the line at `line_start`, is a
    /// declared name. Without an identifier query, [`Self::classify_line`] then
    /// gives the line the role [`Role::Def`], and no other line gets that role.
    pub(super) fn declares_any(
        &self,
        line_start: usize,
        mut matches: impl Iterator<Item = Range<usize>>,
    ) -> bool {
        match self {
            Labelling::Labelled(labels) => matches
                .any(|range| labels.declares(&(line_start + range.start..line_start + range.end))),
            Labelling::Unlabelled(_) => false,
        }
    }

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
        let (holder, def, def_macro) = match self {
            Labelling::Labelled(labels) if role != Role::Partial || labels.is_markdown() => {
                let def = (role == Role::Def)
                    .then(|| labels.definition_at(&absolute))
                    .flatten();
                (
                    labels.holder(absolute.start),
                    def,
                    def.and_then(|decl| labels.macros().origin_name(decl.name_bytes.start)),
                )
            }
            _ => (None, None, None),
        };
        Some(LineHit {
            role,
            column: range.start,
            holder,
            def_lines: def.map(|d| (row_to_line(d.first_row), row_to_line(d.last_row))),
            def_scoped: def.is_some_and(|d| d.scope.is_some()),
            def_macro,
        })
    }
}

/// Whether the match has an identifier character right before or after it.
pub(crate) fn is_partial(line: &str, range: &Range<usize>) -> bool {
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
/// The declaration rule also decides which variable values are callable.
fn callable_kind(decl: &Declaration, lang: Language, tree: &Tree) -> bool {
    match lang {
        Language::Rust => matches!(decl.kind, "function_item" | "function_signature_item"),
        Language::TypeScript | Language::JavaScript => match decl.kind {
            "function_declaration"
            | "generator_function_declaration"
            | "function_signature"
            | "method_definition" => true,
            "variable_declarator" => declaration_node(decl, tree).is_some_and(is_function_variable),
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

/// Whether `byte` lies in one of the sorted, disjoint import ranges.
fn import_at(ranges: &[Range<usize>], byte: usize) -> bool {
    let index = ranges.partition_point(|range| range.end <= byte);
    ranges.get(index).is_some_and(|range| range.start <= byte)
}

struct ImportScope {
    depth: usize,
    end: usize,
    included: bool,
}

#[cfg(test)]
thread_local! {
    static IMPORT_WALK_COUNTS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    static HOLDER_WORK: std::cell::Cell<(usize, usize, usize)> = const { std::cell::Cell::new((0, 0, 0)) };
}

/// Collect the import ranges of the file in one cursor walk.
fn import_ranges(tree: &Tree, lang: Language) -> Vec<Range<usize>> {
    if !matches!(
        lang,
        Language::Rust
            | Language::Python
            | Language::TypeScript
            | Language::JavaScript
            | Language::Go
            | Language::Java
            | Language::CSharp
    ) {
        return Vec::new();
    }
    // Labels::new admits only trees that fit these walk bounds.
    let mut walk = AstWalkIter::new(tree.walk(), AstWalkConfig::default());
    let ranges = collect_import_ranges(&mut walk, lang);
    #[cfg(test)]
    IMPORT_WALK_COUNTS.with(|counts| {
        let (walks, nodes) = counts.get();
        counts.set((walks + 1, nodes + walk.node_count() as usize));
    });
    ranges
}

/// Each scope starts at an import or at a subtree outside its import's limit.
fn collect_import_ranges(walk: &mut AstWalkIter<'_>, lang: Language) -> Vec<Range<usize>> {
    let mut scopes: Vec<ImportScope> = Vec::new();
    let mut ranges = Vec::new();
    let mut start = None;
    let mut set_range = |byte, included| {
        if included {
            start = Some(byte);
        } else if let Some(from) = start.take()
            && from < byte
        {
            ranges.push(from..byte);
        }
    };
    // The final empty item closes the scopes still open at the end of the file.
    for item in walk.map(Some).chain([None]) {
        let depth = item.as_ref().map_or(0, |item| item.depth as usize);
        for _ in 0..scopes.len() {
            let Some(scope) = scopes.pop_if(|scope| scope.depth >= depth) else {
                break;
            };
            let included = scopes.last().is_some_and(|parent| parent.included);
            if scope.included != included {
                set_range(scope.end, included);
            }
        }
        let Some(item) = item else { break };
        let node = item.node;
        let included = scopes.last().is_some_and(|scope| scope.included);
        let is_import = is_import_node(node, lang);
        let past_limit = scopes
            .last()
            .is_some_and(|scope| scope.included && depth - scope.depth >= MAX_IMPORT_HOPS);
        if is_import || past_limit {
            if is_import != included {
                set_range(node.start_byte(), is_import);
            }
            scopes.push(ImportScope {
                depth,
                end: node.end_byte(),
                included: is_import,
            });
        }
    }
    ranges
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
