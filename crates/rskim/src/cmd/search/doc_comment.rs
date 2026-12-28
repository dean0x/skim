//! Word evidence from one verified tree. A group passes through transparent
//! nodes and syntax wrappers. Other code ends the group.

use std::ops::Range;

use rskim_core::{AstWalkConfig, Declaration, Language};
use tree_sitter::{Node, Tree};

use super::classifier::is_comment_kind;
use super::matcher::name_tokens;
use super::rank::MAX_WORDS;
use super::scan::clip_line;

const MAX_COMMENT_LINES: usize = 40;
const MAX_COMMENT_BYTES: usize = 4_096;
const BYTE_ORDER_MARK: &[u8] = "\u{feff}".as_bytes();
const _: () = assert!(MAX_WORDS <= u16::BITS as usize);

pub(super) fn word_mask(words: &[&str], text: &str) -> u16 {
    debug_assert!(words.len() <= MAX_WORDS);
    #[cfg(test)]
    record_work(0, text.len(), words.len());
    let mut bits = 0;
    for token in name_tokens(text) {
        for (index, word) in words.iter().enumerate() {
            if token.eq_ignore_ascii_case(word) {
                bits |= 1 << index;
            }
        }
    }
    bits
}

pub(super) struct CommentEvidence<'tree> {
    pub matches: Vec<CommentMatch>,
    pub c_functions: Vec<CommentedFunction<'tree>>,
}

pub(super) struct CommentedFunction<'tree> {
    pub node: Node<'tree>,
    pub name: Node<'tree>,
    pub comment: CommentMatch,
}

#[derive(Clone, Copy, Default)]
pub(super) struct CommentMatch {
    pub mask: u16,
    pub limited: bool,
}

/// Map comments in declaration order. Wrapper siblings reuse the same mask.
/// C-family function sites supplement the core declarations only in this view.
pub(super) fn word_masks<'tree>(
    tree: &'tree Tree,
    source: &str,
    lang: Language,
    decls: &[Declaration],
    words: &[&str],
    eligible: impl Fn(&Declaration) -> bool,
) -> CommentEvidence<'tree> {
    let mut evidence = CommentEvidence {
        matches: vec![CommentMatch::default(); decls.len()],
        c_functions: Vec::new(),
    };
    let c_family = matches!(lang, Language::C | Language::Cpp);
    let mut next = 0;
    let cap = AstWalkConfig::default();
    let mut comments = Comments::default();
    let mut cursor = tree.walk();
    let mut depth = 0;
    'walk: for _ in 0..cap.max_nodes {
        #[cfg(test)]
        record_work(1, 0, 0);
        let node = cursor.node();
        let range = node.byte_range();
        let kind = node.kind();
        let count = decls[next..]
            .iter()
            .take_while(|decl| decl.byte_range == range && decl.kind == kind)
            .count();
        let here = &decls[next..next + count];
        let reads_doc = here.iter().any(&eligible) && (!c_family || !is_c_type_use(node, kind));
        let group = if lang == Language::Python {
            None
        } else {
            comments.visit(
                node,
                kind,
                depth,
                lang,
                source,
                reads_doc || kind == "export_statement",
            )
        };
        let mut comment_match = || {
            group.map_or_else(CommentMatch::default, |id| {
                comments.evidence.groups[id].evidence(source, words)
            })
        };
        if reads_doc {
            evidence.matches[next..next + count].fill(if lang == Language::Python {
                python_docstring(node, source).map_or_else(CommentMatch::default, |text| {
                    Evidence::default().read(text, words, false)
                })
            } else {
                comment_match()
            });
        } else if c_family
            && kind == "function_definition"
            && group.is_some()
            && let Some(name) = c_function_name(node)
            && let comment @ CommentMatch { mask: 1.., .. } = comment_match()
        {
            evidence.c_functions.push(CommentedFunction {
                node,
                name,
                comment,
            });
        }
        next += count;
        if !c_family && next == decls.len() {
            break;
        }
        // A subtree without sites cannot affect a group outside it.
        let has_sites = decls
            .get(next)
            .is_some_and(|decl| decl.byte_range.start < range.end)
            || c_family && c_declaration_container(kind);
        if has_sites && depth + 1 < cap.max_depth as usize && cursor.goto_first_child() {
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
    evidence
}

fn is_c_type_use(node: Node<'_>, kind: &str) -> bool {
    matches!(
        kind,
        "struct_specifier" | "class_specifier" | "union_specifier" | "enum_specifier"
    ) && node
        .child_by_field_name("body")
        .is_none_or(|body| body.is_missing())
}

fn c_declaration_container(kind: &str) -> bool {
    matches!(
        kind,
        "translation_unit"
            | "declaration_list"
            | "field_declaration_list"
            | "namespace_definition"
            | "linkage_specification"
            | "template_declaration"
            | "class_specifier"
            | "struct_specifier"
            | "union_specifier"
            | "preproc_if"
            | "preproc_ifdef"
            | "preproc_elif"
            | "preproc_elifdef"
            | "preproc_else"
    )
}

/// Follow only the declarator spine, never a parameter, type, or initializer.
fn c_function_name(node: Node<'_>) -> Option<Node<'_>> {
    const MAX_DECLARATOR_HOPS: usize = 12;
    let body = node.child_by_field_name("body")?;
    if body.kind() != "compound_statement" || body.is_missing() {
        return None;
    }
    let mut name = node.child_by_field_name("declarator")?;
    let mut is_function = false;
    for _ in 0..MAX_DECLARATOR_HOPS {
        name = match name.kind() {
            "identifier" | "field_identifier" => {
                return (is_function && !name.is_missing()).then_some(name);
            }
            "function_declarator" | "pointer_declarator" => {
                is_function = name.kind() == "function_declarator";
                name.child_by_field_name("declarator")?
            }
            "reference_declarator" => {
                is_function = false;
                name.named_child(0)?
            }
            "parenthesized_declarator" => name.named_child(0)?,
            "qualified_identifier" => name.child_by_field_name("name")?,
            _ => return None,
        };
    }
    None
}

#[derive(Default)]
struct Comments {
    frames: Vec<Frame>,
    evidence: Groups,
}

#[derive(Default)]
struct Groups {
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
        read_header: bool,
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
                self.evidence
                    .visit_comment(parent, node, inherited, lang, source);
            } else if !node.is_missing() {
                let touching = parent
                    .pending
                    .take()
                    .filter(|&id| self.evidence.groups[id].touches(node.start_position().row))
                    .or(inherited);
                if transparent(node, kind, lang) {
                    self.evidence.continue_group(parent, node, touching);
                } else {
                    attached = self.evidence.attach_code(
                        parent,
                        node,
                        kind,
                        touching,
                        read_header.then_some(source),
                        lang,
                    );
                    if !matches!(
                        (lang, kind),
                        (Language::C | Language::Cpp, "function_definition")
                    ) {
                        frame.first_child = attached.map(|id| (node.start_byte(), id));
                    }
                    if attached.is_some() {
                        frame.wrapper =
                            Wrapper::of(node, kind, lang, source, parent.wrapper).zip(attached);
                    }
                }
            }
        }
        self.frames.push(frame);
        attached
    }
}

impl Groups {
    fn insert(&mut self, group: Group) -> usize {
        let id = self.groups.len();
        self.groups.push(group);
        id
    }

    fn visit_comment(
        &mut self,
        parent: &mut Frame,
        node: Node<'_>,
        inherited: Option<usize>,
        lang: Language,
        source: &str,
    ) {
        let row = node.start_position().row;
        let opens_group = self.last_comment_row != Some(row) && first_on_row(node, source);
        self.last_comment_row = Some(row);
        let previous = parent.pending.take();
        if lang == Language::Rust && node.child_by_field_name("inner").is_some() {
            return;
        }
        if opens_group {
            let id = previous
                .filter(|&id| self.groups[id].touches(row))
                .or(inherited)
                .unwrap_or_else(|| self.insert(Group::default()));
            self.groups[id].append(node, source);
            parent.pending = Some(id);
        } else if let Some(id) = previous.filter(|&id| self.groups[id].last_row == row) {
            // A later comment on the row keeps the group but gives no words.
            self.groups[id].last_row = last_row(node);
            parent.pending = Some(id);
        }
    }

    fn continue_group(&mut self, parent: &mut Frame, node: Node<'_>, touching: Option<usize>) {
        if let Some(id) = touching {
            self.groups[id].continue_through(node);
        }
        parent.pending = touching;
    }

    fn attach_code(
        &mut self,
        parent: &mut Frame,
        node: Node<'_>,
        kind: &str,
        touching: Option<usize>,
        header_source: Option<&str>,
        lang: Language,
    ) -> Option<usize> {
        let wrapper_group = match parent.wrapper {
            Some((Wrapper::GoDecl, _)) if kind == "(" => {
                // The outer comment does not touch members of a Go declaration group.
                parent.wrapper = None;
                None
            }
            Some((wrapper, id)) if wrapper.accepts(kind) => Some(id),
            _ => None,
        };
        let outer = touching.or(wrapper_group);
        header_source
            .and_then(|source| annotation_gap(node, lang, source, outer.map(|id| &self.groups[id])))
            .map(|group| self.insert(group))
            .or(outer)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wrapper {
    Declaration,
    Binding,
    GoDecl,
    CTypedef,
    CppTemplate,
    RubyModifier,
    RubyArguments,
}

impl Wrapper {
    fn of(
        node: Node<'_>,
        kind: &str,
        lang: Language,
        source: &str,
        parent: Option<(Self, usize)>,
    ) -> Option<Self> {
        match (lang, kind) {
            (Language::C | Language::Cpp, "type_definition") => Some(Self::CTypedef),
            (Language::Cpp, "template_declaration") => Some(Self::CppTemplate),
            (Language::Ruby, "call") if ruby_modifier(node, source) => Some(Self::RubyModifier),
            (Language::Ruby, "argument_list")
                if matches!(parent, Some((Self::RubyModifier, _))) =>
            {
                Some(Self::RubyArguments)
            }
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
            Self::CTypedef => matches!(
                kind,
                "struct_specifier" | "union_specifier" | "enum_specifier" | "class_specifier"
            ),
            Self::CppTemplate => Self::CTypedef.accepts(kind) || kind == "function_definition",
            Self::RubyModifier => kind == "argument_list",
            Self::RubyArguments => matches!(kind, "method" | "singleton_method"),
        }
    }
}

fn ruby_modifier(node: Node<'_>, source: &str) -> bool {
    node.child_by_field_name("receiver").is_none()
        && node
            .child_by_field_name("method")
            .and_then(|method| source.get(method.byte_range()))
            .is_some_and(|name| {
                matches!(name, "private" | "protected" | "public" | "module_function")
            })
}

fn annotation_kind(kind: &str, lang: Language) -> bool {
    matches!(
        (lang, kind),
        (Language::TypeScript | Language::JavaScript, "decorator")
            | (Language::Java, "annotation" | "marker_annotation")
            | (Language::Kotlin, "annotation")
    )
}

fn transparent(node: Node<'_>, kind: &str, lang: Language) -> bool {
    match (lang, kind) {
        (Language::Rust, "attribute_item") => true,
        (Language::Kotlin, "annotated_expression") => {
            // The Kotlin grammar can parse adjacent annotation arguments as a separate expression.
            node.named_child(0)
                .zip(node.named_child(1))
                .is_some_and(|(annotation, arguments)| {
                    annotation.kind() == "annotation"
                        && arguments.kind() == "parenthesized_expression"
                        && annotation.end_byte() == arguments.start_byte()
                        && arguments.end_byte() == node.end_byte()
                })
        }
        _ => annotation_kind(kind, lang),
    }
}

/// Inspect only the declaration prefix. Stop at the first keyword or name.
fn annotation_gap(
    node: Node<'_>,
    lang: Language,
    source: &str,
    outer: Option<&Group>,
) -> Option<Group> {
    if !matches!(
        lang,
        Language::Java | Language::Kotlin | Language::JavaScript | Language::TypeScript
    ) {
        return None;
    }
    const MAX_HEADER_NODES: usize = 64;
    let mut left = MAX_HEADER_NODES;
    let mut header = Header {
        lang,
        source,
        outer,
        last: outer.map(|group| group.last_row),
        group: None,
        saw_annotation: false,
    };
    let mut cursor = node.walk();
    for child in node.children(&mut cursor).take(MAX_HEADER_NODES) {
        left = left.checked_sub(1)?;
        if child.kind() == "modifiers" {
            let mut cursor = child.walk();
            for modifier in child.children(&mut cursor).take(left) {
                left -= 1;
                header.visit(modifier, true);
            }
        } else if !header.visit(child, false) {
            return header
                .group
                .filter(|group| group.touches(child.start_position().row));
        }
    }
    None
}

struct Header<'a> {
    lang: Language,
    source: &'a str,
    outer: Option<&'a Group>,
    last: Option<usize>,
    group: Option<Group>,
    saw_annotation: bool,
}

impl Header<'_> {
    fn visit(&mut self, node: Node<'_>, modifier: bool) -> bool {
        let kind = node.kind();
        let row = node.start_position().row;
        if self.last.is_some_and(|last| last != row && last + 1 != row) {
            self.group = None;
            self.outer = None;
            self.last = None;
        }
        let annotation = annotation_kind(kind, self.lang);
        if annotation || !is_comment_kind(kind) && modifier {
            self.saw_annotation |= annotation;
            if let Some(group) = &mut self.group {
                group.continue_through(node);
            }
        } else if !is_comment_kind(kind) {
            return false;
        } else if self.saw_annotation && first_on_row(node, self.source) {
            let group = self.group.get_or_insert_with(|| {
                // Copy only after a comment joins the prefix. Keep one evidence cap.
                self.outer.map_or_else(Group::default, Group::without_cache)
            });
            group.append(node, self.source);
        } else if let Some(group) = self.group.as_mut().filter(|group| group.last_row == row) {
            group.last_row = last_row(node);
        }
        self.last = Some(last_row(node));
        true
    }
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
    cached: Option<CommentMatch>,
    omitted_span: bool,
}

impl Group {
    fn without_cache(&self) -> Self {
        Self {
            spans: self.spans.clone(),
            rows: self.rows,
            last_row: self.last_row,
            after_transparent: self.after_transparent,
            cached: None,
            omitted_span: self.omitted_span,
        }
    }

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
        } else {
            self.omitted_span = true;
        }
    }

    fn evidence(&mut self, source: &str, words: &[&str]) -> CommentMatch {
        *self.cached.get_or_insert_with(|| {
            let mut evidence = Evidence::default();
            let mut result = CommentMatch {
                limited: self.omitted_span,
                ..CommentMatch::default()
            };
            for span in &self.spans {
                let part = evidence.read(&source[span.clone()], words, true);
                result.mask |= part.mask;
                result.limited |= part.limited;
            }
            result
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
    fn read(&mut self, text: &str, words: &[&str], is_comment: bool) -> CommentMatch {
        if self.bytes == 0 || self.lines == 0 {
            return CommentMatch {
                mask: 0,
                limited: !text.is_empty(),
            };
        }
        let byte_cut = text.len() > self.bytes;
        let clipped;
        let kept = if byte_cut {
            clipped = clip_line(text, self.bytes).0;
            complete_prefix(text, &clipped)
        } else {
            text
        };
        self.bytes = self.bytes.saturating_sub(text.len());
        #[cfg(test)]
        record_work(0, kept.len(), 0);
        let mut end = 0;
        let mut rows = 0;
        for line in kept.split_inclusive('\n').take(self.lines) {
            end += line.len();
            rows += 1;
        }
        self.lines -= rows;
        let limited = byte_cut || end < kept.len();
        let text = &kept[..end];
        let mask = if text.is_empty() || is_comment && skip_comment(text, !limited) {
            0
        } else {
            // Keep the work counter in word tests per row, independent of token passes.
            #[cfg(test)]
            record_work(0, 0, (rows - 1) * words.len());
            word_mask(words, text)
        };
        CommentMatch { mask, limited }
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

fn skip_comment(text: &str, complete: bool) -> bool {
    let (body, block) = if let Some(body) = text.strip_prefix("/*") {
        (body.trim_end().strip_suffix("*/").unwrap_or(body), true)
    } else if let Some(body) = text.strip_prefix("=begin") {
        (body, true)
    } else {
        (text.trim_start_matches(['/', '#', '-']), false)
    };
    let first = body
        .lines()
        .map(|line| line.trim_start_matches(|ch: char| ch.is_whitespace() || block && ch == '*'))
        .find(|line| !line.is_empty());
    first.is_some_and(lint_order) || (complete && disabled_call(text))
}

/// A directive must start the comment and end at a directive separator.
fn lint_order(text: &str) -> bool {
    let end = text
        .find(|ch: char| ch.is_whitespace() || matches!(ch, ':' | '(' | '='))
        .unwrap_or(text.len());
    let (head, tail) = text.split_at(end);
    if standalone_directive(head) {
        return true;
    }
    if matches!(head, "shellcheck" | "clang-format" | "ReSharper") {
        let order = tail
            .split(|ch: char| ch.is_whitespace() || ch == '=')
            .find(|part| !part.is_empty());
        return matches!(
            (head, order),
            (
                "shellcheck",
                Some(
                    "disable" | "enable" | "source" | "source-path" | "shell" | "external-sources"
                )
            ) | ("clang-format", Some("off" | "on"))
                | ("ReSharper", Some("disable" | "restore"))
        );
    }
    if head == "eslint" {
        return tail.contains(':');
    }
    let Some(value) = tail.strip_prefix(':') else {
        return false;
    };
    match head {
        "type" => value
            .trim_start()
            .strip_prefix("ignore")
            .is_some_and(|rest| {
                rest.is_empty() || rest.starts_with(|ch: char| ch.is_whitespace() || ch == '[')
            }),
        "fmt" => matches!(
            value.split_ascii_whitespace().next(),
            Some("off" | "on" | "skip")
        ),
        "pylint" | "mypy" | "pyright" | "pytype" | "ruff" | "isort" | "yapf" | "clippy"
        | "rustfmt" | "rubocop" | "swiftlint" | "swiftformat" => true,
        _ => head.eq_ignore_ascii_case("checkstyle"),
    }
}

fn standalone_directive(head: &str) -> bool {
    matches!(
        head,
        "eslint-disable"
            | "eslint-enable"
            | "eslint-disable-line"
            | "eslint-disable-next-line"
            | "eslint-env"
            | "prettier-ignore"
            | "prettier-ignore-start"
            | "prettier-ignore-end"
            | "biome-ignore"
            | "biome-ignore-all"
            | "biome-ignore-start"
            | "biome-ignore-end"
            | "@ts-ignore"
            | "@ts-expect-error"
            | "@ts-check"
            | "@ts-nocheck"
            | "deno-lint-ignore"
            | "deno-lint-ignore-file"
            | "noqa"
            | "nolint"
            | "NOLINT"
            | "NOLINTNEXTLINE"
            | "NOLINTBEGIN"
            | "NOLINTEND"
            | "noinspection"
            | "ktlint-disable"
            | "ktlint-enable"
    )
}

/// Skip only a bare zero-argument call in an ordinary `//` comment.
fn disabled_call(text: &str) -> bool {
    let Some(name) = text
        .strip_prefix("//")
        .and_then(|body| body.trim().strip_suffix("();"))
    else {
        return false;
    };
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == b'_')
        && bytes.all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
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
