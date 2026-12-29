//! Opt-in parse of Rust macro bodies that consist of plain items.

use std::{collections::HashSet, ops::Range};

use tree_sitter::{InputEdit, Node, Point, Tree};

use crate::{AstWalkConfig, AstWalkIter, Language, Parser, Result};

// Keep extra parse work small even when a file contains many macro calls.
const MAX_FILE_BYTES: usize = 1024 * 1024;
// Each level gets at most one file's worth of slice parses. The copy costs one more.
const MAX_LEVELS: usize = 2;
// The look past one `!` stops here, so a file of comments stays linear.
const MAX_GAP_BYTES: usize = 1024;

/// An opt-in parse and its macro metadata. Use `tree` with the **original**
/// source: the temporary copy is not returned, and all offsets and rows
/// refer to the input, including the ranges of declarations in `tree`.
#[derive(Debug)]
pub struct MacroItemParse {
    pub tree: Tree,
    /// Calls erased from `tree`, in source order.
    pub calls: Vec<MacroItemCall>,
    /// Ranges of brace macro calls left opaque, in source order.
    /// If a walk is cut, this lists only the calls the walk reached.
    pub not_read: Vec<Range<usize>>,
    /// Bytes of the slices and the copy, even if a try fails. Excludes the first
    /// parse. The copy counts once, also if it needs a second parse because the
    /// reuse of the first tree gives an error.
    pub extra_bytes: usize,
}

/// Original tokens of one replaced macro invocation. The last path component
/// is a call; the other components are references.
#[derive(Debug)]
pub struct MacroItemCall {
    pub name: String,
    pub name_bytes: Range<usize>,
    pub path_tokens: Vec<Range<usize>>,
    /// Entire invocation from the start of its path through the closing brace.
    pub byte_range: Range<usize>,
}

struct MacroBlock {
    call: MacroItemCall,
    path: Range<usize>,
    bang: Range<usize>,
    braces: Range<usize>,
}

impl MacroBlock {
    fn body(&self) -> Range<usize> {
        self.braces.start + 1..self.braces.end - 1
    }

    fn blank(&self, copy: &mut [u8]) -> Option<()> {
        for range in [
            self.path.clone(),
            self.bang.clone(),
            self.braces.start..self.braces.start + 1,
            self.braces.end - 1..self.braces.end,
        ] {
            for byte in copy.get_mut(range)? {
                if !is_line_end(*byte) {
                    *byte = b' ';
                }
            }
        }
        Some(())
    }
}

type SyntaxIssue = (u16, bool, Range<usize>);

fn syntax_issue(node: Node<'_>) -> Option<SyntaxIssue> {
    (node.is_error() || node.is_missing())
        .then(|| (node.kind_id(), node.is_missing(), node.byte_range()))
}

/// Parse normally, then expose plain Rust items in brace macros at item sites.
/// This does not expand macros or evaluate configuration. Other languages
/// get an ordinary parse with no macro metadata.
///
/// # Errors
/// Returns the error from the first parse. If an extra parse cannot prove
/// the repair is safe, it leaves the affected blocks opaque.
pub fn parse_macro_items(parser: &mut Parser, source: &str) -> Result<MacroItemParse> {
    let mut parsed = MacroItemParse {
        tree: parser.parse(source)?,
        calls: Vec::new(),
        not_read: Vec::new(),
        extra_bytes: 0,
    };
    if parser.language() == Language::Rust && may_hold_blocks(&parsed.tree, source) {
        read_blocks(parser, &mut parsed, source);
    }
    Ok(parsed)
}

/// Whether the walk can find a brace macro call. The walk visits each node, so
/// this cheap test leaves out most files. `false` must be certain: a tree with
/// no error has only space and comments between the path, the `!` and the `{`
/// of a call.
fn may_hold_blocks(tree: &Tree, source: &str) -> bool {
    let bytes = source.as_bytes();
    // Error recovery can put other text between `!` and `{`.
    tree.root_node().has_error()
        || source
            .match_indices('!')
            .any(|(at, _)| may_end_macro_path(&bytes[..at]) && may_open_brace(&bytes[at + 1..]))
}

/// Whether the `!` after `before` can follow a macro path: a name, space or
/// the end of a comment.
fn may_end_macro_path(before: &[u8]) -> bool {
    // `//!` and `/*!` open a comment.
    if before.ends_with(b"//") || before.ends_with(b"/*") {
        return false;
    }
    // Of the ASCII marks, only `_` ends a name and only `/` ends a comment.
    before
        .last()
        .is_some_and(|&byte| matches!(byte, b'_' | b'/') || !byte.is_ascii_punctuation())
}

/// Whether `{` can be the first token of `rest`.
fn may_open_brace(rest: &[u8]) -> bool {
    let mut at = 0;
    while at < MAX_GAP_BYTES {
        match &rest[at..] {
            [] => return false,
            [b' ' | b'\t'..=b'\r', ..] => at += 1,
            [b'/', b'/', comment @ ..] => {
                let mut near = comment.iter().take(MAX_GAP_BYTES);
                let Some(end) = near.position(|&byte| byte == b'\n') else {
                    return true;
                };
                at += 2 + end + 1;
            }
            // A block comment can hide the brace.
            [b'/', b'*', ..] => return true,
            // The grammar can read a control byte or a byte outside ASCII as
            // space.
            [byte, ..] => return *byte == b'{' || !byte.is_ascii_graphic(),
        }
    }
    true
}

/// Find the brace macros at item sites and repair `parsed` if that is safe.
fn read_blocks(parser: &mut Parser, parsed: &mut MacroItemParse, source: &str) {
    let mut old_issues = HashSet::new();
    let mut pending = Vec::new();
    let complete = walk_complete(parsed.tree.root_node(), |node, _| {
        old_issues.extend(syntax_issue(node));
        pending.extend(macro_block(node, source, 0));
    });
    // Until the final tree is accepted, only the first tree's ranges count.
    parsed.not_read = pending
        .iter()
        .map(|block| block.call.byte_range.clone())
        .collect();
    if !complete || pending.is_empty() || source.len() > MAX_FILE_BYTES {
        return;
    }

    let mut applied = Vec::new();
    let mut unread = Vec::new();
    for _ in 0..MAX_LEVELS {
        let level_limit = parsed.extra_bytes + source.len();
        for block in std::mem::take(&mut pending) {
            let body = block.body();
            let Some(slice) = source.get(body.clone()) else {
                return;
            };
            if !charge(&mut parsed.extra_bytes, slice.len(), level_limit) {
                return;
            }
            // `charge` limits bytes, not time: error recovery costs the square
            // of a body's length. A body with an error is not read in any case.
            let scan = parser
                .parse_clean(slice)
                .map_or(SliceScan::NotItems, |tree| {
                    scan_slice(tree.root_node(), source, body.start)
                });
            match scan {
                SliceScan::Items(nested) => {
                    pending.extend(nested);
                    applied.push(block);
                }
                SliceScan::NotItems => unread.push(block.call.byte_range),
                SliceScan::Cut => return,
            }
        }
    }
    if applied.is_empty() {
        return;
    }

    let mut copy = source.as_bytes().to_vec();
    if applied.iter().any(|block| block.blank(&mut copy).is_none()) {
        return;
    }
    let Ok(copy) = String::from_utf8(copy) else {
        return;
    };
    if parse_copy(parser, parsed, source, &copy, &old_issues) {
        parsed.calls = applied.into_iter().map(|block| block.call).collect();
        parsed
            .calls
            .sort_unstable_by_key(|call| call.byte_range.start);
        unread.extend(pending.into_iter().map(|block| block.call.byte_range));
        unread.sort_unstable_by_key(|range| range.start);
        parsed.not_read = unread;
    }
}

enum SliceScan {
    Items(Vec<MacroBlock>),
    NotItems,
    Cut,
}

fn scan_slice(root: Node<'_>, source: &str, offset: usize) -> SliceScan {
    if root.has_error() {
        return SliceScan::NotItems;
    }
    let mut has_item = false;
    let mut items_only = true;
    let mut nested = Vec::new();
    let complete = walk_complete(root, |node, depth| {
        if depth == 1 && node.is_named() {
            let item = is_item(node.kind());
            has_item |= item;
            items_only &= item || is_item_extra(node);
        }
        // The grammar accepts `static ref` for macro input, but Rust does not.
        if node.kind() == "ref" && node.parent().is_some_and(|p| p.kind() == "static_item") {
            items_only = false;
        }
        nested.extend(macro_block(node, source, offset));
    });
    if !complete {
        SliceScan::Cut
    } else if has_item && items_only {
        SliceScan::Items(nested)
    } else {
        SliceScan::NotItems
    }
}

fn is_item(kind: &str) -> bool {
    // The Rust grammar admits statements at the file root. Keep only items.
    matches!(
        kind,
        "const_item"
            | "macro_definition"
            | "mod_item"
            | "foreign_mod_item"
            | "struct_item"
            | "union_item"
            | "enum_item"
            | "type_item"
            | "function_item"
            | "function_signature_item"
            | "impl_item"
            | "trait_item"
            | "associated_type"
            | "use_declaration"
            | "extern_crate_declaration"
            | "static_item"
    )
}

fn is_item_extra(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "attribute_item"
            | "inner_attribute_item"
            | "line_comment"
            | "block_comment"
            | "macro_invocation"
    ) || node.kind() == "expression_statement"
        && node
            .named_child(0)
            .is_some_and(|child| child.kind() == "macro_invocation")
}

fn macro_block(node: Node<'_>, source: &str, offset: usize) -> Option<MacroBlock> {
    if node.kind() != "macro_invocation" {
        return None;
    }
    let mut parent = node.parent()?;
    if parent.kind() == "expression_statement" {
        parent = parent.parent()?;
    }
    if !matches!(parent.kind(), "source_file" | "declaration_list") {
        return None;
    }

    let tokens = node.child(node.child_count().checked_sub(1)?)?;
    let open = tokens.child(0)?;
    let close = tokens.child(tokens.child_count().checked_sub(1)?)?;
    if tokens.kind() != "token_tree"
        || open.kind() != "{"
        || close.kind() != "}"
        || open.is_missing()
        || close.is_missing()
    {
        return None;
    }
    let path = node.child_by_field_name("macro")?;
    let bang = node
        .children(&mut node.walk())
        .take(AstWalkConfig::DEFAULT_MAX_NODES as usize)
        .find(|child| child.kind() == "!" && !child.is_missing())?;
    let name = path.child_by_field_name("name").unwrap_or(path);
    let shifted = |range: Range<usize>| range.start + offset..range.end + offset;
    let name_bytes = shifted(name.byte_range());
    let mut path_tokens = Vec::new();
    walk_complete(path, |part, _| {
        let kind = part.kind();
        if part != name
            && part.child_count() == 0
            && (kind.ends_with("identifier") || matches!(kind, "crate" | "self" | "super"))
        {
            path_tokens.push(shifted(part.byte_range()));
        }
    });
    Some(MacroBlock {
        call: MacroItemCall {
            name: source.get(name_bytes.clone())?.to_owned(),
            name_bytes,
            path_tokens,
            byte_range: shifted(node.byte_range()),
        },
        path: shifted(path.byte_range()),
        bang: shifted(bang.byte_range()),
        braces: shifted(open.start_byte()..close.end_byte()),
    })
}

fn walk_complete(root: Node<'_>, mut visit: impl FnMut(Node<'_>, u32)) -> bool {
    let cap = AstWalkConfig::default();
    let probe = AstWalkConfig {
        max_nodes: cap.max_nodes + 1,
        ..cap
    };
    let mut complete = true;
    for (index, item) in AstWalkIter::new(root.walk(), probe).enumerate() {
        if index >= cap.max_nodes as usize {
            return false;
        }
        if item.depth + 1 == cap.max_depth && item.node.child_count() > 0 {
            complete = false;
        }
        visit(item.node, item.depth);
    }
    complete
}

fn charge(used: &mut usize, bytes: usize, limit: usize) -> bool {
    let Some(total) = used.checked_add(bytes).filter(|&total| total <= limit) else {
        return false;
    };
    *used = total;
    true
}

fn is_line_end(byte: u8) -> bool {
    matches!(byte, b'\r' | b'\n')
}

/// Parse `copy` with the first tree as the old tree, so that only the changed
/// parts cost a new parse. `None` means that the caller must parse `copy` from
/// the start: a first tree with an error is not reused, and error recovery
/// never sees a reused tree. `copy` must have the length and the line ends of
/// `source`.
fn parse_from_first(parser: &mut Parser, first: &Tree, source: &str, copy: &str) -> Option<Tree> {
    if first.root_node().has_error() {
        return None;
    }
    let mut old = first.clone();
    edit_changed_bytes(&mut old, source.as_bytes(), copy.as_bytes());
    let tree = parser.parse_from(copy, Some(&old)).ok()?;
    (!tree.root_node().has_error()).then_some(tree)
}

/// Give `tree` one edit for each run of bytes that differs. No run holds a
/// line end, so no byte, row or column of the tree moves.
fn edit_changed_bytes(tree: &mut Tree, source: &[u8], copy: &[u8]) {
    let mut line_start = 0;
    for (row, line) in source.split_inclusive(|&byte| byte == b'\n').enumerate() {
        let mut run = None;
        // The one step past the line closes a run at the end of the source.
        for column in 0..=line.len() {
            let differs = column < line.len() && copy.get(line_start + column) != line.get(column);
            if differs {
                run.get_or_insert(column);
            } else if let Some(start) = run.take() {
                tree.edit(&same_length_edit(line_start, row, start..column));
            }
        }
        line_start += line.len();
    }
}

/// The edit that replaces the bytes at `columns` of one row with as many bytes.
fn same_length_edit(line_start: usize, row: usize, columns: Range<usize>) -> InputEdit {
    let end = line_start + columns.end;
    let end_position = Point::new(row, columns.end);
    InputEdit {
        start_byte: line_start + columns.start,
        old_end_byte: end,
        new_end_byte: end,
        start_position: Point::new(row, columns.start),
        old_end_position: end_position,
        new_end_position: end_position,
    }
}

/// Replace the first tree only after all checks pass. A cut walk cannot
/// prove the copy has no new ERROR or MISSING nodes.
fn parse_copy(
    parser: &mut Parser,
    parsed: &mut MacroItemParse,
    source: &str,
    copy: &str,
    old_issues: &HashSet<SyntaxIssue>,
) -> bool {
    if copy.len() != source.len()
        || source
            .bytes()
            .zip(copy.bytes())
            .any(|(before, after)| before != after && (is_line_end(before) || is_line_end(after)))
        || !charge(
            &mut parsed.extra_bytes,
            copy.len(),
            (MAX_LEVELS + 1) * source.len(),
        )
    {
        return false;
    }
    let Some(tree) =
        parse_from_first(parser, &parsed.tree, source, copy).or_else(|| parser.parse(copy).ok())
    else {
        return false;
    };
    let mut new_issue = false;
    let complete = walk_complete(tree.root_node(), |node, _| {
        new_issue |= syntax_issue(node).is_some_and(|issue| !old_issues.contains(&issue));
    });
    if !complete || new_issue {
        return false;
    }
    parsed.tree = tree;
    true
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn assert_bad_copy_keeps_first_tree(source: &str, copy: &str) {
        let mut parser = Parser::new(Language::Rust).unwrap();
        let tree = parser.parse(source).unwrap();
        let mut issues = HashSet::new();
        assert!(walk_complete(tree.root_node(), |node, _| issues
            .extend(syntax_issue(node))));
        let first = tree.root_node().to_sexp();
        let mut parsed = MacroItemParse {
            tree,
            calls: vec![],
            not_read: vec![],
            extra_bytes: 0,
        };

        assert!(!parse_copy(&mut parser, &mut parsed, source, copy, &issues));
        assert_eq!(parsed.tree.root_node().to_sexp(), first);
    }

    /// The result of the walk on each file, with no text test before it.
    fn ungated(parser: &mut Parser, source: &str) -> MacroItemParse {
        let mut parsed = MacroItemParse {
            tree: parser.parse(source).unwrap(),
            calls: vec![],
            not_read: vec![],
            extra_bytes: 0,
        };
        read_blocks(parser, &mut parsed, source);
        parsed
    }

    fn lists(parsed: &MacroItemParse) -> (String, Vec<String>, Vec<Range<usize>>, usize) {
        (
            parsed.tree.root_node().to_sexp(),
            parsed
                .calls
                .iter()
                .map(|call| format!("{call:?}"))
                .collect(),
            parsed.not_read.clone(),
            parsed.extra_bytes,
        )
    }

    /// The source, whether the text test asks for the walk, and the number of
    /// blocks that the walk reads or reports.
    fn assert_gate(source: &str, walks: bool, blocks: usize) {
        let mut parser = Parser::new(Language::Rust).unwrap();
        let tree = parser.parse(source).unwrap();
        assert_eq!(may_hold_blocks(&tree, source), walks, "{source:?}");

        let gated = parse_macro_items(&mut parser, source).unwrap();
        let full = ungated(&mut parser, source);
        assert_eq!(lists(&gated), lists(&full), "{source:?}");
        assert_eq!(
            gated.calls.len() + gated.not_read.len(),
            blocks,
            "{source:?}"
        );
    }

    #[test]
    fn text_test_keeps_each_brace_macro() {
        for source in [
            "foo! { fn a() {} }",
            "foo!{ fn a() {} }",
            "foo!\n{ fn a() {} }",
            "foo!\r\n\t\x0c{ fn a() {} }",
            "foo!\u{a0}{ fn a() {} }",
            "foo! // why\n { fn a() {} }",
            "foo! //! why\n // and\n { fn a() {} }",
            "foo! /* why */ { fn a() {} }",
            "foo /* why */! { fn a() {} }",
            "foo/**/!{ fn a() {} }",
            "foo ! { fn a() {} }",
            "foo_! { fn a() {} }",
            "r#match! { fn a() {} }",
            "caf\u{e9}! { fn a() {} }",
            "a::b! { fn a() {} }",
            "mod m { foo! { fn a() {} } }",
            "const BROKEN: u8 = ;\nfoo! { fn a() {} }",
            "//! Read this!\nfoo! { fn a() {} }",
        ] {
            assert_gate(source, true, 1);
        }
        let long = format!("foo!{}{{ fn a() {{}} }}", " ".repeat(MAX_GAP_BYTES + 1));
        assert_gate(&long, true, 1);
        let comments = format!("foo!{}{{ fn a() {{}} }}", "// c\n".repeat(MAX_GAP_BYTES));
        assert_gate(&comments, true, 1);
    }

    #[test]
    fn text_test_leaves_out_files_with_no_brace_macro() {
        for source in [
            "macro_rules! x { () => {} }",
            "fn f() { let _ = x != { 1 }; }",
            "//! Module docs.\n//!\n//! { more }\nfn a() {}\n",
            "/*! Docs */\nfn a() {}",
            "// Stop!\n// Then go.\nfn a() {}",
            "fn f() { println!(\"{}!\", 1); }",
            "fn f(x: bool) -> bool { !x }",
            "const S: &str = \"!{\";",
            "const S: &str = \"!/keep\";",
            "const S: &str = \"Stop! /tmp\";",
            "fn f(x: bool) -> bool { (!{ x }) }",
        ] {
            assert_gate(source, false, 0);
        }
    }

    /// A false "maybe" costs a walk and changes nothing.
    #[test]
    fn text_in_a_string_or_a_comment_only_costs_the_walk() {
        assert_gate("const S: &str = \"name!{\";", true, 0);
        assert_gate("// call it as name!{}\nfn a() {}", true, 0);
    }

    #[test]
    fn a_tree_with_an_error_gets_the_walk() {
        assert_gate("const BROKEN: u8 = ;", true, 0);
    }

    #[test]
    fn bad_copy_length_keeps_the_first_tree() {
        assert_bad_copy_keeps_first_tree("wrap! { fn kept() {} }\n", "fn kept() {}\n");
    }

    #[test]
    fn moved_line_end_keeps_the_first_tree() {
        let source = "wrap! {\r\nfn kept() {} }\n";
        let copy = "        \nfn kept() {}  \n";
        assert_eq!(copy.len(), source.len());
        assert_bad_copy_keeps_first_tree(source, copy);
    }

    /// What `parse_copy` blanks in a source with no text between the `!` and
    /// the `{` of each call.
    fn blanked(source: &str, calls: &[MacroItemCall]) -> String {
        let mut copy = source.as_bytes().to_vec();
        for call in calls {
            let open = call.byte_range.start + source[call.byte_range.clone()].find('{').unwrap();
            let close = call.byte_range.end - 1;
            for byte in &mut copy[call.byte_range.start..=open] {
                if !is_line_end(*byte) {
                    *byte = b' ';
                }
            }
            copy[close] = b' ';
        }
        String::from_utf8(copy).unwrap()
    }

    /// All that a reader can get from each node, in walk order.
    fn shape(tree: &Tree) -> Vec<String> {
        let mut cursor = tree.walk();
        let mut shape = Vec::new();
        for _ in 0..tree.root_node().descendant_count() {
            let node = cursor.node();
            shape.push(format!(
                "{} {:?} {:?} {:?} {:?} {} {}",
                node.kind_id(),
                node.byte_range(),
                (node.start_position(), node.end_position()),
                cursor.field_name(),
                (node.is_named(), node.is_extra()),
                (node.is_error() || node.is_missing()),
                node.child_count(),
            ));
            if cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() && cursor.goto_parent() {}
        }
        shape
    }

    fn assert_reuse_matches_fresh(source: &str, calls: usize) {
        let mut parser = Parser::new(Language::Rust).unwrap();
        let first = parser.parse(source).unwrap();
        assert!(!first.root_node().has_error(), "{source:?}");
        let parsed = parse_macro_items(&mut parser, source).unwrap();
        assert_eq!(parsed.calls.len(), calls, "{source:?}");
        let copy = blanked(source, &parsed.calls);

        let reused = parse_from_first(&mut parser, &first, source, &copy);
        let fresh = parser.parse(&copy).unwrap();
        assert!(reused.is_some(), "no reuse: {source:?}");
        let reused = reused.unwrap();
        assert_eq!(shape(&reused), shape(&fresh), "{source:?}");
        assert_eq!(shape(&parsed.tree), shape(&fresh), "{source:?}");
    }

    #[test]
    fn a_parse_from_the_first_tree_equals_a_fresh_parse() {
        for (source, calls) in [
            ("wrap! { fn a() {} }\n", 1),
            (
                "wrap! { fn a() {} }\nfn mid() {}\nwrap! {\n    struct B;\n}\nwrap! { const C: u8 = 1; }\n",
                3,
            ),
            (
                "outer! {\n    inner! {\n        fn a() {}\n    }\n    fn b() {}\n}\n",
                2,
            ),
            (
                "struct S;\nimpl S {\n    wrap! { fn a(&self) {} }\n}\nmod m {\n    wrap! { fn b() {} }\n}\n",
                2,
            ),
            (
                "fn x() {}\r\nwrap! {\r\n    fn a() {}\r\n}\r\nfn y() {}\r\n",
                1,
            ),
            (
                "const S: &str = \"caf\u{e9} \u{1f600}\"; caf\u{e9}::wrap! { fn a() {} } fn z() {}\n",
                1,
            ),
            (
                "const A: &str = r#\"}\"#; /* 1 /* 2 */ */\nwrap! {\n    /* 3 /* 4 */ { */\n    const B: &str = r##\"\n}\"# \"##;\n}\nconst C: &str = r\"!{\"; /* 5 /* } */ */\n",
                1,
            ),
            ("wrap!{fn a(){}}", 1),
            ("wrap!{fn a(){}}\nfn mid() {}\nwrap!{fn z(){}}", 2),
        ] {
            assert_reuse_matches_fresh(source, calls);
        }
    }

    /// A subtree that the parse took from the first tree keeps its node ids.
    #[test]
    fn a_parse_from_the_first_tree_takes_the_unchanged_parts() {
        let source = "fn kept() { one(); two(); }\nfn gap() {}\nwrap! { fn a() {} }\n";
        let copy = "fn kept() { one(); two(); }\nfn gap() {}\n        fn a() {}  \n";
        let statement = |tree: &Tree| {
            let function = tree.root_node().child(0).unwrap();
            let body = function.child_by_field_name("body").unwrap();
            body.named_child(0).unwrap().id()
        };
        let mut parser = Parser::new(Language::Rust).unwrap();
        let first = parser.parse(source).unwrap();

        let reused = parse_from_first(&mut parser, &first, source, copy).unwrap();

        assert_eq!(statement(&reused), statement(&first));
    }

    #[test]
    fn a_first_tree_with_an_error_is_not_reused() {
        let source = "const BROKEN: u8 = ;\nwrap! { fn a() {} }\n";
        let copy = "const BROKEN: u8 = ;\n        fn a() {}  \n";
        let mut parser = Parser::new(Language::Rust).unwrap();
        let first = parser.parse(source).unwrap();

        assert!(parse_from_first(&mut parser, &first, source, copy).is_none());
        assert_eq!(
            parse_macro_items(&mut parser, source).unwrap().calls.len(),
            1
        );
    }

    /// A copy that does not parse cleanly is parsed again from the start.
    #[test]
    fn a_reused_tree_with_an_error_is_thrown_away() {
        let source = "fn kept() {}\nwrap! { fn a() {} }\n";
        let copy = "fn kept() {}\nwrap! { fn a(  {} }\n";
        let mut parser = Parser::new(Language::Rust).unwrap();
        let first = parser.parse(source).unwrap();

        assert!(parse_from_first(&mut parser, &first, source, copy).is_none());
    }

    /// Bodies that are not items. Each one costs time with the square of its
    /// length when its parse runs to the end.
    fn bodies_with_an_error() -> [(&'static str, String); 8] {
        let numbers: String = (0..20_000).map(|i| format!("0x{i:02x}, ")).collect();
        let names: String = (0..20_000).map(|i| format!("Name{i}, ")).collect();
        let rows: String = (0..10_000)
            .map(|i| format!("0x{i:02x} => Op{i},\n"))
            .collect();
        let quotes = "'a 'b ".repeat(20_000);
        [
            ("numbers", numbers.clone()),
            ("names", names),
            ("rows", rows),
            ("quotes", quotes.clone()),
            ("dollars", "$ a ".repeat(80_000)),
            ("item, then numbers", format!("fn a() {{}} {numbers}")),
            ("quotes in a function", format!("fn a() {{ {quotes} }}")),
            (
                "clean items, then numbers",
                format!("{}{numbers}", "struct A;\n".repeat(2_000)),
            ),
        ]
    }

    #[test]
    fn a_body_with_an_error_stops_its_parse() {
        let mut parser = Parser::new(Language::Rust).unwrap();
        for (name, body) in bodies_with_an_error() {
            assert!(parser.parse_clean(&body).is_none(), "{name}");
        }
    }

    /// Each node in source order, with no recursion: some trees are very deep.
    fn nodes(tree: &Tree) -> Vec<(u16, Range<usize>, u32)> {
        let mut cursor = tree.walk();
        let mut found = Vec::new();
        loop {
            let node = cursor.node();
            found.push((node.kind_id(), node.byte_range(), cursor.depth()));
            if cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return found;
                }
            }
        }
    }

    /// Short tokens give the most parse steps for each byte. A pattern in a
    /// parameter list also has a second reading that ends in an error, while
    /// the first one stays clean: that must not stop the parse.
    #[test]
    fn a_clean_dense_body_is_never_stopped() {
        let mut parser = Parser::new(Language::Rust).unwrap();
        for body in [
            "struct A;".repeat(3_000),
            "fn f((b, c): (u8, u8), &d: &u8) {}".repeat(500),
            "a!();".repeat(4_000),
            ";".repeat(20_000),
            format!("fn f() {{ {} }}", "a<b;".repeat(4_000)),
            format!("fn f() {{ {} }}", "a::<b>();".repeat(2_000)),
            format!("fn f() {{ {} }}", "(a) - b; {} *c; || d;".repeat(1_000)),
            format!("fn f() {{ let _ = {}x; }}", "&".repeat(10_000)),
            format!("fn f() {{ let _ = 1{}; }}", "+1".repeat(10_000)),
            format!("type T = {}u8{};", "A<".repeat(3_000), ">".repeat(3_000)),
            format!("const A: [u8; 9] = [{}];", "0,".repeat(20_000)),
            format!("/*{}*/ fn f() {{}}", "x ".repeat(100_000)),
        ] {
            let tree = parser.parse_clean(&body).unwrap();
            let head = &body[..40.min(body.len())];
            assert!(!tree.root_node().has_error(), "{head}");
            let plain = parser.parse(&body).unwrap();
            assert!(nodes(&tree) == nodes(&plain), "{head}");
            assert_eq!(parser.stopped_parses, 0, "{head}");
        }
    }

    #[test]
    fn each_block_with_an_error_stops_only_its_own_parse() {
        let numbers: String = (0..2_000).map(|i| format!("{i}, ")).collect();
        let flat = format!("table! {{ {numbers} }}");
        let inner = format!("inner! {{ {numbers} }}");
        let source = format!("{flat}\nouter! {{ fn kept() {{}} {inner} }}\n");
        let mut parser = Parser::new(Language::Rust).unwrap();

        let parsed = parse_macro_items(&mut parser, &source).unwrap();

        // One stop for each table, none for the long clean body around the second.
        assert_eq!(parser.stopped_parses, 2);
        assert_eq!(parsed.calls.len(), 1);
        let unread: Vec<_> = parsed.not_read.iter().map(|r| &source[r.clone()]).collect();
        assert_eq!(unread, [flat, inner]);
    }
}
