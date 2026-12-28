//! Markdown headings for the transform views and section reads.

use crate::transform::{compute_line_starts, minimal::MAX_AST_DEPTH};
use crate::{DeclScan, Declaration, Result, SkimError};
use std::collections::HashMap;
use tree_sitter::{Node, Tree};

const MAX_MARKDOWN_HEADERS: usize = 10_000;

pub(crate) struct Heading<'a> {
    pub(crate) text: &'a str,
    pub(crate) kind: &'static str,
    level: u32,
    pub(crate) start_row: usize,
    start_byte: usize,
    scope: Option<HeadingScope>,
}

#[derive(Clone, Copy)]
struct HeadingScope {
    id: usize,
    end_row: usize,
}

/// End of a Markdown search holder. The byte bound is exclusive.
#[derive(Clone, Copy)]
pub struct MarkdownSectionEnd {
    pub end_byte: usize,
    pub last_row: usize,
}

pub(crate) struct HeadingWalk<'a> {
    pub(crate) headings: Vec<Heading<'a>>,
    pub(crate) stop: Option<SkimError>,
}

/// Collect headings in source order. Only headings in the level range count
/// against the cap. On a stop, keep the headings already found up to the cap.
pub(crate) fn collect_markdown_headings<'a>(
    source: &'a str,
    tree: &Tree,
    min_level: u32,
    max_level: u32,
) -> HeadingWalk<'a> {
    collect_headings(source, tree, min_level, max_level, false)
}

fn collect_headings<'a>(
    source: &'a str,
    tree: &Tree,
    min_level: u32,
    max_level: u32,
    search_holders: bool,
) -> HeadingWalk<'a> {
    let mut headings = Vec::new();
    let mut stop = None;
    let root = tree.root_node();
    let mut visit_stack = vec![(0_usize, root)];

    // Keep the transform's reverse sibling order and its limit checks.
    for _ in 0..root.descendant_count() {
        let Some((depth, node)) = visit_stack.pop() else {
            break;
        };
        if depth > MAX_AST_DEPTH {
            stop = Some(SkimError::ParseError(format!(
                "Maximum markdown depth exceeded: {} (possible malicious input)",
                MAX_AST_DEPTH
            )));
            break;
        }
        if headings.len() > MAX_MARKDOWN_HEADERS {
            stop = Some(SkimError::ComplexityLimit {
                what: "markdown headers",
                count: headings.len(),
                max: MAX_MARKDOWN_HEADERS,
            });
            break;
        }

        match read_heading(node, source, min_level, max_level) {
            Ok(Some(mut heading)) => {
                if search_holders {
                    heading.scope = heading_scope(node, depth, source.len());
                }
                headings.push(heading);
            }
            Ok(None) => {}
            Err(error) => {
                stop = Some(error);
                break;
            }
        }

        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            visit_stack.push((depth + 1, child));
        }
    }

    headings.truncate(MAX_MARKDOWN_HEADERS);
    // Restore document order and keep the transform's tie order on one row.
    headings.sort_by_key(|heading| heading.start_row);
    HeadingWalk { headings, stop }
}

fn read_heading<'a>(
    node: Node<'_>,
    source: &'a str,
    min_level: u32,
    max_level: u32,
) -> Result<Option<Heading<'a>>> {
    let kind = node.kind();
    let level = match kind {
        "atx_heading" => {
            let mut cursor = node.walk();
            let Some(marker) = node.children(&mut cursor).find(|child| {
                child.kind().starts_with("atx_h") && child.kind().ends_with("_marker")
            }) else {
                return Ok(None);
            };
            marker
                .kind()
                .chars()
                .find(|c| c.is_ascii_digit())
                .and_then(|c| c.to_digit(10))
                .unwrap_or(1)
        }
        "setext_heading" => {
            let mut cursor = node.walk();
            let underline = node.children(&mut cursor).find(|child| {
                matches!(child.kind(), "setext_h1_underline" | "setext_h2_underline")
            });
            if underline.is_some_and(|child| child.kind() == "setext_h2_underline") {
                2
            } else {
                1
            }
        }
        _ => return Ok(None),
    };

    if !(min_level..=max_level).contains(&level) {
        return Ok(None);
    }
    let bytes = source
        .as_bytes()
        .get(node.byte_range())
        .ok_or_else(|| SkimError::ParseError("Markdown heading is outside the source".into()))?;
    let text = std::str::from_utf8(bytes).map_err(|error| {
        let header = if kind == "atx_heading" {
            "header"
        } else {
            "setext header"
        };
        SkimError::ParseError(format!("UTF-8 error in {header}: {error}"))
    })?;

    Ok(Some(Heading {
        text,
        kind,
        level,
        start_row: node.start_position().row,
        start_byte: node.start_byte(),
        scope: None,
    }))
}

fn heading_scope(mut node: Node<'_>, depth: usize, source_len: usize) -> Option<HeadingScope> {
    for _ in 0..depth {
        node = node.parent()?;
        if matches!(node.kind(), "block_quote" | "list_item") {
            // The end can include a prefix on the next row. Only at EOF
            // can the last content row end without a newline.
            let end = node.end_position();
            return Some(HeadingScope {
                id: node.id(),
                end_row: end.row + usize::from(node.end_byte() == source_len && end.column != 0),
            });
        }
    }
    None
}

/// Find Markdown sections in a tree parsed from `source` with [`crate::Parser`].
///
/// A section starts on the heading line. It ends before the next heading at
/// the same or a higher level, or at the file end. Its byte range includes
/// the original line endings, blank lines, and any quote or list prefix.
///
/// An ATX name omits the leading `#` marks and a closing `#` run after a space
/// or tab. It has no carriage returns. A setext name is the first line of the
/// heading. Both names are trimmed and case sensitive. A section has no
/// `container`, so its name does not have a `Parent::Child` form.
///
/// If the heading walk stops, `truncated` is true and `decls` holds only the
/// sections from the headings it found. A missing name then proves nothing
/// about headings in the rest of the file.
#[must_use]
pub fn markdown_sections(tree: &Tree, source: &str) -> DeclScan {
    section_ranges(tree, source, false).0
}

/// Keep the same section ranges for heading selection. If a heading is in
/// a quote or list item, also return container-local ends for search holders.
#[must_use]
pub fn markdown_search_sections(
    tree: &Tree,
    source: &str,
) -> (DeclScan, Option<Vec<MarkdownSectionEnd>>) {
    section_ranges(tree, source, true)
}

fn section_ranges(
    tree: &Tree,
    source: &str,
    search_holders: bool,
) -> (DeclScan, Option<Vec<MarkdownSectionEnd>>) {
    let HeadingWalk { headings, stop } = collect_headings(source, tree, 1, 6, search_holders);
    let mut scan = DeclScan {
        decls: Vec::with_capacity(headings.len()),
        truncated: stop.is_some(),
    };
    if headings.is_empty() {
        return (scan, None);
    }
    let line_starts = compute_line_starts(source.as_bytes());
    let eof_row = line_starts.len() - usize::from(source.ends_with('\n'));
    let bounds = |row| MarkdownSectionEnd {
        end_byte: line_starts.get(row).copied().unwrap_or(source.len()),
        last_row: row - 1,
    };
    let mut next_rows = [eof_row; 6];
    let mut local_next = HashMap::new();
    let mut holder_ends = (!scan.truncated && headings.iter().any(|h| h.scope.is_some()))
        .then(|| Vec::with_capacity(headings.len()));
    for heading in headings.into_iter().rev() {
        let Some(&start_byte) = line_starts.get(heading.start_row) else {
            continue;
        };
        let end = bounds(section_end_row(&heading, &mut next_rows));
        if let Some(ends) = &mut holder_ends {
            let scope_id = heading.scope.map(|s| s.id);
            let rows = local_next
                .entry(scope_id)
                .or_insert_with(|| [heading.scope.map_or(eof_row, |s| s.end_row); 6]);
            ends.push(bounds(section_end_row(&heading, rows)));
        }
        let (name, name_bytes) = heading_name(&heading);
        scan.decls.push(Declaration {
            name,
            name_bytes,
            kind: heading.kind,
            first_row: heading.start_row,
            last_row: end.last_row,
            container: None,
            byte_range: start_byte..end.end_byte,
            scope: None,
        });
    }
    scan.decls.reverse();
    if let Some(ends) = &mut holder_ends {
        ends.reverse();
    }
    (scan, holder_ends)
}

fn section_end_row(heading: &Heading<'_>, next_rows: &mut [usize; 6]) -> usize {
    let level = (heading.level - 1) as usize;
    let next = next_rows[..level]
        .iter()
        .copied()
        .fold(next_rows[level], usize::min);
    next_rows[level] = heading.start_row;
    // Tree-sitter counts LF rows. Bare CR can put two headings on one row.
    next.max(heading.start_row + 1)
}

fn heading_name(heading: &Heading<'_>) -> (String, std::ops::Range<usize>) {
    let line = heading.text.lines().next().unwrap_or_default();
    let atx = heading.kind == "atx_heading";
    let mut text = line.trim_start();
    if atx {
        text = text.trim_start_matches('#');
    }
    let start = heading.start_byte + (line.len() - text.trim_start().len());
    text = text.trim_end();
    if atx {
        let prefix = text.trim_end_matches('#');
        if prefix.ends_with([' ', '\t']) {
            text = prefix;
        }
    }
    let text = text.trim();
    let name = if atx {
        text.replace('\r', "")
    } else {
        text.to_owned()
    };
    (name, start..start + text.len())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]

    use super::*;
    use crate::{Language, Parser};

    fn scan(source: &str) -> DeclScan {
        let mut parser = Parser::new(Language::Markdown).expect("Markdown parser");
        let tree = parser.parse(source).expect("Markdown tree");
        markdown_sections(&tree, source)
    }

    #[test]
    fn atx_name_matches_trimmed_text_but_not_marks_or_other_case() {
        let source = "  ##   Install ###  \r\n\r\n## Keep###\r\n";
        let sections = scan(source);
        let matches = |query| sections.decls.iter().find(|d| d.name == query);

        assert_eq!(
            matches("Install").map(|d| &source[d.name_bytes.clone()]),
            Some("Install")
        );
        for query in ["## Install", "Install ###", "install"] {
            assert!(matches(query).is_none(), "matched {query:?}");
        }
        assert!(matches("Keep###").is_some());
    }

    #[test]
    fn section_keeps_subsections_and_blank_lines_until_a_peer_or_parent() {
        let source = "## Install\r\nBody\r\n### Details\r\nMore\r\n\r\n## Use\r\n\r\n# Other";
        let sections = scan(source);
        let actual: Vec<_> = sections
            .decls
            .iter()
            .map(|d| (d.first_row, d.last_row, &source[d.byte_range.clone()]))
            .collect();

        assert_eq!(
            actual,
            [
                (0, 4, "## Install\r\nBody\r\n### Details\r\nMore\r\n\r\n"),
                (2, 4, "### Details\r\nMore\r\n\r\n"),
                (5, 6, "## Use\r\n\r\n"),
                (7, 7, "# Other"),
            ]
        );
    }

    #[test]
    fn bare_cr_headings_share_one_source_line() {
        let source = "# A\r# B\r";
        let sections = scan(source);
        let mut actual: Vec<_> = sections
            .decls
            .iter()
            .map(|d| {
                (
                    d.name.as_str(),
                    d.first_row,
                    d.last_row,
                    source.get(d.byte_range.clone()),
                )
            })
            .collect();
        actual.sort_unstable_by_key(|&(name, ..)| name);

        assert_eq!(
            actual,
            [("A", 0, 0, Some(source)), ("B", 0, 0, Some(source))]
        );
    }

    #[test]
    fn section_list_includes_setext_quote_and_list_but_not_fence_or_front_matter() {
        let source = "---\n# Front matter\n---\n  Title\nsecond line\n=====\n\n\
                      ```md\n# Fenced\n```\n\n> ## Quoted\n> Body\n\n\
                      - ## Listed\n  Body\n\nNext\n----\n";
        let scan = scan(source);
        let sections: Vec<_> = scan
            .decls
            .iter()
            .map(|d| (d.name.as_str(), d.kind, d.first_row, d.last_row))
            .collect();

        assert_eq!(
            sections,
            [
                ("Title", "setext_heading", 3, 18),
                ("Quoted", "atx_heading", 11, 13),
                ("Listed", "atx_heading", 14, 16),
                ("Next", "setext_heading", 17, 18),
            ]
        );
        for section in &scan.decls {
            assert_eq!(&source[section.name_bytes.clone()], section.name);
            assert_eq!(section.container, None);
        }
        assert!(source[scan.decls[1].byte_range.clone()].starts_with("> ## Quoted\n"));
        assert!(source[scan.decls[2].byte_range.clone()].starts_with("- ## Listed\n"));
        assert!(!scan.truncated);
    }

    #[test]
    fn heading_cap_reports_a_partial_scan_only_when_exceeded() {
        let mut source = "# Heading\n".repeat(10_000);
        let complete = scan(&source);
        assert!(!complete.truncated);
        assert_eq!(complete.decls.len(), 10_000);

        source.push_str("# One more\n");
        let partial = scan(&source);
        assert!(partial.truncated);
        assert_eq!(partial.decls.len(), 10_000);
    }

    #[test]
    fn transform_heading_cap_counts_only_levels_in_the_view() {
        use crate::transform::structure::extract_markdown_headers_with_spans;

        let source = format!("# Title\n{}", "#### Detail\n".repeat(10_001));
        let mut parser = Parser::new(Language::Markdown).expect("Markdown parser");
        let tree = parser.parse(&source).expect("Markdown tree");

        let (text, _, line_map) = extract_markdown_headers_with_spans(&source, &tree, 1, 3)
            .expect("only one heading in range");
        assert_eq!(text, "# Title\n");
        assert_eq!(line_map, [1]);
        assert!(matches!(
            extract_markdown_headers_with_spans(&source, &tree, 1, 6),
            Err(SkimError::ComplexityLimit {
                what: "markdown headers",
                count: 10_001,
                max: 10_000,
            })
        ));
    }
}
