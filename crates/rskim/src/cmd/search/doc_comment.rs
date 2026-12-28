//! Word evidence from one verified tree. A group passes through transparent
//! nodes and syntax wrappers. Other code ends the group.

use std::ops::Range;

use rskim_core::{AstWalkConfig, Declaration, Language};
use tree_sitter::{Node, Tree};

use super::classifier::is_comment_kind;
use super::matcher::name_holds_word;
use super::rank::MAX_WORDS;
use super::scan::clip_line;

const MAX_COMMENT_LINES: usize = 40;
const MAX_COMMENT_BYTES: usize = 4_096;
const LINT_ORDERS: &[&str] = &["eslint-disable", "@ts-ignore", "rustfmt::skip"];
const BYTE_ORDER_MARK: &[u8] = "\u{feff}".as_bytes();
const _: () = assert!(MAX_WORDS <= u16::BITS as usize);

pub(super) fn word_mask(words: &[&str], text: &str) -> u16 {
    debug_assert!(words.len() <= MAX_WORDS);
    #[cfg(test)]
    record_work(0, text.len(), words.len());
    words.iter().enumerate().fold(0, |bits, (index, word)| {
        if name_holds_word(text, word) {
            bits | (1 << index)
        } else {
            bits
        }
    })
}

/// Map comments to declarations in the pre-order of the existing declaration walk.
/// The forward grouping pass runs as the cursor yields nodes. A group stays lazy
/// until it reaches an eligible declaration; wrapper siblings reuse its mask.
pub(super) fn word_masks(
    tree: &Tree,
    source: &str,
    lang: Language,
    decls: &[Declaration],
    words: &[&str],
    eligible: impl Fn(&Declaration) -> bool,
) -> Vec<u16> {
    let mut masks = vec![0; decls.len()];
    let mut next = 0;
    let cap = AstWalkConfig::default();
    let mut comments = Comments::default();
    let mut cursor = tree.walk();
    let mut depth = 0;
    'walk: for _ in 0..cap.max_nodes {
        debug_assert!(depth < cap.max_depth as usize);
        let Some(decl) = decls.get(next) else {
            break;
        };
        #[cfg(test)]
        record_work(1, 0, 0);
        let node = cursor.node();
        let range = node.byte_range();
        let kind = node.kind();
        let matched = |decl: &Declaration| decl.byte_range == range && decl.kind == kind;
        let end = if matched(decl) {
            next + decls[next..]
                .iter()
                .take_while(|decl| matched(decl))
                .count()
        } else {
            next
        };
        let group = if lang == Language::Python {
            None
        } else {
            comments.visit(node, kind, depth, lang, source)
        };
        if end > next && decls[next..end].iter().any(&eligible) {
            let bits = if lang == Language::Python {
                python_docstring(node, source)
                    .map_or(0, |text| Evidence::default().read(text, words, false))
            } else {
                group.map_or(0, |id| comments.groups[id].bits(source, words))
            };
            masks[next..end].fill(bits);
        }
        next = end;
        let Some(upcoming) = decls.get(next) else {
            break;
        };
        // A subtree with no declarations cannot affect a group outside it.
        if upcoming.byte_range.start < range.end && cursor.goto_first_child() {
            depth += 1;
            continue;
        }
        let ascend_limit = depth;
        for ascent in 0..=ascend_limit {
            if cursor.goto_next_sibling() {
                depth = ascend_limit - ascent;
                continue 'walk;
            }
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    debug_assert_eq!(
        next,
        decls.len(),
        "the declaration list comes from the same tree"
    );
    masks
}

#[derive(Default)]
struct Comments {
    frames: Vec<Frame>,
    groups: Vec<Group>,
    last_comment_row: Option<usize>,
}

#[derive(Default)]
struct Frame {
    pending: Option<usize>,
    first_child: Option<(usize, usize)>,
    wrapper: Option<(Wrapper, usize)>,
}

impl Comments {
    fn visit(
        &mut self,
        node: Node<'_>,
        kind: &str,
        depth: usize,
        lang: Language,
        source: &str,
    ) -> Option<usize> {
        self.frames.truncate(depth);
        let mut frame = Frame::default();
        let mut attached = None;
        if let Some(parent) = self.frames.last_mut() {
            // A wrapper at the same byte does not put code before its first child.
            let inherited = parent
                .first_child
                .take()
                .filter(|&(start, _)| start == node.start_byte())
                .map(|(_, id)| id);
            if is_comment_kind(kind) {
                let start = node.start_position();
                let first_on_row =
                    self.last_comment_row != Some(start.row) && first_on_row(node, source);
                self.last_comment_row = Some(start.row);
                let inner = lang == Language::Rust
                    && matches!(kind, "line_comment" | "block_comment")
                    && node.child_by_field_name("inner").is_some();
                let previous = parent.pending.take();
                if first_on_row && !inner {
                    let id = previous
                        .filter(|&id| self.groups[id].touches(start.row))
                        .or(inherited)
                        .unwrap_or_else(|| {
                            self.groups.push(Group::default());
                            self.groups.len() - 1
                        });
                    self.groups[id].append(node, source);
                    parent.pending = Some(id);
                } else if !inner
                    && let Some(id) = previous.filter(|&id| self.groups[id].last_row == start.row)
                {
                    // Code on this row has already taken the group, so only its comments
                    // or attributes come before. A later comment gives no words.
                    self.groups[id].last_row = last_row(node);
                    parent.pending = Some(id);
                }
            } else if !node.is_missing() {
                let touching = parent
                    .pending
                    .take()
                    .filter(|&id| self.groups[id].touches(node.start_position().row))
                    .or(inherited);
                if transparent(kind, lang) {
                    if let Some(id) = touching {
                        self.groups[id].continue_through(node);
                    }
                    parent.pending = touching;
                } else {
                    attached = touching;
                    if let Some((wrapper, id)) = parent.wrapper {
                        if wrapper == Wrapper::GoDecl && kind == "(" {
                            // A comment above a grouped declaration does not touch its members.
                            parent.wrapper = None;
                        } else if wrapper.accepts(kind) {
                            attached = Some(id);
                        }
                    }
                    frame.first_child = attached.map(|id| (node.start_byte(), id));
                    frame.wrapper = Wrapper::of(kind, lang).zip(attached);
                }
            }
        }
        self.frames.push(frame);
        attached
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wrapper {
    Declaration,
    Binding,
    GoDecl,
}

impl Wrapper {
    fn of(kind: &str, lang: Language) -> Option<Self> {
        match (lang, kind) {
            (Language::TypeScript | Language::JavaScript, "export_statement")
            | (Language::TypeScript, "ambient_declaration") => Some(Self::Declaration),
            (
                Language::TypeScript | Language::JavaScript,
                "lexical_declaration" | "variable_declaration",
            ) => Some(Self::Binding),
            (Language::Go, "type_declaration" | "const_declaration" | "var_declaration") => {
                Some(Self::GoDecl)
            }
            _ => None,
        }
    }

    fn accepts(self, kind: &str) -> bool {
        match self {
            Self::Declaration => matches!(
                kind,
                "ambient_declaration"
                    | "lexical_declaration"
                    | "variable_declaration"
                    | "function_declaration"
                    | "function_signature"
                    | "generator_function_declaration"
                    | "class_declaration"
                    | "abstract_class_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
                    | "type_alias_declaration"
            ),
            Self::Binding => kind == "variable_declarator",
            Self::GoDecl => matches!(kind, "type_spec" | "const_spec" | "var_spec"),
        }
    }
}

fn transparent(kind: &str, lang: Language) -> bool {
    matches!(
        (lang, kind),
        (Language::Rust, "attribute_item")
            | (Language::TypeScript | Language::JavaScript, "decorator")
    )
}

fn first_on_row(node: Node<'_>, source: &str) -> bool {
    let start = node.start_byte();
    let column = node.start_position().column;
    let prefix = &source.as_bytes()[start - column..start];
    #[cfg(test)]
    record_work(0, prefix.len(), 0);
    let prefix = if start == column {
        prefix.strip_prefix(BYTE_ORDER_MARK).unwrap_or(prefix)
    } else {
        prefix
    };
    prefix.iter().all(u8::is_ascii_whitespace)
}

fn last_row(node: Node<'_>) -> usize {
    let end = node.end_position();
    end.row - usize::from(end.column == 0 && end.row > node.start_position().row)
}

#[derive(Default)]
struct Group {
    spans: Vec<Range<usize>>,
    rows: usize,
    last_row: usize,
    after_transparent: bool,
    cached: Option<u16>,
}

impl Group {
    fn touches(&self, next: usize) -> bool {
        self.last_row + 1 == next || (self.after_transparent && next == self.last_row)
    }

    fn continue_through(&mut self, node: Node<'_>) {
        self.last_row = last_row(node);
        self.after_transparent = true;
    }

    fn append(&mut self, node: Node<'_>, source: &str) {
        self.last_row = last_row(node);
        self.after_transparent = false;
        if self.rows < MAX_COMMENT_LINES {
            self.rows += self.last_row - node.start_position().row + 1;
            let mut range = node.byte_range();
            if node.end_position().row == self.last_row {
                let tail = &source.as_bytes()[range.end..];
                range.end += if tail.starts_with(b"\r\n") {
                    2
                } else {
                    usize::from(tail.starts_with(b"\n"))
                };
            }
            self.spans.push(range);
        }
    }

    fn bits(&mut self, source: &str, words: &[&str]) -> u16 {
        *self.cached.get_or_insert_with(|| {
            let mut evidence = Evidence::default();
            self.spans.iter().fold(0, |bits, span| {
                bits | evidence.read(&source[span.clone()], words, true)
            })
        })
    }
}

fn python_docstring<'a>(node: Node<'_>, source: &'a str) -> Option<&'a str> {
    if !matches!(node.kind(), "function_definition" | "class_definition") {
        return None;
    }
    #[cfg(test)]
    record_work(node.child_count(), 0, 0);
    let body = node.child_by_field_name("body")?;
    let statement = body.named_children(&mut body.walk()).find(|node| {
        #[cfg(test)]
        record_work(1, 0, 0);
        node.kind() != "comment"
    })?;
    if statement.kind() != "expression_statement" {
        return None;
    }
    #[cfg(test)]
    record_work(statement.child_count(), 0, 0);
    let mut cursor = statement.walk();
    let mut expressions = statement
        .named_children(&mut cursor)
        .filter(|node| node.kind() != "comment");
    let string = expressions.next()?;
    if string.kind() != "string" || expressions.next().is_some() {
        return None;
    }
    let mut cursor = string.walk();
    let mut children = string.named_children(&mut cursor);
    let start = children.next()?;
    let opener = source.get(start.byte_range())?;
    if start.kind() != "string_start"
        || !matches!(
            opener.trim_end_matches(['\'', '"']),
            "" | "r" | "R" | "u" | "U"
        )
    {
        return None;
    }
    for child in children {
        #[cfg(test)]
        record_work(1, 0, 0);
        match child.kind() {
            "interpolation" => return None,
            "string_end" if !child.is_missing() => {
                return source.get(start.end_byte()..child.start_byte());
            }
            _ => {}
        }
    }
    None
}

struct Evidence {
    bytes: usize,
    lines: usize,
}

impl Default for Evidence {
    fn default() -> Self {
        Self {
            bytes: MAX_COMMENT_BYTES,
            lines: MAX_COMMENT_LINES,
        }
    }
}

impl Evidence {
    fn read(&mut self, text: &str, words: &[&str], is_comment: bool) -> u16 {
        if self.bytes == 0 || self.lines == 0 {
            return 0;
        }
        let clipped;
        let kept = if text.len() > self.bytes {
            clipped = clip_line(text, self.bytes).0;
            complete_prefix(text, &clipped)
        } else {
            text
        };
        self.bytes = self.bytes.saturating_sub(text.len());
        #[cfg(test)]
        record_work(0, kept.len(), 0);
        let mut bits = 0;
        for line in kept.split_inclusive('\n').take(self.lines) {
            self.lines -= 1;
            if !is_comment || !lint_order(line) {
                bits |= word_mask(words, line);
            }
        }
        bits
    }
}

/// Do not let a partial word at a byte cut become a new piece of evidence.
fn complete_prefix<'a>(text: &str, kept: &'a str) -> &'a str {
    if !text[kept.len()..]
        .chars()
        .next()
        .is_some_and(char::is_alphanumeric)
    {
        return kept;
    }
    let end = kept.trim_end_matches(char::is_alphanumeric).len();
    &kept[..end]
}

fn lint_order(line: &str) -> bool {
    let text = line
        .trim_start_matches(|ch: char| ch.is_whitespace() || matches!(ch, '/' | '*' | '#' | '-'));
    LINT_ORDERS.iter().any(|order| text.starts_with(order))
}

#[cfg(test)]
thread_local! {
    pub(super) static COMMENT_WORK: std::cell::Cell<(usize, usize, usize)> = const { std::cell::Cell::new((0, 0, 0)) };
}

#[cfg(test)]
fn record_work(nodes: usize, bytes: usize, tests: usize) {
    COMMENT_WORK.with(|work| {
        let (before_nodes, before_bytes, before_tests) = work.get();
        work.set((
            before_nodes + nodes,
            before_bytes + bytes,
            before_tests + tests,
        ));
    });
}
