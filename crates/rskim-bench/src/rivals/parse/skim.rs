use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
};

use anyhow::Context;

use super::*;

/// Exclusions for skim holder scores only. Build them from verified truth,
/// before any arm runs. This also excludes rows the arm does not retrieve.
pub struct SkimHolderExclusions<'a>(BTreeSet<(&'a str, u32)>);

impl<'a> SkimHolderExclusions<'a> {
    /// Use source that is already in the verified text universe. A missing
    /// source or a role-oracle error is a harness error, not an arm error.
    #[must_use = "check for holder exclusions before scoring"]
    pub fn for_task(task: &'a tasks::Task<'_>, universe: &TextUniverse) -> anyhow::Result<Self> {
        holder_exclusions(task.holders(), |path| universe.text(path))
    }

    /// Count an excluded row separately. Do not include it in the mean.
    #[must_use]
    pub fn reason(&self, path: &str, line: u32) -> Option<&'static str> {
        self.0
            .contains(&(path, line))
            .then_some("ambiguous top label")
    }
}

pub(in crate::rivals) fn holder_exclusions<'a, 'text>(
    holders: &'a BTreeMap<(String, u32), tasks::Holder>,
    text: impl Fn(&str) -> Option<&'text str>,
) -> anyhow::Result<SkimHolderExclusions<'a>> {
    let mut files = BTreeMap::new();
    let mut excluded = BTreeSet::new();
    for ((path, line), holder) in holders {
        if matches!(holder, tasks::Holder::Span(span) if span.name == "top") {
            excluded.insert((path.as_str(), *line));
            continue;
        }
        let has_top = match files.entry(path) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let source = text(path).context("holder path outside the text universe")?;
                *entry.insert(!tasks::roles(path, source, "top")?.defs.is_empty())
            }
        };
        if has_top {
            excluded.insert((path.as_str(), *line));
        }
    }
    Ok(SkimHolderExclusions(excluded))
}

pub(super) fn parse(
    rows: &mut Rows<'_>,
    sites: &mut Sites<'_>,
    invocation: &Invocation<'_>,
    no_match: bool,
    stderr: &[u8],
) -> Result<bool> {
    if no_match {
        let notice = format!("skim search: no match for {:?} (", invocation.query());
        let valid = std::str::from_utf8(stderr)
            .ok()
            .and_then(|s| s.strip_suffix(")\n"))
            .and_then(|s| s.strip_prefix(&notice))
            .is_some_and(|s| {
                s.split_once(" files searched, ").is_some_and(|(n, rest)| {
                    uint(n).is_some() && rest.strip_suffix(" left out").and_then(uint).is_some()
                })
            });
        if !valid {
            return Err(rows.bad());
        }
        rows.end()?;
        return Ok(true);
    }
    let mut section = None;
    for _ in 0..MAX_OUTPUT_LINES {
        let row = rows.need()?;
        if let Some(total) = row.text.strip_prefix("total: ") {
            let count = total
                .split_once(' ')
                .and_then(|(n, _)| number(n))
                .ok_or_else(|| row.bad())?;
            if !total.contains(", all listed or counted; ") || (count as usize) < sites.items.len()
            {
                return Err(row.bad());
            }
            rows.end()?;
            return Ok(false);
        }
        if section.is_none()
            && let Some(def) = row.text.strip_prefix("def ")
        {
            definition(rows, sites, invocation.class(), row, def)?;
        } else if let Some(header) = Section::from_header(row.text) {
            section = Some(header);
        } else if no_definition(row.text) || notice(row.text) {
            // Bare-identifier notices state counts, not sites.
        } else if let Some(section) = section {
            if section.compact {
                compact(sites, row, section.calls)?;
            } else {
                listed(sites, row, section.calls)?;
            }
        } else {
            return Err(row.bad());
        }
    }
    Err(rows.bad())
}

/// Both versions give counts or a miss, never a definition site.
fn no_definition(text: &str) -> bool {
    if text == "def: none in labelled files" {
        return true;
    }
    unread_macro_counts(text).is_some()
}

fn unread_macro_counts(text: &str) -> Option<(u32, u32)> {
    let counts = text.strip_prefix("def: none found; ")?;
    let (blocks, tail) = counts.split_once(' ')?;
    let blocks = number(blocks)?;
    let tail = tail.strip_prefix(if blocks == 1 {
        "macro block in "
    } else {
        "macro blocks in "
    })?;
    let (files, tail) = tail.split_once(' ')?;
    let files = number(files)?;
    let expected = if files == 1 {
        "file not read"
    } else {
        "files not read"
    };
    (files <= blocks && tail == expected).then_some((blocks, files))
}

fn notice(text: &str) -> bool {
    text.strip_prefix("note: ").is_some_and(|s| !s.is_empty())
        || text
            .strip_prefix("not listed: ")
            .is_some_and(|s| s.ends_with(" (--limit N lists more)"))
        || text
            .strip_prefix("other: ")
            .is_some_and(|s| s.ends_with(" lines (--all lists them)"))
}

#[derive(Clone, Copy)]
struct Section {
    calls: bool,
    compact: bool,
}
impl Section {
    fn from_header(text: &str) -> Option<Self> {
        let (role, tail) = text.split_once(": ")?;
        if !matches!(role, "calls" | "refs" | "unlabelled") {
            return None;
        }
        let (count, tail) = tail.split_once(' ')?;
        number(count)?;
        let tail = tail
            .strip_prefix("line in ")
            .or_else(|| tail.strip_prefix("lines in "))?;
        let (files, tail) = tail.split_once(' ')?;
        number(files)?;
        let (_, tail) = tail
            .strip_prefix("files")
            .or_else(|| tail.strip_prefix("file"))
            .map(|rest| (files, rest))?;
        let compact = tail == " (line numbers only; --full adds the text)";
        (tail.is_empty() || compact).then_some(Self {
            calls: role == "calls",
            compact,
        })
    }
}

fn definition(
    rows: &mut Rows<'_>,
    sites: &mut Sites<'_>,
    class: Class,
    row: Row<'_>,
    def: &str,
) -> Result<()> {
    let (path, ((first, last), line, is_body)) = split(sites, row, def, false, |_, tail| {
        let (head, preview) = tail.split_once(':')?;
        let (range_text, name) = head
            .split_once(" (name at ")
            .map_or((head, None), |(r, n)| (r, Some(n)));
        let (first, last) = range(range_text)?;
        let line = match name {
            Some(n) => number(n.strip_suffix(')')?)?,
            None => first,
        };
        let body = preview.is_empty() && name.is_none() && class == Class::Lookup;
        (first <= line && line <= last && (body || preview.starts_with(' '))).then_some((
            (first, last),
            line,
            body,
        ))
    })?;
    let delivered_at = if is_body {
        definition_body(rows, first, last)?
    } else {
        None
    };
    let mut item = sites.site(&path, line, row)?;
    item.span = Some(Span {
        first,
        last,
        delivered_at,
    });
    sites.push(item, row)
}

fn definition_body(rows: &mut Rows<'_>, first: u32, last: u32) -> Result<Option<usize>> {
    let count = last - first + 1;
    for shown in 0..count.min(200) {
        let row = rows.need()?;
        let marker =
            format!("[skim] lines elided beyond {shown} of {count} — use skim FILE --symbol NAME");
        if row.text == marker {
            return Ok(None);
        }
    }
    if count > 200 {
        return Err(rows.bad());
    }
    Ok(Some(rows.index))
}

fn listed(sites: &mut Sites<'_>, row: Row<'_>, calls: bool) -> Result<()> {
    let (path, (line, body)) = split(sites, row, row.text, false, |_, tail| {
        let (line, body) = tail.split_once(": ")?;
        Some((number(line)?, body))
    })?;
    let mut item = sites.site(&path, line, row)?;
    if calls {
        let (holder, tail) = body
            .strip_prefix('[')
            .and_then(|s| s.split_once("] "))
            .ok_or_else(|| row.bad())?;
        if holder.is_empty() {
            return Err(row.bad());
        }
        item.holder = Some(if holder == "top" {
            Holder::Module
        } else {
            Holder::Name(holder.to_owned())
        });
        if let Some(rest) = tail.strip_prefix("(def ") {
            item.assignment = Some(
                rest.split_once(") ")
                    .and_then(|(n, _)| number(n))
                    .ok_or_else(|| row.bad())?,
            );
        }
    }
    sites.push(item, row)
}

fn compact(sites: &mut Sites<'_>, row: Row<'_>, calls: bool) -> Result<()> {
    let (path, (assignment, lines)) = split(sites, row, row.text, true, |assignment, tail| {
        let list = tail.strip_prefix(' ').unwrap_or(tail);
        (assignment.is_none() || calls).then_some(())?;
        // The first number is enough to identify a candidate split. The
        // entire list is validated when it is emitted below.
        number(list.split(',').next()?)?;
        Some((assignment, list))
    })?;
    for line in lines.split(',').take(MAX_RECORDS + 1) {
        let mut item = sites.site(&path, number(line).ok_or_else(|| row.bad())?, row)?;
        item.assignment = assignment;
        sites.push(item, row)?;
    }
    Ok(())
}

/// Paths can have colons and compact-group suffixes. The universe and the
/// record grammar must agree on exactly one interpretation.
fn split<'a, T>(
    sites: &Sites<'_>,
    row: Row<'_>,
    text: &'a str,
    compact: bool,
    decode: impl Fn(Option<u32>, &'a str) -> Option<T>,
) -> Result<(Cow<'a, str>, T)> {
    let mut found = None;
    let bound = MAX_PATH_BYTES * 4 + 32;
    for (at, _) in text.match_indices(':').take_while(|(at, _)| *at <= bound) {
        let left = &text[..at];
        let tail = &text[at + 1..];
        let suffix = left
            .rsplit_once(" (def ")
            .filter(|_| compact)
            .and_then(|(path, rest)| Some((path, Some(number(rest.strip_suffix(')')?)?))));
        for (raw, assignment) in [(left, None)].into_iter().chain(suffix) {
            if let Some(value) = decode(assignment, tail)
                && let Some(path) = unquote(raw)
                && sites.accepts(&path)
                && found.replace((path, value)).is_some()
            {
                return Err(row.bad());
            }
        }
    }
    found.ok_or_else(|| row.bad())
}

/// Invert skim's `quote_path` (search text view). Retain the universe's
/// lossy non-UTF-8 key convention. Do not interpret an escape as a separator.
fn unquote(raw: &str) -> Option<Cow<'_, str>> {
    if !raw.starts_with('"') {
        return Some(Cow::Borrowed(raw));
    }
    let mut inner = raw.strip_prefix('"')?.strip_suffix('"')?.bytes();
    let mut bytes = Vec::new();
    for _ in 0..=MAX_PATH_BYTES {
        let Some(next) = inner.next() else {
            return Some(Cow::Owned(String::from_utf8_lossy(&bytes).into_owned()));
        };
        bytes.push(match next {
            b'"' => return None,
            b'\\' => match inner.next()? {
                b'n' => b'\n',
                b'r' => b'\r',
                b't' => b'\t',
                b'"' => b'"',
                b'\\' => b'\\',
                a @ b'0'..=b'3' => {
                    let b = inner.next()?.checked_sub(b'0').filter(|&n| n < 8)?;
                    let c = inner.next()?.checked_sub(b'0').filter(|&n| n < 8)?;
                    (a - b'0') * 64 + b * 8 + c
                }
                _ => return None,
            },
            b => b,
        });
    }
    None
}
