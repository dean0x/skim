//! Claude Code session provider (#61)
//!
//! Parses Claude Code JSONL session files from `~/.claude/projects/<slug>/`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufRead};
use std::path::PathBuf;

use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;

use super::SessionProvider;
use super::scan::{
    DISCOVER_MAX_SESSION_BYTES, MAX_LINE_BYTES, MAX_PENDING_PER_FILE, SessionLayout, SessionSource,
};
use super::types::{AgentKind, SessionFile, TimeFilter, ToolInput, ToolInvocation, ToolResult};

/// Maximum session file size: 100 MB.
const MAX_SESSION_SIZE: u64 = 100 * 1024 * 1024;

/// Claude Code session file provider.
pub(crate) struct ClaudeCodeProvider {
    projects_dir: PathBuf,
}

impl ClaudeCodeProvider {
    /// Detect Claude Code by checking if the projects directory exists.
    ///
    /// Uses `SKIM_PROJECTS_DIR` env var override for testability.
    pub(crate) fn detect() -> Option<Self> {
        let projects_dir = if let Ok(override_dir) = std::env::var("SKIM_PROJECTS_DIR") {
            PathBuf::from(override_dir)
        } else {
            AgentKind::ClaudeCode
                .config_dir(&dirs::home_dir()?)
                .join("projects")
        };

        if projects_dir.is_dir() {
            Some(Self { projects_dir })
        } else {
            None
        }
    }

    #[allow(dead_code)] // consumed in phase 4
    pub(super) fn source(&self) -> SessionSource {
        SessionSource::ClaudeFiles(SessionLayout {
            root: self.projects_dir.clone(),
            file_depth: 2,
            name_prefix: None,
            count_nested: true,
        })
    }
}

impl SessionProvider for ClaudeCodeProvider {
    fn agent_kind(&self) -> AgentKind {
        AgentKind::ClaudeCode
    }

    fn find_sessions(&self, filter: &TimeFilter) -> anyhow::Result<Vec<SessionFile>> {
        let mut sessions = Vec::new();

        // Canonicalize projects_dir to prevent symlink traversal outside boundary
        let canonical_root = self
            .projects_dir
            .canonicalize()
            .unwrap_or_else(|_| self.projects_dir.clone());

        // Read project directories
        let entries = std::fs::read_dir(&self.projects_dir)?;
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            // Scan .jsonl files in each project dir
            if let Ok(files) = std::fs::read_dir(entry.path()) {
                for file in files.flatten() {
                    let path = file.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                        continue;
                    }

                    // Verify resolved path stays within the projects directory (symlink traversal guard)
                    if let Ok(canonical_path) = path.canonicalize()
                        && !canonical_path.starts_with(&canonical_root)
                    {
                        eprintln!(
                            "warning: skipping file outside projects dir: {}",
                            path.display()
                        );
                        continue;
                    }

                    let modified = match std::fs::metadata(&path).and_then(|m| m.modified()) {
                        Ok(t) => t,
                        Err(e) => {
                            eprintln!(
                                "warning: could not read metadata for {}: {}",
                                path.display(),
                                e
                            );
                            continue;
                        }
                    };

                    // Apply time filter
                    if let Some(since) = filter.since
                        && modified < since
                    {
                        continue;
                    }

                    let session_id = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("unknown")
                        .to_string();

                    sessions.push(SessionFile {
                        path,
                        modified,
                        agent: AgentKind::ClaudeCode,
                        session_id,
                    });
                }
            }
        }

        // Sort by modification time (newest first)
        sessions.sort_by_key(|s| std::cmp::Reverse(s.modified));

        // Apply latest_only filter
        if filter.latest_only {
            sessions.truncate(1);
        }

        Ok(sessions)
    }

    fn parse_session(&self, file: &SessionFile) -> anyhow::Result<Vec<ToolInvocation>> {
        // Guard against unbounded reads -- reject files over 100 MB
        let file_size = std::fs::metadata(&file.path)?.len();
        if file_size > MAX_SESSION_SIZE {
            anyhow::bail!(
                "session file too large ({:.1} MB, limit {:.0} MB): {}",
                file_size as f64 / (1024.0 * 1024.0),
                MAX_SESSION_SIZE as f64 / (1024.0 * 1024.0),
                file.path.display()
            );
        }

        let content = std::fs::read_to_string(&file.path)?;
        parse_claude_jsonl(&content, &file.session_id)
    }
}

/// Parse Claude Code JSONL content into tool invocations.
///
/// Correlates tool_use (in assistant messages) with tool_result (in user messages)
/// by matching tool_use.id to tool_result.tool_use_id.
fn parse_claude_jsonl(content: &str, session_id: &str) -> anyhow::Result<Vec<ToolInvocation>> {
    let mut invocations = Vec::new();
    // Map from tool_use_id to index in invocations vec for result correlation
    let mut pending: HashMap<String, usize> = HashMap::new();

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let json: serde_json::Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => continue, // skip malformed lines
        };

        let msg_type = json.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let timestamp = json
            .get("timestamp")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string();

        match msg_type {
            "assistant" => {
                // Extract tool_use from message.content[]
                if let Some(contents) = json
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_array())
                {
                    for item in contents {
                        if item.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
                            continue;
                        }
                        let tool_id = item
                            .get("id")
                            .and_then(|id| id.as_str())
                            .unwrap_or("")
                            .to_string();
                        let tool_name = item
                            .get("name")
                            .and_then(|n| n.as_str())
                            .unwrap_or("")
                            .to_string();
                        let input_json = item
                            .get("input")
                            .cloned()
                            .unwrap_or(serde_json::Value::Null);

                        let input = parse_tool_input(&tool_name, &input_json);

                        let idx = invocations.len();
                        invocations.push(ToolInvocation {
                            tool_name: tool_name.clone(),
                            input,
                            timestamp: timestamp.clone(),
                            session_id: session_id.to_string(),
                            agent: AgentKind::ClaudeCode,
                            result: None,
                        });

                        if !tool_id.is_empty() {
                            pending.insert(tool_id, idx);
                        }
                    }
                }
            }
            "user" => {
                // Extract tool_result from message.content[]
                if let Some(contents) = json
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_array())
                {
                    for item in contents {
                        if item.get("type").and_then(|t| t.as_str()) != Some("tool_result") {
                            continue;
                        }
                        let tool_use_id = item
                            .get("tool_use_id")
                            .and_then(|id| id.as_str())
                            .unwrap_or("");

                        if let Some(&idx) = pending.get(tool_use_id) {
                            let content = item.get("content");
                            let result_content = result_text(
                                content.and_then(|v| v.as_str()).map(Cow::Borrowed),
                                |joined| {
                                    for text in content
                                        .and_then(|v| v.as_array())
                                        .into_iter()
                                        .flatten()
                                        .filter_map(|block| {
                                            block.get("text").and_then(|value| value.as_str())
                                        })
                                    {
                                        joined.push(Cow::Borrowed(text));
                                    }
                                },
                            )
                            .into_owned();
                            let is_error = item
                                .get("is_error")
                                .and_then(|e| e.as_bool())
                                .unwrap_or(false);

                            invocations[idx].result = Some(ToolResult {
                                content: result_content,
                                is_error,
                            });
                            pending.remove(tool_use_id);
                        }
                    }
                }
            }
            _ => {} // skip "system", "summary" etc.
        }
    }

    Ok(invocations)
}

/// Parse tool input JSON into normalized ToolInput enum.
fn parse_tool_input(tool_name: &str, input: &serde_json::Value) -> ToolInput {
    match tool_family(tool_name) {
        ScanFamily::Read => {
            let file_path = input
                .get("file_path")
                .and_then(|p| p.as_str())
                .unwrap_or("")
                .to_string();
            ToolInput::Read { file_path }
        }
        ScanFamily::Write => {
            let file_path = input
                .get("file_path")
                .and_then(|p| p.as_str())
                .unwrap_or("")
                .to_string();
            ToolInput::Write { file_path }
        }
        ScanFamily::Edit => {
            let file_path = input
                .get("file_path")
                .and_then(|p| p.as_str())
                .unwrap_or("")
                .to_string();
            ToolInput::Edit { file_path }
        }
        ScanFamily::Bash => {
            let command = input
                .get("command")
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .to_string();
            ToolInput::Bash { command }
        }
        ScanFamily::Glob => {
            let pattern = input
                .get("pattern")
                .and_then(|p| p.as_str())
                .unwrap_or("")
                .to_string();
            ToolInput::Glob { pattern }
        }
        ScanFamily::Grep => {
            let pattern = input
                .get("pattern")
                .and_then(|p| p.as_str())
                .unwrap_or("")
                .to_string();
            ToolInput::Grep { pattern }
        }
        _ => ToolInput::Other {
            tool_name: tool_name.to_string(),
            raw: input.clone(),
        },
    }
}

fn tool_family(name: &str) -> ScanFamily {
    match name {
        "Read" => ScanFamily::Read,
        "Bash" => ScanFamily::Bash,
        "Grep" => ScanFamily::Grep,
        "Glob" => ScanFamily::Glob,
        "Write" => ScanFamily::Write,
        "Edit" => ScanFamily::Edit,
        "Task" => ScanFamily::Task,
        _ if name.starts_with("mcp__") => ScanFamily::Mcp,
        _ => ScanFamily::Other,
    }
}

/// Both readers join the text blocks of a result with one newline between
/// blocks, including empty text blocks. Keep a single string as it arrived.
fn result_text<'a>(
    single: Option<Cow<'a, str>>,
    visit: impl FnOnce(&mut TextJoin<'a>),
) -> Cow<'a, str> {
    if let Some(text) = single {
        return text;
    }
    let mut joined = TextJoin(None);
    visit(&mut joined);
    joined.0.unwrap_or_default()
}

struct TextJoin<'a>(Option<Cow<'a, str>>);

impl<'a> TextJoin<'a> {
    fn push(&mut self, text: Cow<'a, str>) {
        match &mut self.0 {
            Some(current) => {
                let current = current.to_mut();
                current.push('\n');
                current.push_str(&text);
            }
            slot @ None => *slot = Some(text),
        }
    }
}

const MAX_BASH_COMMAND_BYTES: usize = 64 * 1024;
// A count cap alone permits close to a gigabyte of pending text per worker.
// Bound the retained payload too. With the line buffer, parser workspace and
// pending map, allow about 0.6 to 0.8 GiB for the eight-worker file scan.
const MAX_PENDING_BYTES: usize = 48 * 1024 * 1024;

#[derive(Clone, Copy)]
#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) struct ScanCaps {
    pub(crate) line_bytes: usize,
    pub(crate) pending_calls: usize,
}

impl Default for ScanCaps {
    fn default() -> Self {
        Self {
            line_bytes: MAX_LINE_BYTES,
            pending_calls: MAX_PENDING_PER_FILE,
        }
    }
}

#[derive(Default)]
#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) struct ScanCounts {
    pub(crate) bad_lines: usize,
    pub(crate) unmatched_results: usize,
    pub(crate) calls_without_result: usize,
    pub(crate) read_error: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code)] // consumed in phase 5
pub(in crate::cmd) enum ScanFamily {
    Read,
    Bash,
    Grep,
    Glob,
    Write,
    Edit,
    Task,
    Mcp,
    Other,
}

#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) enum ScanInput {
    Bash {
        command: Option<String>,
    },
    Read {
        path: String,
        path_hash: u64,
        partial: bool,
    },
    Other,
}

#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) struct ScanPair<'a> {
    pub(crate) id: String,
    pub(crate) call_index: usize,
    pub(crate) family: ScanFamily,
    pub(crate) tool_name: String,
    pub(crate) input: ScanInput,
    pub(crate) result: Option<ScanResult<'a>>,
}

#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) struct ScanResult<'a> {
    pub(crate) text: Cow<'a, str>,
    pub(crate) is_error: bool,
    pub(crate) streams: Option<(Cow<'a, str>, Cow<'a, str>)>,
    pub(crate) interrupted: bool,
    pub(crate) persisted: bool,
}

#[derive(Debug, Eq, PartialEq)]
enum ScanLine {
    End,
    Data,
    OverCap,
}

fn read_scan_line(
    reader: &mut impl BufRead,
    bytes: &mut Vec<u8>,
    cap: usize,
) -> io::Result<ScanLine> {
    bytes.clear();
    let mut over_cap = false;
    // The session reader is bounded at open. Each iteration consumes bytes or
    // returns, even when the current line is too large to retain.
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            if over_cap {
                return Ok(ScanLine::OverCap);
            }
            return Ok(if bytes.is_empty() {
                ScanLine::End
            } else {
                ScanLine::Data
            });
        }
        let newline = chunk.iter().position(|&byte| byte == b'\n');
        let end = newline.unwrap_or(chunk.len());
        if end > cap - bytes.len() {
            over_cap = true;
        }
        if !over_cap {
            bytes.extend_from_slice(&chunk[..end]);
        }
        reader.consume(end + usize::from(newline.is_some()));
        if newline.is_some() {
            return Ok(if over_cap {
                ScanLine::OverCap
            } else {
                ScanLine::Data
            });
        }
    }
}

/// Emit results in transcript order. A call with no result is emitted when it
/// cannot be paired, or at EOF in call order. The caller must not assume the
/// combined sequence is in call order. The input stream must be size-bounded.
#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) fn scan_claude_session(
    reader: impl BufRead,
    caps: ScanCaps,
    mut on_pair: impl FnMut(ScanPair<'_>),
) -> ScanCounts {
    let mut reader = std::io::Read::take(reader, DISCOVER_MAX_SESSION_BYTES);
    let line_cap = caps.line_bytes.min(MAX_LINE_BYTES);
    let mut bytes = Vec::with_capacity(line_cap);
    let mut scan = ScanState {
        pending: HashMap::new(),
        pending_cap: caps.pending_calls.min(MAX_PENDING_PER_FILE),
        pending_bytes: 0,
        call_index: 0,
        counts: ScanCounts::default(),
    };
    loop {
        match read_scan_line(&mut reader, &mut bytes, line_cap) {
            Ok(ScanLine::End) => break,
            Ok(ScanLine::Data) => scan.line(&bytes, &mut on_pair),
            Ok(ScanLine::OverCap) => scan.counts.bad_lines += 1,
            Err(_) => {
                scan.counts.read_error = true;
                break;
            }
        }
    }
    let mut pending: Vec<_> = scan.pending.drain().collect();
    pending.sort_unstable_by_key(|(_, call)| call.call_index);
    for (id, call) in pending {
        scan.without_result(id, call, &mut on_pair);
    }
    scan.counts
}

#[derive(Deserialize)]
struct WireLine<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "string_field")]
    kind: Option<Cow<'a, str>>,
    #[serde(borrow)]
    message: Option<&'a RawValue>,
    #[serde(rename = "toolUseResult", borrow)]
    tool_use_result: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct WireMessage<'a> {
    #[serde(borrow)]
    content: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct WireBlock<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "string_field")]
    kind: Option<Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "string_field")]
    id: Option<Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "string_field")]
    name: Option<Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "string_field")]
    tool_use_id: Option<Cow<'a, str>>,
    #[serde(borrow)]
    input: Option<&'a RawValue>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
    #[serde(default, deserialize_with = "true_field")]
    is_error: bool,
}

#[derive(Deserialize)]
struct WireInput<'a> {
    #[serde(default, borrow, deserialize_with = "string_field")]
    command: Option<Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "string_field")]
    file_path: Option<Cow<'a, str>>,
    #[serde(default, deserialize_with = "present_field")]
    offset: bool,
    #[serde(default, deserialize_with = "present_field")]
    limit: bool,
}

#[derive(Default, Deserialize)]
struct WireToolResult<'a> {
    #[serde(default, borrow, deserialize_with = "string_field")]
    stdout: Option<Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "string_field")]
    stderr: Option<Cow<'a, str>>,
    #[serde(default, deserialize_with = "true_field")]
    interrupted: bool,
    #[serde(
        rename = "persistedOutputPath",
        default,
        deserialize_with = "present_field"
    )]
    persisted: bool,
}

#[derive(Deserialize)]
struct WireText<'a> {
    #[serde(default, borrow, deserialize_with = "string_field")]
    text: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct BorrowedText<'a>(#[serde(borrow)] Cow<'a, str>);

fn string_field<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Cow<'de, str>>, D::Error> {
    <&RawValue>::deserialize(d).map(|raw| wire_string(Some(raw)))
}

fn true_field<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    <&RawValue>::deserialize(d).map(|raw| raw.get() == "true")
}

fn present_field<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    IgnoredAny::deserialize(d).map(|_| true)
}

fn wire_object<'de, T: Deserialize<'de>>(raw: Option<&'de RawValue>) -> Option<T> {
    let text = raw?.get();
    if !text.starts_with('{') {
        return None;
    }
    serde_json::from_str(text).ok()
}

fn wire_string(raw: Option<&RawValue>) -> Option<Cow<'_, str>> {
    serde_json::from_str::<BorrowedText<'_>>(raw?.get())
        .ok()
        .map(|text| text.0)
}

/// Visit one block at a time. Do not allocate a vector of entries from an
/// untrusted array. The enclosing `RawValue` already bounds and checks it.
fn array_items<'de>(raw: Option<&'de RawValue>, visit: impl FnMut(&'de RawValue)) {
    struct Items<F>(F);

    impl<'de, F: FnMut(&'de RawValue)> Visitor<'de> for Items<F> {
        type Value = ();

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an array of content blocks")
        }

        fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<(), A::Error> {
            while let Some(value) = seq.next_element::<&RawValue>()? {
                (self.0)(value);
            }
            Ok(())
        }
    }

    if let Some(raw) = raw.filter(|value| value.get().starts_with('[')) {
        let result = serde_json::Deserializer::from_str(raw.get()).deserialize_seq(Items(visit));
        debug_assert!(result.is_ok());
    }
}

struct PendingCall {
    call_index: usize,
    family: ScanFamily,
    tool_name: String,
    input: ScanInput,
}

impl PendingCall {
    fn bytes(&self, id: &str) -> usize {
        let input_bytes = match &self.input {
            ScanInput::Bash { command } => command.as_ref().map_or(0, String::len),
            ScanInput::Read { path, .. } => path.len(),
            ScanInput::Other => 0,
        };
        id.len() + self.tool_name.len() + input_bytes
    }

    fn pair(self, id: String, result: Option<ScanResult<'_>>) -> ScanPair<'_> {
        ScanPair {
            id,
            call_index: self.call_index,
            family: self.family,
            tool_name: self.tool_name,
            input: self.input,
            result,
        }
    }
}

struct ScanState {
    pending: HashMap<String, PendingCall>,
    pending_cap: usize,
    pending_bytes: usize,
    call_index: usize,
    counts: ScanCounts,
}

impl ScanState {
    fn line(&mut self, bytes: &[u8], on_pair: &mut impl FnMut(ScanPair<'_>)) {
        let Ok(text) = std::str::from_utf8(bytes) else {
            self.counts.bad_lines += 1;
            return;
        };
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        // A valid JSON value that is not a message is not a bad line.
        let Ok(raw) = serde_json::from_str::<&RawValue>(text) else {
            self.counts.bad_lines += 1;
            return;
        };
        let Some(line) = wire_object::<WireLine<'_>>(Some(raw)) else {
            return;
        };
        let Some(message) = wire_object::<WireMessage<'_>>(line.message) else {
            return;
        };
        match line.kind.as_deref() {
            Some("assistant") => array_items(message.content, |raw| {
                if let Some(block) = wire_object::<WireBlock<'_>>(Some(raw))
                    && block.kind.as_deref() == Some("tool_use")
                {
                    self.call(block, on_pair);
                }
            }),
            Some("user") => self.results(message.content, line.tool_use_result, on_pair),
            _ => {}
        }
    }

    fn without_result(
        &mut self,
        id: String,
        call: PendingCall,
        on_pair: &mut impl FnMut(ScanPair<'_>),
    ) {
        self.counts.calls_without_result += 1;
        on_pair(call.pair(id, None));
    }

    fn call(&mut self, block: WireBlock<'_>, on_pair: &mut impl FnMut(ScanPair<'_>)) {
        self.call_index += 1;
        let id = block.id.unwrap_or_default();
        let tool_name = block.name.unwrap_or_default();
        let family = tool_family(&tool_name);
        let input = match family {
            ScanFamily::Bash => {
                let command = wire_object::<WireInput<'_>>(block.input)
                    .and_then(|input| input.command)
                    .unwrap_or_default();
                ScanInput::Bash {
                    command: (command.len() <= MAX_BASH_COMMAND_BYTES)
                        .then(|| command.into_owned()),
                }
            }
            ScanFamily::Read => {
                let input = wire_object::<WireInput<'_>>(block.input);
                let partial = input
                    .as_ref()
                    .is_some_and(|input| input.offset || input.limit);
                let path = input
                    .and_then(|input| input.file_path)
                    .unwrap_or_default()
                    .into_owned();
                ScanInput::Read {
                    path_hash: scan_hash(&path),
                    path,
                    partial,
                }
            }
            _ => ScanInput::Other,
        };
        if let Some((old_id, old)) = self.pending.remove_entry(id.as_ref()) {
            self.pending_bytes -= old.bytes(&old_id);
            self.without_result(old_id, old, on_pair);
        }
        let call = PendingCall {
            call_index: self.call_index,
            family,
            tool_name: tool_name.into_owned(),
            input,
        };
        let bytes = call.bytes(&id);
        if id.is_empty()
            || self.pending.len() >= self.pending_cap
            || bytes > MAX_PENDING_BYTES - self.pending_bytes
        {
            self.without_result(id.into_owned(), call, on_pair);
        } else {
            self.pending_bytes += bytes;
            self.pending.insert(id.into_owned(), call);
        }
    }

    fn results(
        &mut self,
        content: Option<&RawValue>,
        streams: Option<&RawValue>,
        on_pair: &mut impl FnMut(ScanPair<'_>),
    ) {
        // Delay the first block so only a single-result line gets the streams.
        // The skip flags still apply when the line has more than one result.
        let meta = wire_object::<WireToolResult<'_>>(streams).unwrap_or_default();
        let flags = || WireToolResult {
            interrupted: meta.interrupted,
            persisted: meta.persisted,
            ..WireToolResult::default()
        };
        let mut first = None;
        let mut many = false;
        array_items(content, |raw| {
            let Some(block) = wire_object::<WireBlock<'_>>(Some(raw))
                .filter(|block| block.kind.as_deref() == Some("tool_result"))
            else {
                return;
            };
            if many {
                self.result(block, flags(), on_pair);
            } else if let Some(first) = first.take() {
                many = true;
                self.result(first, flags(), on_pair);
                self.result(block, flags(), on_pair);
            } else {
                first = Some(block);
            }
        });
        if let Some(block) = first {
            self.result(block, meta, on_pair);
        }
    }

    fn result<'a>(
        &mut self,
        block: WireBlock<'a>,
        meta: WireToolResult<'a>,
        on_pair: &mut impl FnMut(ScanPair<'_>),
    ) {
        let id = block.tool_use_id.as_deref().unwrap_or_default();
        let Some((id, call)) = self.pending.remove_entry(id) else {
            self.counts.unmatched_results += 1;
            return;
        };
        self.pending_bytes -= call.bytes(&id);
        let text = result_text(wire_string(block.content), |joined| {
            array_items(block.content, |raw| {
                if let Some(text) =
                    wire_object::<WireText<'_>>(Some(raw)).and_then(|block| block.text)
                {
                    joined.push(text);
                }
            });
        });
        on_pair(call.pair(
            id,
            Some(ScanResult {
                text,
                is_error: block.is_error,
                streams: meta.stdout.zip(meta.stderr),
                interrupted: meta.interrupted,
                persisted: meta.persisted,
            }),
        ));
    }
}

#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) fn scan_hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CALL: &str = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"Bash","input":{"command":"git status"}}]}}"#;
    const RESULT: &str = r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a","content":"joined"}]},"toolUseResult":{"stdout":"out","stderr":"err"}}"#;

    #[test]
    fn scan_drains_an_over_cap_line_and_counts_one_bad_line() {
        let input = format!("{}\n{CALL}\n{RESULT}", "x".repeat(700));
        let caps = ScanCaps {
            line_bytes: 250,
            ..ScanCaps::default()
        };
        let mut results = 0;
        let counts = scan_claude_session(
            std::io::BufReader::with_capacity(17, input.as_bytes()),
            caps,
            |pair| {
                results += usize::from(pair.result.is_some());
            },
        );
        assert_eq!((counts.bad_lines, results), (1, 1));
    }

    #[test]
    fn scan_buffer_never_grows_past_the_line_cap() {
        let input = [vec![b'x'; 1024], b"\nok\n".to_vec()].concat();
        let mut reader = std::io::BufReader::with_capacity(17, input.as_slice());
        let mut bytes = Vec::with_capacity(32);
        assert_eq!(
            read_scan_line(&mut reader, &mut bytes, 32).unwrap(),
            ScanLine::OverCap
        );
        assert!(bytes.capacity() <= 32);
        assert_eq!(
            read_scan_line(&mut reader, &mut bytes, 32).unwrap(),
            ScanLine::Data
        );
        assert_eq!(bytes, b"ok");
    }

    #[test]
    fn scan_pairs_results_by_id_and_counts_unmatched_results() {
        let second = CALL.replace(r#""id":"a""#, r#""id":"b""#);
        let unmatched = RESULT.replace(r#""tool_use_id":"a""#, r#""tool_use_id":"c""#);
        let input = [RESULT, CALL, &second, RESULT, &unmatched].join("\n");
        let mut matched = Vec::new();
        let counts = scan_claude_session(input.as_bytes(), ScanCaps::default(), |pair| {
            if let Some(result) = pair.result {
                matched.push((pair.id, pair.call_index, result.text.into_owned()));
            }
        });
        assert_eq!(matched, [("a".into(), 1, "joined".into())]);
        assert_eq!(counts.unmatched_results, 2);
        assert_eq!(counts.calls_without_result, 1);
    }

    #[test]
    fn scan_counts_calls_over_the_pending_cap_as_without_result() {
        let second = CALL.replace(r#""id":"a""#, r#""id":"b""#);
        let result_b = RESULT.replace(r#""tool_use_id":"a""#, r#""tool_use_id":"b""#);
        let input = [CALL, &second, &result_b, RESULT].join("\n");
        let caps = ScanCaps {
            pending_calls: 1,
            ..ScanCaps::default()
        };
        let mut pairs = Vec::new();
        let counts = scan_claude_session(input.as_bytes(), caps, |pair| {
            pairs.push((pair.id, pair.result.is_some()));
        });
        assert_eq!(pairs, [("b".into(), false), ("a".into(), true)]);
        assert_eq!(
            (counts.calls_without_result, counts.unmatched_results),
            (1, 1)
        );
    }

    #[test]
    fn scan_reads_stdout_and_stderr_from_tool_use_result() {
        let multi = RESULT.replace(
            r#""content":"joined"}"#,
            r#""content":"joined"},{"type":"tool_result","tool_use_id":"b","content":"other"}"#,
        );
        let non_string = RESULT.replace(r#""stderr":"err""#, r#""stderr":false"#);
        for (line, expected) in [
            (RESULT, Some(("out", "err"))),
            (&multi, None),
            (&non_string, None),
        ] {
            let input = [CALL, line].join("\n");
            let mut matched = 0;
            scan_claude_session(input.as_bytes(), ScanCaps::default(), |pair| {
                let result = pair.result.unwrap();
                assert_eq!(
                    result
                        .streams
                        .as_ref()
                        .map(|(out, err)| (out.as_ref(), err.as_ref())),
                    expected
                );
                assert_eq!(result.text, "joined");
                matched += 1;
            });
            assert_eq!(matched, 1);
        }
    }

    #[test]
    fn scan_marks_a_read_with_offset_or_limit_as_partial() {
        for (extra, partial) in [
            ("", false),
            (r#", "offset":0"#, true),
            (r#", "limit":null"#, true),
        ] {
            let call = CALL.replace("Bash", "Read").replace(
                r#""command":"git status""#,
                &format!(r#""file_path":"a.rs"{extra}"#),
            );
            let input = [&call, RESULT].join("\n");
            let mut expected = None;
            scan_claude_session(input.as_bytes(), ScanCaps::default(), |pair| {
                assert_eq!(pair.family, ScanFamily::Read);
                if let ScanInput::Read {
                    path,
                    path_hash,
                    partial,
                } = pair.input
                {
                    assert_eq!((path.as_str(), path_hash), ("a.rs", scan_hash("a.rs")));
                    expected = Some(partial);
                }
            });
            assert_eq!(expected, Some(partial));
        }
    }

    #[test]
    fn scan_counts_non_utf8_and_non_json_lines_as_bad() {
        let input = [b"{\"ignored\":\"\xff\"}\n{{\n".as_slice(), CALL.as_bytes()].concat();
        let counts = scan_claude_session(input.as_slice(), ScanCaps::default(), |_| {});
        assert_eq!((counts.bad_lines, counts.calls_without_result), (2, 1));
    }

    #[test]
    fn scan_reads_the_interrupted_and_persisted_fields() {
        for (fields, flags) in [
            (",\"interrupted\":true", (true, false)),
            (",\"persistedOutputPath\":null", (false, true)),
            (",\"interrupted\":\"true\"", (false, false)),
        ] {
            let line = format!("{}{fields}}}}}", &RESULT[..RESULT.len() - 2]);
            let multi = line.replace(
                r#""content":"joined"}"#,
                r#""content":"joined"},{"type":"tool_result","tool_use_id":"b"}"#,
            );
            for result_line in [&line, &multi] {
                let input = [CALL, result_line].join("\n");
                let mut seen = None;
                scan_claude_session(input.as_bytes(), ScanCaps::default(), |pair| {
                    let result = pair.result.unwrap();
                    seen = Some((result.interrupted, result.persisted));
                });
                assert_eq!(seen, Some(flags));
            }
        }
    }

    #[test]
    fn scan_pairs_match_parse_claude_jsonl_on_fixtures() {
        for text in [
            include_str!("../../../tests/fixtures/cmd/session/claude_reads.jsonl"),
            include_str!("../../../tests/fixtures/cmd/session/claude_bash.jsonl"),
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"escaped-id","name":"Edit","input":{}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"escaped-id","content":[{"text":"a\nb"},{"type":"image"},{"text":""}],"is_error":true}]}}"#,
        ] {
            let learn = parse_claude_jsonl(text, "fixture").unwrap();
            let mut scan = Vec::new();
            scan_claude_session(text.as_bytes(), ScanCaps::default(), |pair| {
                scan.push((
                    pair.call_index,
                    pair.id,
                    pair.tool_name,
                    pair.result.map(|r| (r.text.into_owned(), r.is_error)),
                ));
            });
            scan.sort_by_key(|row| row.0);
            assert!(!learn.is_empty());
            assert_eq!(scan.len(), learn.len());
            let ids: Vec<_> = text
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .filter(|line| line["type"] == "assistant")
                .flat_map(|line| {
                    line["message"]["content"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                })
                .filter(|item| item["type"] == "tool_use")
                .map(|item| item["id"].as_str().unwrap().to_owned())
                .collect();
            for ((_, id, tool, result), (expected_id, inv)) in
                scan.into_iter().zip(ids.into_iter().zip(learn))
            {
                assert_eq!(
                    (id, tool, result),
                    (
                        expected_id,
                        inv.tool_name,
                        inv.result.map(|r| (r.content, r.is_error))
                    )
                );
            }
        }
    }

    #[test]
    fn test_parse_tool_use_read() {
        let jsonl = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_01","name":"Read","input":{"file_path":"/tmp/test.rs"}}]},"timestamp":"2024-01-01T00:00:00Z","sessionId":"sess1"}"#;
        let invocations = parse_claude_jsonl(jsonl, "sess1").unwrap();
        assert_eq!(invocations.len(), 1);
        assert_eq!(invocations[0].tool_name, "Read");
        assert!(matches!(
            &invocations[0].input,
            ToolInput::Read { file_path } if file_path == "/tmp/test.rs"
        ));
    }

    #[test]
    fn test_parse_tool_use_bash() {
        let jsonl = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_02","name":"Bash","input":{"command":"cargo test","description":"Run tests"}}]},"timestamp":"2024-01-01T00:00:00Z","sessionId":"sess1"}"#;
        let invocations = parse_claude_jsonl(jsonl, "sess1").unwrap();
        assert_eq!(invocations.len(), 1);
        assert_eq!(invocations[0].tool_name, "Bash");
        assert!(matches!(
            &invocations[0].input,
            ToolInput::Bash { command } if command == "cargo test"
        ));
    }

    #[test]
    fn test_correlate_tool_result() {
        let jsonl = concat!(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_01","name":"Read","input":{"file_path":"/tmp/test.rs"}}]},"timestamp":"2024-01-01T00:00:00Z","sessionId":"sess1"}"#,
            "\n",
            r#"{"type":"user","message":{"content":[{"tool_use_id":"toolu_01","type":"tool_result","content":"fn main() {}"}]}}"#
        );
        let invocations = parse_claude_jsonl(jsonl, "sess1").unwrap();
        assert_eq!(invocations.len(), 1);
        assert!(invocations[0].result.is_some());
        assert_eq!(
            invocations[0].result.as_ref().unwrap().content,
            "fn main() {}"
        );
    }

    #[test]
    fn test_skip_malformed_lines() {
        let jsonl = "not json\n{}\n";
        let invocations = parse_claude_jsonl(jsonl, "sess1").unwrap();
        assert_eq!(invocations.len(), 0);
    }

    #[test]
    fn test_empty_input() {
        let invocations = parse_claude_jsonl("", "sess1").unwrap();
        assert_eq!(invocations.len(), 0);
    }

    #[test]
    fn test_multiple_tools_in_one_message() {
        let jsonl = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_01","name":"Read","input":{"file_path":"/a.rs"}},{"type":"tool_use","id":"toolu_02","name":"Read","input":{"file_path":"/b.rs"}}]},"timestamp":"2024-01-01T00:00:00Z","sessionId":"sess1"}"#;
        let invocations = parse_claude_jsonl(jsonl, "sess1").unwrap();
        assert_eq!(invocations.len(), 2);
    }

    #[test]
    fn test_tool_result_with_array_content() {
        let jsonl = concat!(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_01","name":"Read","input":{"file_path":"/tmp/test.rs"}}]},"timestamp":"2024-01-01T00:00:00Z","sessionId":"sess1"}"#,
            "\n",
            r#"{"type":"user","message":{"content":[{"tool_use_id":"toolu_01","type":"tool_result","content":[{"type":"text","text":"line 1"},{"type":"text","text":"line 2"}]}]}}"#
        );
        let invocations = parse_claude_jsonl(jsonl, "sess1").unwrap();
        assert_eq!(invocations.len(), 1);
        assert!(invocations[0].result.is_some());
        assert_eq!(
            invocations[0].result.as_ref().unwrap().content,
            "line 1\nline 2"
        );
    }

    #[test]
    fn test_tool_result_is_error() {
        let jsonl = concat!(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"toolu_01","name":"Read","input":{"file_path":"/tmp/test.rs"}}]},"timestamp":"2024-01-01T00:00:00Z","sessionId":"sess1"}"#,
            "\n",
            r#"{"type":"user","message":{"content":[{"tool_use_id":"toolu_01","type":"tool_result","content":"file not found","is_error":true}]}}"#
        );
        let invocations = parse_claude_jsonl(jsonl, "sess1").unwrap();
        assert_eq!(invocations.len(), 1);
        assert!(invocations[0].result.as_ref().unwrap().is_error);
    }

    #[test]
    fn test_parse_tool_input_variants() {
        let write_input = serde_json::json!({"file_path": "/tmp/out.rs"});
        let result = parse_tool_input("Write", &write_input);
        assert!(matches!(result, ToolInput::Write { file_path } if file_path == "/tmp/out.rs"));

        let edit_input = serde_json::json!({"file_path": "/tmp/edit.rs"});
        let result = parse_tool_input("Edit", &edit_input);
        assert!(matches!(result, ToolInput::Edit { file_path } if file_path == "/tmp/edit.rs"));

        let glob_input = serde_json::json!({"pattern": "**/*.rs"});
        let result = parse_tool_input("Glob", &glob_input);
        assert!(matches!(result, ToolInput::Glob { pattern } if pattern == "**/*.rs"));

        let grep_input = serde_json::json!({"pattern": "fn main"});
        let result = parse_tool_input("Grep", &grep_input);
        assert!(matches!(result, ToolInput::Grep { pattern } if pattern == "fn main"));

        let other_input = serde_json::json!({"foo": "bar"});
        let result = parse_tool_input("UnknownTool", &other_input);
        assert!(matches!(result, ToolInput::Other { tool_name, .. } if tool_name == "UnknownTool"));
    }

    #[test]
    fn test_tool_input_file_path() {
        let read = ToolInput::Read {
            file_path: "/tmp/a.rs".to_string(),
        };
        assert_eq!(read.file_path(), Some("/tmp/a.rs"));

        let write = ToolInput::Write {
            file_path: "/tmp/b.rs".to_string(),
        };
        assert_eq!(write.file_path(), Some("/tmp/b.rs"));

        let edit = ToolInput::Edit {
            file_path: "/tmp/c.rs".to_string(),
        };
        assert_eq!(edit.file_path(), Some("/tmp/c.rs"));

        let bash = ToolInput::Bash {
            command: "ls".to_string(),
        };
        assert_eq!(bash.file_path(), None);

        let glob = ToolInput::Glob {
            pattern: "*.rs".to_string(),
        };
        assert_eq!(glob.file_path(), None);
    }
}
