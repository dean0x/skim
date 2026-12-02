//! Parse the pinned stdout layouts without opening any path from an arm.

mod fff;
mod probe;
mod skim;

use super::tasks;
pub use fff::has_call_response;
pub use skim::SkimHolderExclusions;
#[cfg(test)]
pub(super) use skim::holder_exclusions;

use std::{fmt, path::Path};

use base64::{Engine, engine::general_purpose::STANDARD};
use rskim_research::clone::CappedOutput;
use serde::Deserialize;

use super::arms::{Arm, Class, Invocation};
use super::tokens::BudgetInput;
use crate::scoreboard::universe::TextUniverse;

const MAX_RECORDS: usize = 20_000;
const MAX_PATH_BYTES: usize = 4_096;
const MAX_BASE64_BYTES: usize = 65_536;
// A physical line can be a header or body line, not a site record.
const MAX_OUTPUT_LINES: usize = 100_000;

type Result<T> = std::result::Result<T, ArmError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArmError {
    Timeout,
    Signal,
    Exit(i32),
    ToolError,
    Parse { byte: usize },
    PathOutsideUniverse,
    OutputCap,
}

impl fmt::Display for ArmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => f.write_str("timeout"),
            Self::Signal => f.write_str("signal"),
            Self::Exit(code) => write!(f, "exit {code}"),
            Self::ToolError => f.write_str("tool error"),
            Self::Parse { byte } => write!(f, "parse error at byte {byte}"),
            Self::PathOutsideUniverse => f.write_str("path outside the universe"),
            Self::OutputCap => f.write_str("output cap"),
        }
    }
}
impl std::error::Error for ArmError {}

#[derive(Debug, PartialEq, Eq)]
pub enum Holder {
    Name(String),
    Module,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Span {
    pub first: u32,
    pub last: u32,
    /// One-based stdout line where all source lines have been delivered.
    pub delivered_at: Option<usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Item {
    pub path: String,
    pub line: u32,
    /// One-based line in the budget input. Probe grep uses sorted records.
    /// fff uses decoded result text.
    pub stdout_line: usize,
    pub span: Option<Span>,
    pub holder: Option<Holder>,
    /// Definition name line in this item's file, if the arm assigned one.
    pub assignment: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Answer {
    pub items: Vec<Item>,
    /// A confirmed no-hit result. A view with only counts is not empty.
    pub empty: bool,
}

/// Keep the sites and the bytes that define their budget positions together.
pub struct Parsed<'a> {
    pub answer: Answer,
    pub budget: BudgetInput<'a>,
}

#[must_use = "keep malformed results out of the scores"]
pub fn parse_output<'a>(
    invocation: &Invocation<'_>,
    canonical_root: &Path,
    universe: &TextUniverse,
    output: &'a CappedOutput,
) -> Result<Parsed<'a>> {
    if output.cap_hit.is_some() {
        return Err(ArmError::OutputCap);
    }
    parse_inner(
        invocation,
        canonical_root,
        |p| universe.contains(p),
        output.status.code(),
        &output.stdout,
        &output.stderr,
    )
}

fn parse_inner<'a>(
    invocation: &Invocation<'_>,
    root: &Path,
    contains: impl Fn(&str) -> bool,
    exit: Option<i32>,
    stdout: &'a [u8],
    stderr: &[u8],
) -> Result<Parsed<'a>> {
    let exit = exit.ok_or(ArmError::Signal)?;
    let arm = invocation.arm();
    let class = invocation.class();
    let empty_exit = match (arm, class) {
        (Arm::Rg | Arm::Skim, _)
        | (Arm::AstGrep, Class::Multi | Class::Clash | Class::NoAnswer) => 1,
        _ => 0,
    };
    if exit != 0 && exit != empty_exit {
        return Err(ArmError::Exit(exit));
    }
    let text = std::str::from_utf8(stdout).map_err(|e| ArmError::Parse {
        byte: e.valid_up_to(),
    })?;
    let mut rows = Rows::new(text)?;
    let mut out = Sites {
        contains: &contains,
        items: Vec::new(),
    };
    let empty = match arm {
        Arm::Rg => rg(&mut rows, &mut out, exit == empty_exit)?,
        Arm::AstGrep => ast_grep(&mut rows, &mut out, class, exit, stderr)?,
        Arm::Probe => probe::parse(&mut rows, &mut out, root, invocation, stderr)?,
        Arm::Skim => skim::parse(&mut rows, &mut out, invocation, exit == empty_exit, stderr)?,
        Arm::Fff => {
            let (empty, text) = fff::parse(&mut rows, &mut out, class)?;
            return Ok(Parsed {
                answer: Answer {
                    items: out.items,
                    empty,
                },
                budget: BudgetInput::Owned(text),
            });
        }
    };
    let (items, budget) = if (arm, class) == (Arm::Probe, Class::Clash) {
        let (items, records) = probe::order_grep(out.items, text)?;
        (items, BudgetInput::Ordered(records))
    } else {
        (out.items, BudgetInput::Physical(stdout))
    };
    Ok(Parsed {
        answer: Answer { items, empty },
        budget,
    })
}

#[derive(Clone, Copy)]
struct Row<'a> {
    text: &'a str,
    index: usize,
    byte: usize,
}
impl Row<'_> {
    fn bad(self) -> ArmError {
        ArmError::Parse { byte: self.byte }
    }
}

struct Rows<'a> {
    lines: std::iter::Peekable<std::str::SplitTerminator<'a, char>>,
    index: usize,
    byte: usize,
    len: usize,
}
impl<'a> Rows<'a> {
    fn new(text: &'a str) -> Result<Self> {
        if let Some((byte, _)) = text.match_indices('\n').nth(MAX_OUTPUT_LINES) {
            return Err(ArmError::Parse { byte });
        }
        Ok(Self {
            lines: text.split_terminator('\n').peekable(),
            index: 0,
            byte: 0,
            len: text.len(),
        })
    }
    fn bad(&self) -> ArmError {
        ArmError::Parse {
            byte: self.byte.min(self.len),
        }
    }
    fn peek(&mut self) -> Option<&'a str> {
        self.lines.peek().copied()
    }
    fn next(&mut self) -> Option<Row<'a>> {
        let text = self.lines.next()?;
        self.index += 1;
        let row = Row {
            text,
            index: self.index,
            byte: self.byte,
        };
        self.byte += text.len() + 1;
        Some(row)
    }
    fn need(&mut self) -> Result<Row<'a>> {
        self.next().ok_or_else(|| self.bad())
    }
    fn expect(&mut self, text: &str) -> Result<()> {
        let row = self.need()?;
        if row.text != text {
            return Err(row.bad());
        }
        Ok(())
    }
    fn end(&mut self) -> Result<()> {
        if self.peek().is_some() {
            Err(self.bad())
        } else {
            Ok(())
        }
    }
}

struct Sites<'a> {
    contains: &'a dyn Fn(&str) -> bool,
    items: Vec<Item>,
}
impl Sites<'_> {
    fn valid_path(path: &str) -> bool {
        path.len() <= MAX_PATH_BYTES
            && !Path::new(path).is_absolute()
            && !path.contains('\0')
            && path.split('/').all(|p| !matches!(p, "" | "." | ".."))
    }
    fn accepts(&self, path: &str) -> bool {
        Self::valid_path(path) && (self.contains)(path)
    }
    fn site(&self, path: &str, line: u32, row: Row<'_>) -> Result<Item> {
        if !self.accepts(path) || line == 0 {
            return Err(row.bad());
        }
        Ok(Item {
            path: path.to_owned(),
            line,
            stdout_line: row.index,
            span: None,
            holder: None,
            assignment: None,
        })
    }
    fn push(&mut self, item: Item, row: Row<'_>) -> Result<()> {
        if self.items.len() >= MAX_RECORDS {
            return Err(row.bad());
        }
        self.items.push(item);
        Ok(())
    }
}

fn number(text: &str) -> Option<u32> {
    uint(text).filter(|&n| n > 0)
}
fn uint(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}
fn range(text: &str) -> Option<(u32, u32)> {
    let (first, last) = text.split_once('-')?;
    let (first, last) = (number(first)?, number(last)?);
    (first <= last).then_some((first, last))
}
fn relative(path: &str) -> &str {
    path.strip_prefix("./").unwrap_or(path)
}

fn json<'a, T: Deserialize<'a>>(row: Row<'a>) -> Result<T> {
    serde_json::from_str(row.text).map_err(|e| ArmError::Parse {
        byte: row.byte + e.column().saturating_sub(1),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase", tag = "type", content = "data")]
enum RgRecord<'a> {
    #[serde(borrow)]
    Begin(RgPath<'a>),
    #[serde(borrow)]
    Match(RgMatch<'a>),
    #[serde(borrow)]
    End(RgPath<'a>),
    Summary {
        stats: RgStats,
    },
}
#[derive(Deserialize)]
struct RgPath<'a> {
    #[serde(borrow)]
    path: WireText<'a>,
}
#[derive(Deserialize)]
struct RgMatch<'a> {
    #[serde(borrow)]
    path: WireText<'a>,
    #[serde(borrow)]
    lines: WireText<'a>,
    line_number: u32,
}
#[derive(Deserialize)]
struct RgStats {
    matched_lines: usize,
    matches: usize,
}
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum WireText<'a> {
    Text(String),
    Bytes(&'a str),
}
impl WireText<'_> {
    fn bytes(self, cap: usize, row: Row<'_>) -> Result<Vec<u8>> {
        match self {
            Self::Text(text) => Ok(text.into_bytes()),
            Self::Bytes(bytes) if bytes.len() <= cap => {
                STANDARD.decode(bytes).map_err(|_| row.bad())
            }
            Self::Bytes(_) => Err(row.bad()),
        }
    }
    fn path(self, row: Row<'_>) -> Result<String> {
        let bytes = self.bytes((MAX_PATH_BYTES + 2).div_ceil(3) * 4, row)?;
        // The universe keys non-UTF-8 names by their lossy decoding (universe.rs).
        Ok(relative(&String::from_utf8_lossy(&bytes)).to_owned())
    }
}

fn rg(rows: &mut Rows<'_>, sites: &mut Sites<'_>, empty: bool) -> Result<bool> {
    let mut open = None;
    for _ in 0..MAX_RECORDS {
        let row = rows.need()?;
        match json(row)? {
            RgRecord::Begin(data) => {
                let path = data.path.path(row)?;
                if open.is_some() || empty || !sites.accepts(&path) {
                    return Err(row.bad());
                }
                open = Some(path);
            }
            RgRecord::Match(data) => {
                let path = data.path.path(row)?;
                if open.as_deref() != Some(&path) {
                    return Err(row.bad());
                }
                data.lines.bytes(MAX_BASE64_BYTES, row)?;
                sites.push(sites.site(&path, data.line_number, row)?, row)?;
            }
            RgRecord::End(data) => {
                if open.take().as_deref() != Some(&data.path.path(row)?) {
                    return Err(row.bad());
                }
            }
            RgRecord::Summary { stats } => {
                if open.is_some()
                    || stats.matched_lines != sites.items.len()
                    || stats.matches < stats.matched_lines
                    || (stats.matches == 0) != empty
                    || sites.items.is_empty() != empty
                {
                    return Err(row.bad());
                }
                rows.end()?;
                return Ok(empty);
            }
        }
    }
    Err(rows.bad())
}

#[derive(Deserialize)]
struct AstMatch {
    file: String,
    range: AstRange,
    text: String,
}
#[derive(Deserialize)]
struct AstRange {
    start: AstLine,
    end: AstLine,
}
#[derive(Deserialize)]
struct AstLine {
    line: u32,
}

fn ast_grep(
    rows: &mut Rows<'_>,
    sites: &mut Sites<'_>,
    class: Class,
    exit: i32,
    stderr: &[u8],
) -> Result<bool> {
    if rows.peek().is_none() {
        if stderr.is_empty() && (class == Class::Lookup || exit == 1) {
            return Ok(true);
        }
        return Err(rows.bad());
    }
    if exit != 0 {
        return Err(rows.bad());
    }
    for _ in 0..MAX_RECORDS {
        let Some(row) = rows.next() else {
            return Ok(false);
        };
        let hit: AstMatch = json(row)?;
        let first = hit
            .range
            .start
            .line
            .checked_add(1)
            .ok_or_else(|| row.bad())?;
        let last = hit
            .range
            .end
            .line
            .checked_add(1)
            .filter(|&last| last >= first)
            .ok_or_else(|| row.bad())?;
        let mut item = sites.site(relative(&hit.file), first, row)?;
        if class == Class::Lookup {
            let delivered_at =
                (hit.text.split('\n').count() == (last - first + 1) as usize).then_some(row.index);
            item.span = Some(Span {
                first,
                last,
                delivered_at,
            });
        }
        sites.push(item, row)?;
    }
    rows.end()?;
    Ok(false)
}

#[cfg(test)]
#[path = "parse_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "parse/fff_tests.rs"]
mod fff_tests;
