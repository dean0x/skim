//! Parse one context-free grep page from the pinned stdio MCP server.

use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use super::{ArmError, Class, MAX_OUTPUT_LINES, Result, Row, Rows, Sites, json, number, uint};
use crate::rivals::arms::{FFF_CALL_ID, FFF_PAGE_LIMIT, FFF_PROTOCOL_VERSION};

const LOOKUP_EMPTY: &str = "No matching definitions or other matches found.";
const LOOKUP_NOTICES: &[&str] = &[
    "No matching definitions found. Showing other matches:",
    "No exact matches found. Maybe you meant these definitions:",
    "No exact matches or approximate definitions found. Maybe you meant these other matches:",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response<'a> {
    jsonrpc: &'a str,
    id: u32,
    #[serde(borrow, default, deserialize_with = "present")]
    result: Option<&'a RawValue>,
    #[serde(borrow, default, deserialize_with = "present")]
    error: Option<&'a RawValue>,
}

// Keep explicit null distinct from an absent field. A reply with both fields
// is invalid even when one of the values is null.
fn present<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<&'de RawValue>, D::Error> {
    Deserialize::deserialize(deserializer).map(Some)
}

impl Response<'_> {
    fn matches(&self, id: u32) -> bool {
        self.jsonrpc == "2.0" && self.id == id && self.result.is_some() != self.error.is_some()
    }
}

#[derive(Deserialize)]
struct RpcError {
    #[serde(rename = "code")]
    _code: i32,
    #[serde(rename = "message")]
    _message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializeResult<'a> {
    protocol_version: &'a str,
    #[serde(borrow)]
    capabilities: &'a RawValue,
    #[serde(borrow)]
    server_info: &'a RawValue,
    #[serde(default, rename = "instructions")]
    _instructions: String,
}

#[derive(Deserialize)]
struct ServerCapabilities<'a> {
    #[serde(borrow)]
    tools: &'a RawValue,
}

#[derive(Deserialize)]
struct ToolCapability {
    #[serde(default, rename = "listChanged")]
    _list_changed: bool,
}

#[derive(Deserialize)]
struct ServerInfo {
    name: String,
    version: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CallResult<'a> {
    #[serde(default)]
    is_error: bool,
    #[serde(borrow)]
    content: &'a RawValue,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Content {
    Text { text: String },
}

/// Return true after a complete call response line, even for an RPC error.
/// This predicate only closes stdin. The parser checks the full exchange.
#[must_use]
pub fn has_call_response(stdout: &[u8]) -> bool {
    stdout
        .split_inclusive(|&b| b == b'\n')
        .take(MAX_OUTPUT_LINES)
        .filter_map(|line| line.strip_suffix(b"\n"))
        .filter(|line| is_object(line))
        .filter_map(|line| serde_json::from_slice::<Response<'_>>(line).ok())
        .any(|response| response.matches(FFF_CALL_ID))
}

fn decode<'a, T: Deserialize<'a>>(raw: &'a RawValue, row: Row<'_>) -> Result<T> {
    serde_json::from_str(raw.get()).map_err(|_| row.bad())
}

// Serde also accepts positional arrays for derived structs. MCP requires objects.
fn is_object(bytes: &[u8]) -> bool {
    bytes.trim_ascii_start().starts_with(b"{")
}

fn decode_object<'a, T: Deserialize<'a>>(raw: &'a RawValue, row: Row<'_>) -> Result<T> {
    if !is_object(raw.get().as_bytes()) {
        return Err(row.bad());
    }
    decode(raw, row)
}

fn response_result(row: Row<'_>, id: u32) -> Result<&RawValue> {
    if !is_object(row.text.as_bytes()) {
        return Err(row.bad());
    }
    let frame: Response<'_> = json(row)?;
    if !frame.matches(id) {
        return Err(row.bad());
    }
    if let Some(error) = frame.error {
        decode_object::<RpcError>(error, row)?;
        return Err(ArmError::ToolError);
    }
    frame.result.ok_or_else(|| row.bad())
}

fn check_initialize(row: Row<'_>) -> Result<()> {
    let init: InitializeResult<'_> = decode_object(response_result(row, 1)?, row)?;
    let server: ServerInfo = decode_object(init.server_info, row)?;
    let capabilities: ServerCapabilities<'_> = decode_object(init.capabilities, row)?;
    decode_object::<ToolCapability>(capabilities.tools, row)?;
    if init.protocol_version != FFF_PROTOCOL_VERSION
        || server.name.is_empty()
        || server.version.is_empty()
    {
        return Err(row.bad());
    }
    Ok(())
}

pub(super) fn parse(
    rows: &mut Rows<'_>,
    sites: &mut Sites<'_>,
    class: Class,
) -> Result<(bool, String)> {
    let init = rows.need()?;
    let reply = rows.need()?;
    rows.end()?;
    // A JSON value without its line delimiter is not a complete MCP frame.
    if reply.byte + reply.text.len() == rows.len {
        return Err(rows.bad());
    }
    check_initialize(init)?;
    let result: CallResult<'_> = decode_object(response_result(reply, FFF_CALL_ID)?, reply)?;
    if result.is_error {
        return Err(ArmError::ToolError);
    }
    let [item]: [&RawValue; 1] = decode(result.content, reply)?;
    let Content::Text { text } = decode_object(item, reply)?;
    let empty = parse_text(&text, sites, class)?;
    Ok((empty, text))
}

/// Text offsets and item positions refer to the decoded text, not its JSON frame.
fn parse_text(text: &str, sites: &mut Sites<'_>, class: Class) -> Result<bool> {
    let mut rows = Rows::new(text)?;
    let first = rows.need()?;
    if first.text == "0 matches." || (class == Class::Lookup && first.text == LOOKUP_EMPTY) {
        rows.end()?;
        return Ok(true);
    }

    // Each notice and count prefix comes from the pinned cursor.rs,
    // server.rs or output.rs. Do not accept other text as a notice.
    let header = if class == Class::Lookup && LOOKUP_NOTICES.contains(&first.text) {
        rows.need()?
    } else {
        first
    };
    let (expected, cursor, path) = if class == Class::Multi
        && let Some(count) = header.text.strip_prefix("0 exact matches. ")
    {
        let count = count
            .strip_suffix(" approximate:")
            .and_then(number)
            .ok_or_else(|| header.bad())?;
        (Some(count.min(3) as usize), false, None)
    } else if let Some(counts) = header.text.strip_suffix(" matches shown") {
        let (shown, total) = counts.split_once('/').ok_or_else(|| header.bad())?;
        let shown = uint(shown).ok_or_else(|| header.bad())?;
        let total = number(total).ok_or_else(|| header.bad())?;
        if shown >= total || shown as usize > FFF_PAGE_LIMIT {
            return Err(header.bad());
        }
        (Some(shown as usize), true, None)
    } else {
        (None, true, Some(header))
    };
    parse_page(
        &mut rows,
        sites,
        path,
        expected.unwrap_or(FFF_PAGE_LIMIT),
        cursor,
    )?;
    if expected.is_some_and(|n| n != sites.items.len()) {
        return Err(header.bad());
    }
    Ok(false)
}

fn match_line(text: &str) -> Option<u32> {
    let (line, _) = text.strip_prefix(' ')?.split_once(": ")?;
    number(line)
}

fn parse_page<'a>(
    rows: &mut Rows<'a>,
    sites: &mut Sites<'_>,
    mut first: Option<Row<'a>>,
    limit: usize,
    allow_cursor: bool,
) -> Result<()> {
    let mut path = None;
    for _ in 0..=limit {
        let Some(row) = first.take().or_else(|| rows.next()) else {
            break;
        };
        if row.text.is_empty() {
            return if allow_cursor {
                parse_cursor(rows)
            } else {
                Err(row.bad())
            };
        }
        let (hit, line) = if row.text.starts_with(' ') {
            (row, match_line(row.text).ok_or_else(|| row.bad())?)
        } else {
            // A path header needs at least one numbered hit. No next hit
            // means an unknown row, not a path from outside the universe.
            let hit = rows.next().ok_or_else(|| row.bad())?;
            let line = match_line(hit.text).ok_or_else(|| row.bad())?;
            path = Some(row.text);
            (hit, line)
        };
        if sites.items.len() >= limit {
            return Err(hit.bad());
        }
        let file = path.ok_or_else(|| hit.bad())?;
        let item = sites
            .site(file, line, hit)
            .map_err(|_| ArmError::PathOutsideUniverse)?;
        sites.push(item, hit)?;
    }
    if sites.items.is_empty() {
        return Err(rows.bad());
    }
    rows.end()
}

fn parse_cursor(rows: &mut Rows<'_>) -> Result<()> {
    let row = rows.need()?;
    let id = row.text.strip_prefix("cursor: ").ok_or_else(|| row.bad())?;
    if id.starts_with('0') || !id.bytes().all(|c| c.is_ascii_digit()) || id.parse::<u64>().is_err()
    {
        return Err(row.bad());
    }
    rows.end()
}
