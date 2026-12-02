use super::*;
use crate::scoreboard::oracle::rg_path_cmp;

const EMPTY_TIPS: &[&str] = &[
    "",
    "💡 Tips to improve your search:",
    "  - Try synonyms or related terms (e.g., \"fetch\" instead of \"get\")",
    "  - Use broader terms without AND operators",
    "  - Check spelling of function/class names",
    "  - Remove file type filters to search all files",
    "  - Use exact:false (default) for stemming, or exact:true for precise symbol lookup",
];
const TIP_PREFIX: &str = "💡 Tip: ";

pub(super) fn parse(
    rows: &mut Rows<'_>,
    sites: &mut Sites<'_>,
    root: &Path,
    invocation: &Invocation<'_>,
    stderr: &[u8],
) -> Result<bool> {
    let root = root
        .to_str()
        .filter(|root| root.starts_with('/'))
        .ok_or_else(|| rows.bad())?;
    let prefix = format!("{}/", root.trim_end_matches('/'));
    if invocation.class() == Class::Clash {
        return grep(rows, sites, &prefix, stderr);
    }
    rows.expect(&format!("Pattern: {}", invocation.query()))?;
    rows.expect(&format!("Path: {root}"))?;
    if rows.peek() == Some("No results found.") {
        rows.need()?;
        for tip in EMPTY_TIPS {
            rows.expect(tip)?;
        }
        rows.end()?;
        return Ok(true);
    }
    let mut blocks = 0;
    for _ in 0..=MAX_RECORDS {
        if rows
            .peek()
            .is_some_and(|s| s.is_empty() || s.starts_with("Found "))
        {
            break;
        }
        if blocks == MAX_RECORDS {
            return Err(rows.bad());
        }
        if invocation.class() == Class::Lookup {
            plain(rows, sites, &prefix)?;
        } else {
            outline(rows, sites, &prefix)?;
        }
        blocks += 1;
    }
    skip_blanks(rows);
    let count = rows.need()?;
    let results = count
        .text
        .strip_prefix("Found ")
        .and_then(|s| s.strip_suffix(" search results"))
        .and_then(number)
        .ok_or_else(|| count.bad())?;
    // Outline groups several results in one file block. Its result count
    // cannot validate the number of blocks that the parser read.
    if blocks == 0 || (invocation.class() == Class::Lookup && results as usize != blocks) {
        return Err(count.bad());
    }
    for prefix in ["Total bytes returned: ", "Total tokens returned: "] {
        let row = rows.need()?;
        row.text
            .strip_prefix(prefix)
            .and_then(uint)
            .ok_or_else(|| row.bad())?;
    }
    skip_blanks(rows);
    let tip = rows.need()?;
    if !tip.text.starts_with(TIP_PREFIX) {
        return Err(tip.bad());
    }
    skip_blanks(rows);
    rows.end()?;
    Ok(false)
}

fn skip_blanks(rows: &mut Rows<'_>) {
    for _ in 0..MAX_OUTPUT_LINES {
        if rows.peek() != Some("") {
            break;
        }
        rows.next();
    }
}

fn path<'a>(raw: &'a str, prefix: &str) -> &'a str {
    // Do not canonicalize output paths. Only the harness root is canonical.
    raw.strip_prefix(prefix).unwrap_or_else(|| relative(raw))
}

fn grep(rows: &mut Rows<'_>, sites: &mut Sites<'_>, prefix: &str, stderr: &[u8]) -> Result<bool> {
    if rows.peek().is_none() {
        return if stderr.is_empty() {
            Ok(true)
        } else {
            Err(rows.bad())
        };
    }
    for _ in 0..MAX_RECORDS {
        let Some(row) = rows.next() else {
            break;
        };
        let mut found = None;
        // Colons are legal in a file name. Admit exactly one split that
        // gives a universe key and a positive line number.
        for (at, _) in row
            .text
            .match_indices(':')
            .take_while(|(at, _)| *at <= MAX_PATH_BYTES + prefix.len())
        {
            let file = path(&row.text[..at], prefix);
            if let Some((line, _)) = row.text[at + 1..].split_once(':')
                && let Some(line) = number(line)
                && sites.accepts(file)
                && found.replace((file, line)).is_some()
            {
                return Err(row.bad());
            }
        }
        let (file, line) = found.ok_or_else(|| row.bad())?;
        sites.push(sites.site(file, line, row)?, row)?;
    }
    rows.end()?;
    Ok(false)
}

/// A grep record is exactly one physical line. Keep the original bytes with
/// their site through the sort, even if the last line has no newline.
pub(super) fn order_grep(items: Vec<Item>, stdout: &str) -> Result<(Vec<Item>, Vec<&str>)> {
    let mut lines = stdout.split_inclusive('\n');
    let mut records = Vec::with_capacity(items.len());
    for item in items {
        let line = lines.next().ok_or(ArmError::Parse { byte: stdout.len() })?;
        records.push((item, line));
    }
    if lines.next().is_some() {
        return Err(ArmError::Parse { byte: stdout.len() });
    }
    records.sort_unstable_by(|(a, left), (b, right)| {
        rg_path_cmp(&a.path, &b.path)
            .then(a.line.cmp(&b.line))
            .then_with(|| left.cmp(right))
    });
    Ok(records
        .into_iter()
        .enumerate()
        .map(|(index, (mut item, bytes))| {
            item.stdout_line = index + 1;
            (item, bytes)
        })
        .unzip())
}

fn file<'a>(rows: &mut Rows<'a>, sites: &Sites<'_>, prefix: &str) -> Result<(&'a str, Row<'a>)> {
    let row = rows.need()?;
    let file = row
        .text
        .strip_prefix("File: ")
        .map(|raw| path(raw, prefix))
        .filter(|file| Sites::valid_path(file))
        .ok_or_else(|| row.bad())?;
    if !(sites.contains)(file) {
        return Err(ArmError::PathOutsideUniverse);
    }
    Ok((file, row))
}

fn plain(rows: &mut Rows<'_>, sites: &mut Sites<'_>, prefix: &str) -> Result<()> {
    let (file, header) = file(rows, sites, prefix)?;
    let line = rows.need()?;
    let (first, last) = line
        .text
        .strip_prefix("Lines: ")
        .and_then(range)
        .ok_or_else(|| line.bad())?;
    let fence = rows.need()?;
    if !fence.text.strip_prefix("```").is_some_and(|s| {
        s.len() <= 32
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_+-".contains(&b))
    }) {
        return Err(fence.bad());
    }
    let count = (last - first + 1) as usize;
    if count > MAX_OUTPUT_LINES {
        return Err(line.bad());
    }
    for _ in 0..count {
        rows.need()?;
    }
    let delivered_at = Some(rows.index);
    rows.expect("```")?;
    let mut item = sites.site(file, first, line)?;
    item.span = Some(Span {
        first,
        last,
        delivered_at,
    });
    sites.push(item, header)
}

fn outline(rows: &mut Rows<'_>, sites: &mut Sites<'_>, prefix: &str) -> Result<()> {
    rows.expect("---")?;
    let (file, header) = file(rows, sites, prefix)?;
    rows.expect("")?;
    let mut previous = 0;
    for _ in 0..MAX_OUTPUT_LINES {
        let row = rows.need()?;
        match row.text {
            "" if previous != 0 => return Ok(()),
            "..." => continue,
            text => {
                let line = text
                    .split_once(' ')
                    .and_then(|(n, _)| number(n))
                    .filter(|&n| n > previous)
                    .ok_or_else(|| row.bad())?;
                previous = line;
                sites.push(sites.site(file, line, row)?, row)?;
            }
        }
    }
    Err(header.bad())
}
