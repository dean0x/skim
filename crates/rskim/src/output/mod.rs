//! Three-tier parse degradation output (#41)
//!
//! Provides ParseResult enum (Full/Degraded/Passthrough), output cleaning
//! (ANSI stripping, token-aware truncation, and filter transparency headers.

// Infrastructure module — canonical, tee, and several items here (OutputMode,
// PassthroughTruncator, FilterTransparencyHeader) have consumers arriving in
// Phase B tickets; suppress dead_code until those callers land.
#![allow(dead_code)]

pub(crate) mod canonical;
pub(crate) mod fidelity;
pub(crate) mod guardrail;
pub(crate) mod tee;
pub(crate) mod warnings;

use std::borrow::Cow;
use std::io::{self, Write};
use std::path::Path;

use crate::cmd::execution::OutputFormat;
use crate::tokens;

/// Canonical escape-hatch remedy appended to every ADR-011 class-1 elision
/// marker.  Single source of truth — `process.rs` and `cascade.rs` import
/// this via `use crate::output::ELISION_HINT` rather than defining their own.
pub(crate) const ELISION_HINT: &str = "SKIM_PASSTHROUGH=1 for full output";

/// Strict output ceiling in Unicode scalar values, not bytes.
/// Claude Code persists output at about 30,000 characters and exposes a prefix.
/// This margin assumes scalar-value counts; a UTF-16 limit consumes two units
/// per non-BMP character, so the margin covers about 1,000 such characters.
pub(crate) const MAX_STDOUT_CHARS: usize = 29_000;

/// Accept only complete output strictly below the shared character ceiling.
pub(crate) fn within_output_limit(chars: usize) -> bool {
    chars < MAX_STDOUT_CHARS
}

// ============================================================================
// Text escapes
// ============================================================================

/// The bytes of a path.
fn path_bytes(path: &Path) -> Cow<'_, [u8]> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Cow::Borrowed(path.as_os_str().as_bytes())
    }
    #[cfg(not(unix))]
    {
        Cow::Owned(path.to_string_lossy().into_owned().into_bytes())
    }
}

/// A bidirectional format control: an embedding, an override or an isolate
/// (U+202A to U+202E, U+2066 to U+2069). It is not a control character, so
/// `char::is_control` misses it, yet it reorders the text around it on a
/// terminal and makes a name or a line read as another one. Letters of a
/// right-to-left script are not format controls and print as they are.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// A character that text output never prints raw: a control character or a
/// bidirectional format control.
fn is_hidden(c: char) -> bool {
    c.is_control() || is_bidi_control(c)
}

/// The path as text output prints it: as is, or C-quoted when it holds a
/// control character or a bidirectional format control, starts with a quote,
/// or is not UTF-8.
///
/// A reader must not take one name for the quoted form of another. The quoted
/// form of every path starts with `"`, so a name that prints as is can equal a
/// quoted form only when it starts with `"` too, and such a name is quoted.
/// The quoting also has an inverse: it escapes the backslash and the quote, so
/// each other backslash in the output starts an escape (`\n`, `\t`, `\r` or
/// `\ooo`) that stands for one byte, and reading the output back gives the
/// original bytes. Two different paths therefore never print as one name.
pub(crate) fn quote_path(path: &Path) -> String {
    let bytes = path_bytes(path);
    match std::str::from_utf8(&bytes) {
        Ok(text) if !text.starts_with('"') && !text.chars().any(is_hidden) => text.to_owned(),
        Ok(text) => {
            let mut out = String::with_capacity(text.len() + 2);
            out.push('"');
            for c in text.chars() {
                match c {
                    '\n' => out.push_str("\\n"),
                    '\t' => out.push_str("\\t"),
                    '\r' => out.push_str("\\r"),
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    // A C0 control, a C1 control or a bidirectional format
                    // control: the octal escape of each UTF-8 byte.
                    c if is_hidden(c) => {
                        let mut buf = [0u8; 4];
                        for b in c.encode_utf8(&mut buf).bytes() {
                            out.push_str(&format!("\\{b:03o}"));
                        }
                    }
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        Err(_) => {
            let mut out = String::with_capacity(bytes.len() + 2);
            out.push('"');
            for &b in bytes.iter() {
                match b {
                    b'\n' => out.push_str("\\n"),
                    b'\t' => out.push_str("\\t"),
                    b'\r' => out.push_str("\\r"),
                    b'"' => out.push_str("\\\""),
                    b'\\' => out.push_str("\\\\"),
                    0x20..=0x7E => out.push(char::from(b)),
                    _ => out.push_str(&format!("\\{b:03o}")),
                }
            }
            out.push('"');
            out
        }
    }
}

/// `text` with every control character and bidirectional format control made
/// visible: C0 controls except TAB, and DEL, as `\xHH`; C1 controls and
/// bidirectional format controls as `\u{HH}`.
pub(crate) fn escape_text(text: &str) -> Cow<'_, str> {
    let hidden = |c: char| {
        (c.is_ascii_control() && c != '\t')
            || ('\u{80}'..='\u{9f}').contains(&c)
            || is_bidi_control(c)
    };
    if !text.chars().any(hidden) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if c.is_ascii_control() && c != '\t' {
            out.push_str(&format!("\\x{:02X}", c as u32));
        } else if ('\u{80}'..='\u{9f}').contains(&c) || is_bidi_control(c) {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// Select the singular form for a count of one. Use the plural for all other counts.
pub(crate) fn counted_form<'a>(is_one: bool, one: &'a str, many: &'a str) -> &'a str {
    if is_one { one } else { many }
}

/// The text of a stored line as output prints it. A match line drops its
/// leading blanks; a context line keeps them. A clipped line ends with the
/// number of bytes cut.
pub(crate) fn shown_text(text: &str, truncated_bytes: u32, trim: bool) -> String {
    let body = if trim { text.trim_start() } else { text };
    let mut shown = escape_text(body).into_owned();
    if truncated_bytes > 0 {
        let unit = counted_form(truncated_bytes == 1, "byte", "bytes");
        shown.push_str(&format!("…[+{truncated_bytes} {unit}]"));
    }
    shown
}

/// Most bytes of a command that a usage error prints.
const MAX_COMMAND_BYTES: usize = 4096;

/// The command `words args…` as one line that a user can paste into a POSIX
/// shell, bash or zsh, or `None` when skim cannot write it safely.
///
/// The shell gives the program exactly `args`: nothing expands. `None` when an
/// argument has no safe quoted form (see [`shell_quoted`]) or the line is
/// longer than [`MAX_COMMAND_BYTES`]. A caller then prints no command.
pub(crate) fn shell_command(words: &[&str], args: &[String]) -> Option<String> {
    let mut line = words.join(" ");
    for arg in args {
        line.push(' ');
        line.push_str(&shell_quoted(arg)?);
        if line.len() > MAX_COMMAND_BYTES {
            return None;
        }
    }
    Some(line)
}

/// `arg` as one shell word.
///
/// An argument of plain characters stays as it is. Any other argument goes in
/// single quotes, where the shell expands nothing, and each `'` in it becomes
/// `'\''`.
///
/// `None` for an argument with a character that Rust Debug output escapes,
/// other than a quote or a backslash: a control character (a line end too), a
/// format or bidirectional control, or an invisible character. Such a
/// character can change what the terminal shows, or end the line at the paste.
/// `None` also for an argument that needs quotes on a platform other than
/// unix, because `cmd.exe` does not read single quotes.
fn shell_quoted(arg: &str) -> Option<Cow<'_, str>> {
    let shows_as_is = |c: char| matches!(c, '\'' | '"' | '\\') || c.escape_debug().eq([c]);
    if !arg.chars().all(shows_as_is) {
        return None;
    }
    // zsh expands a word that starts with `=`.
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./:,+@%=".contains(c);
    if !arg.is_empty() && !arg.starts_with('=') && arg.chars().all(plain) {
        return Some(Cow::Borrowed(arg));
    }
    cfg!(unix).then(|| Cow::Owned(format!("'{}'", arg.replace('\'', r"'\''"))))
}

// ============================================================================
// ParseResult<T> — three-tier parse degradation
// ============================================================================

/// Result of parsing external process output through three degradation tiers.
///
/// - `Full`: clean parse, no issues
/// - `Degraded`: partially parsed with warning markers
/// - `Passthrough`: unparseable, returned as-is (always `String`)
/// - `RawPassthrough`: payload-less signal — execution.rs serves `CommandOutput::stdout`
///   byte-faithfully without cloning it into the parse result
#[derive(Debug, Clone)]
pub(crate) enum ParseResult<T> {
    Full(T),
    Degraded(T, Vec<String>),
    /// Always `String` regardless of `T` — content could not be parsed.
    Passthrough(String),
    /// Payload-less passthrough signal: execution.rs serves `CommandOutput::stdout`
    /// byte-faithfully without cloning it into the parse result.
    ///
    /// Used by pure-passthrough handlers (grep, rg) where the parse function would
    /// otherwise clone the entire stdout into the enum payload only to have it
    /// re-read immediately by `serialize_output`.  The caller
    /// (`run_parsed_command_with_exit`) detects this variant and emits from
    /// `output.stdout` directly — no content round-trip through the enum.
    ///
    /// `content()` returns `""` for this variant; callers that need the
    /// original bytes must read from `CommandOutput::stdout` directly.
    /// `to_json_envelope()` is unreachable for this variant (execution.rs handles
    /// it before reaching `serialize_output`).
    RawPassthrough,
}

impl<T> ParseResult<T> {
    /// Change the parsed value. The tier, the markers and a raw text stay.
    pub(crate) fn map<U>(self, change: impl FnOnce(T) -> U) -> ParseResult<U> {
        match self {
            ParseResult::Full(value) => ParseResult::Full(change(value)),
            ParseResult::Degraded(value, markers) => ParseResult::Degraded(change(value), markers),
            ParseResult::Passthrough(text) => ParseResult::Passthrough(text),
            ParseResult::RawPassthrough => ParseResult::RawPassthrough,
        }
    }

    /// Returns `true` if this is a `Full` result.
    pub(crate) fn is_full(&self) -> bool {
        matches!(self, ParseResult::Full(_))
    }

    /// Returns `true` if this is a `Degraded` result.
    pub(crate) fn is_degraded(&self) -> bool {
        matches!(self, ParseResult::Degraded(_, _))
    }

    /// Returns `true` if this is a `Passthrough` or `RawPassthrough` result.
    pub(crate) fn is_passthrough(&self) -> bool {
        matches!(
            self,
            ParseResult::Passthrough(_) | ParseResult::RawPassthrough
        )
    }

    /// Returns the tier name as a static string.
    pub(crate) fn tier_name(&self) -> &'static str {
        match self {
            ParseResult::Full(_) => "full",
            ParseResult::Degraded(_, _) => "degraded",
            ParseResult::Passthrough(_) | ParseResult::RawPassthrough => "passthrough",
        }
    }

    /// The [`Completeness`] of this result's **JSON envelope** (ADR-011 / D1).
    ///
    /// Derived, not declared, because the tier already carries the answer:
    ///
    /// - `Passthrough(raw)` / `RawPassthrough` — the envelope embeds the tool's
    ///   bytes verbatim as `{"tier":"passthrough","raw":…}`.  Every byte is
    ///   present in a different encoding: [`Completeness::Reencoded`].
    /// - `Full(inner)` / `Degraded(inner, _)` — a parser summarised the tool's
    ///   output into a typed struct; the un-modelled remainder (unrecognised
    ///   lines, formatting, ordering detail) is gone: [`Completeness::Lossy`].
    ///
    /// The text path must NOT use this — it has `fidelity::view_differs` for a
    /// byte-level answer.  This is the JSON path's substitute for that
    /// comparison, which a re-encoded envelope makes meaningless.
    pub(crate) fn completeness(&self) -> fidelity::Completeness {
        match self {
            ParseResult::Passthrough(_) | ParseResult::RawPassthrough => {
                fidelity::Completeness::Reencoded
            }
            ParseResult::Full(_) | ParseResult::Degraded(_, _) => fidelity::Completeness::Lossy,
        }
    }
}

impl<T: AsRef<str>> ParseResult<T> {
    /// Read access to inner content for all tiers.
    ///
    /// Returns `""` for [`ParseResult::RawPassthrough`]; callers must read from
    /// `CommandOutput::stdout` directly for that variant.
    pub(crate) fn content(&self) -> &str {
        match self {
            ParseResult::Full(inner) | ParseResult::Degraded(inner, _) => inner.as_ref(),
            ParseResult::Passthrough(s) => s.as_str(),
            ParseResult::RawPassthrough => "",
        }
    }

    /// Write degradation markers to the given writer.
    ///
    /// - `Full`: writes nothing
    /// - `Degraded`: writes each marker as `[skim:warning]` line (only when debug enabled)
    /// - `Passthrough`: writes a `[skim:notice]` line (only when debug enabled)
    ///
    /// When debug mode is disabled (the default), this is a no-op for all tiers.
    /// Enable with `--debug` CLI flag or `SKIM_DEBUG=1` env var.
    pub(crate) fn emit_markers(&self, writer: &mut impl Write) -> io::Result<()> {
        if !crate::debug::is_debug_enabled() {
            return Ok(());
        }
        match self {
            ParseResult::Full(_) => Ok(()),
            ParseResult::Degraded(_, markers) => {
                for marker in markers {
                    writeln!(writer, "[skim:warning] {marker}")?;
                }
                Ok(())
            }
            ParseResult::Passthrough(_) | ParseResult::RawPassthrough => {
                writeln!(
                    writer,
                    "[skim:notice] output passed through without parsing"
                )
            }
        }
    }
}

impl<T: serde::Serialize> ParseResult<T> {
    /// Serialize the parse result as a JSON string suitable for `--json` output.
    ///
    /// - `Full(result)` -> direct JSON serialization (no envelope -- preserves existing behavior)
    /// - `Degraded(result, warnings)` -> `{"tier":"degraded","warnings":[...],"result":{...}}`
    /// - `Passthrough(raw)` -> `{"tier":"passthrough","raw":"..."}`
    pub(crate) fn to_json_envelope(&self) -> serde_json::Result<String> {
        match self {
            ParseResult::Full(inner) => serde_json::to_string(inner),
            ParseResult::Degraded(inner, warnings) => {
                let val = serde_json::json!({
                    "tier": "degraded",
                    "warnings": warnings,
                    "result": inner,
                });
                serde_json::to_string(&val)
            }
            ParseResult::Passthrough(raw) => {
                let val = serde_json::json!({
                    "tier": "passthrough",
                    "raw": raw,
                });
                serde_json::to_string(&val)
            }
            ParseResult::RawPassthrough => {
                // RawPassthrough carries no payload; execution.rs handles this variant
                // directly from CommandOutput::stdout before reaching to_json_envelope().
                // This arm is unreachable in correct usage.
                unreachable!(
                    "RawPassthrough has no payload for JSON serialization; \
                     execution.rs must handle it before calling to_json_envelope()"
                )
            }
        }
    }
}

impl<T: Into<String>> ParseResult<T> {
    /// Consuming access to inner content as `String`.
    ///
    /// Returns `String::new()` for [`ParseResult::RawPassthrough`]; callers must
    /// read from `CommandOutput::stdout` directly for that variant.
    pub(crate) fn into_content(self) -> String {
        match self {
            ParseResult::Full(inner) | ParseResult::Degraded(inner, _) => inner.into(),
            ParseResult::Passthrough(s) => s,
            ParseResult::RawPassthrough => String::new(),
        }
    }
}

// ============================================================================
// OutputMode
// ============================================================================

/// Controls how much cleaning is applied to passthrough output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputMode {
    /// Full cleaning pipeline: ANSI strip + progress collapse + deduplication.
    Compact,
    /// Minimal cleaning: ANSI strip only (preserves progress lines and duplicates).
    Verbose,
}

impl OutputMode {
    /// Derive output mode from a process exit code.
    ///
    /// - `0` → `Compact` (success, clean output)
    /// - non-zero → `Verbose` (failure, preserve everything for debugging)
    pub(crate) fn from_exit_code(code: i32) -> Self {
        if code == 0 {
            OutputMode::Compact
        } else {
            OutputMode::Verbose
        }
    }

    /// Derive output mode from an optional exit code.
    ///
    /// - `Some(code)` → delegates to `from_exit_code`
    /// - `None` (signal kill, no exit code) → `Verbose`
    pub(crate) fn from_optional_exit_code(code: Option<i32>) -> Self {
        code.map_or(OutputMode::Verbose, Self::from_exit_code)
    }
}

// ============================================================================
// PassthroughCleaner — module-level functions
// ============================================================================

/// Strip ANSI escape sequences from the input string.
///
/// Delegates to [`strip_escape_sequences`], which removes only ESC-rooted
/// sequences (CSI, OSC, 2-byte) while leaving every other byte — including
/// TABs and C0 controls — unchanged.  Unterminated or overlong sequences are
/// emitted literally rather than silently dropped (#317 / PF-006 / #465).
pub(crate) fn strip_ansi(input: &str) -> String {
    strip_escape_sequences(input)
}

/// Remove only ANSI/VT escape sequences from `input`, leaving every other byte
/// (including TABs and C0 controls) unchanged.
///
/// Handled sequence types:
/// - CSI: `ESC [ <parameter bytes> <final byte 0x40..=0x7e>`
/// - OSC: `ESC ] <text> BEL`  or  `ESC ] <text> ESC \` (ST)
/// - 2-byte: `ESC x` where `x` is in `0x20..=0x7e` — both bytes discarded
///
/// **Bounded scanning (#317 / "compress, never truncate"):**
/// Both CSI and OSC loops are capped at [`MAX_SEQ_SCAN`] bytes.  If that bound
/// is exceeded, if the input ends before a sequence terminator is found, or if a
/// byte that cannot legally appear in the sequence body is encountered (a CSI
/// byte outside `0x20..=0x3f`, or a C0 control other than BEL/ESC inside an OSC
/// body — e.g. a newline), the consumed bytes (including the leading `ESC` and
/// type byte) are emitted **literally** rather than silently dropped.  This
/// body-validity bail is what stops a malformed `ESC [ 3 2` from scanning across
/// a newline and swallowing it plus the next letter.  Losing content is the failure
/// mode we are eliminating; the safe direction is "if this doesn't look like a
/// real sequence, keep it".
///
/// **Bare-ESC safety:** the byte after `ESC` is peeked before consuming.  Only
/// bytes in `0x20..=0x7e` (valid 2-byte-sequence second bytes) are consumed.
/// A control character following `ESC` (e.g. `\n`, `\t`) is left in the stream
/// and the lone `ESC` is emitted literally, preventing two lines from merging.
///
/// # Why not `strip_ansi_escapes::strip_str`?
///
/// That crate drives a `vte` state machine that emits only printables + `\n`,
/// silently discarding ALL C0 control bytes — including TABs (`0x09`).  When one
/// ESC byte is present anywhere in the buffer the entire buffer is re-encoded,
/// destroying tabs on every line.  This is a #317 violation (PF-006 / issue #465).
fn strip_escape_sequences(input: &str) -> String {
    /// Maximum bytes to scan inside a single escape-sequence body.
    ///
    /// No valid ANSI/VT sequence exceeds a few hundred bytes.  Sequences that
    /// go beyond this bound are not real escape sequences; emit them literally
    /// so the reader sees the content rather than losing it silently (#317).
    const MAX_SEQ_SCAN: usize = 2048;

    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    loop {
        let c = match chars.next() {
            None => break,
            Some(c) => c,
        };
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        // ESC byte — peek at the next character to determine sequence type.
        // Peekable lets us inspect without consuming, so control characters
        // (e.g. `\n`) are never eaten by the bare-ESC arm.
        match chars.peek().copied() {
            // CSI: ESC [ <params> <final byte in 0x40..=0x7e>
            Some('[') => {
                chars.next(); // consume `[`
                let mut seq_buf = String::new();
                let mut terminated = false;
                for b in chars.by_ref() {
                    seq_buf.push(b);
                    if ('\x40'..='\x7e').contains(&b) {
                        terminated = true;
                        break; // final byte consumed; sequence complete
                    }
                    if !('\x20'..='\x3f').contains(&b) {
                        // Not a valid CSI parameter (0x30..=0x3f) or intermediate
                        // (0x20..=0x2f) byte — e.g. a newline, TAB, or non-ASCII
                        // char.  This is not a real CSI sequence, so stop scanning
                        // and emit what we consumed literally.  Without this bail a
                        // malformed `ESC [ 3 2` would keep scanning across the
                        // newline and swallow it plus the next letter (the first
                        // byte in 0x40..=0x7e), merging two lines and losing
                        // content (#317).
                        break;
                    }
                    if seq_buf.len() >= MAX_SEQ_SCAN {
                        break; // safety bound exceeded
                    }
                }
                if !terminated {
                    // Unterminated or overlong — emit literally to preserve content.
                    out.push('\x1b');
                    out.push('[');
                    out.push_str(&seq_buf);
                }
                // terminated == true: sequence fully consumed and stripped
            }
            // OSC: ESC ] <text> BEL  |  ESC ] <text> ESC \(ST)
            //
            // Track whether the previous char was ESC so ST (ESC \) can be
            // detected without calling `chars.next()` inside a `by_ref()` loop
            // (which would require a second mutable borrow of `chars`).
            Some(']') => {
                chars.next(); // consume `]`
                let mut seq_buf = String::new();
                let mut prev_esc = false;
                let mut terminated = false;
                for b in chars.by_ref() {
                    if b == '\x07' {
                        terminated = true;
                        break; // BEL terminates OSC
                    }
                    if prev_esc && b == '\\' {
                        terminated = true;
                        break; // ST = ESC \ terminates OSC
                    }
                    if b < '\x20' && b != '\x1b' {
                        // A C0 control other than BEL (handled above) or ESC (the
                        // first byte of ST) cannot appear in an OSC string body.
                        // Bail and emit literally rather than scanning across a
                        // newline and swallowing subsequent lines up to the next
                        // stray BEL/ST (#317).
                        seq_buf.push(b);
                        break;
                    }
                    seq_buf.push(b);
                    prev_esc = b == '\x1b';
                    if seq_buf.len() >= MAX_SEQ_SCAN {
                        break; // safety bound exceeded
                    }
                }
                if !terminated {
                    // Unterminated or overlong — emit literally to preserve content.
                    out.push('\x1b');
                    out.push(']');
                    out.push_str(&seq_buf);
                }
                // terminated == true: sequence fully consumed and stripped
            }
            // 2-byte sequence: only consume the second byte if it is in the
            // valid ESC-Fe / ESC-Fp / ESC-Fs range (0x20..=0x7e — covers both
            // finals and intermediates).  Control characters (< 0x20) are NOT
            // valid second bytes; leave them in the stream and emit `ESC`
            // literally so a lone ESC before `\n` does not merge two lines.
            Some(c2) if ('\x20'..='\x7e').contains(&c2) => {
                chars.next(); // consume valid 2-byte sequence second byte
                // ESC + c2 stripped (standard 2-byte VT sequence)
            }
            // ESC followed by a control character or end-of-input:
            // emit `ESC` literally and leave the following character in stream.
            _ => {
                out.push('\x1b');
            }
        }
    }
    out
}

/// Strip ANSI escape sequences with a fast-path borrow.
///
/// When no ESC byte (`0x1b`) is present in `input`, returns `Cow::Borrowed(input)`
/// without any allocation. Only allocates when ANSI escapes are actually present.
///
/// The underlying scanner ([`strip_escape_sequences`]) removes only ESC-rooted
/// sequences (CSI, OSC, 2-byte), leaving every other byte — including TABs and
/// other C0 controls — unchanged.  This avoids the PF-006 / #465 regression where
/// `strip_ansi_escapes::strip_str` discarded ALL C0 controls including TABs.
///
/// Use this in hot paths where the input may already be clean (e.g. when the
/// spawn path has already stripped ANSI before passing the string to a parser).
#[inline]
pub(crate) fn strip_ansi_cow(input: &str) -> std::borrow::Cow<'_, str> {
    if input.as_bytes().contains(&0x1b) {
        std::borrow::Cow::Owned(strip_escape_sequences(input))
    } else {
        std::borrow::Cow::Borrowed(input)
    }
}

// ============================================================================
// PassthroughTruncator
// ============================================================================

/// Token-aware truncation of passthrough content.
pub(crate) struct PassthroughTruncator;

impl PassthroughTruncator {
    /// Truncate content to fit within a token budget.
    ///
    /// Algorithm:
    /// - Split into lines, accumulate tokens line by line (O(n) forward scan)
    /// - Stop when budget is reached, append `\n[... truncated N lines]`
    /// - Edge case: single very long line → byte-level binary search for
    ///   approximate token boundary
    /// - Edge case: `token_budget == 0` → return just the truncation marker
    pub(crate) fn truncate_to_budget(content: &str, token_budget: usize) -> anyhow::Result<String> {
        // Edge case: zero budget
        if token_budget == 0 {
            let total_lines = content.lines().count();
            if total_lines == 0 && content.is_empty() {
                return Ok(String::new());
            }
            return Ok(format!("\n[... truncated {total_lines} lines]"));
        }

        // Check if content already fits
        let total_tokens = tokens::count_tokens(content)?;
        if total_tokens <= token_budget {
            return Ok(content.to_string());
        }

        let lines: Vec<&str> = content.split('\n').collect();

        // Edge case: single line (no \n breaks) that exceeds budget
        if lines.len() == 1 {
            return Self::truncate_single_line(content, token_budget);
        }

        // Forward scan: accumulate tokens line by line
        let mut accumulated_tokens: usize = 0;
        let mut kept_lines: Vec<&str> = Vec::new();

        for (i, line) in lines.iter().enumerate() {
            // Count tokens for this line (include the \n separator except for last line)
            let line_with_newline = if i < lines.len() - 1 {
                format!("{line}\n")
            } else {
                line.to_string()
            };
            let line_tokens = tokens::count_tokens(&line_with_newline)?;

            if accumulated_tokens + line_tokens > token_budget {
                // This line would exceed budget
                let truncated_count = lines.len() - kept_lines.len();
                let mut result = kept_lines.join("\n");
                result.push_str(&format!("\n[... truncated {truncated_count} lines]"));
                return Ok(result);
            }

            accumulated_tokens += line_tokens;
            kept_lines.push(line);
        }

        // Should not reach here given the early total_tokens check, but be safe
        Ok(content.to_string())
    }

    /// Truncate a single long line using byte-level binary search to find
    /// the approximate token boundary.
    fn truncate_single_line(line: &str, token_budget: usize) -> anyhow::Result<String> {
        let bytes = line.as_bytes();
        let mut lo: usize = 0;
        let mut hi: usize = bytes.len();
        let mut best: usize = 0;

        while lo <= hi {
            let mid = lo + (hi - lo) / 2;

            // Find a valid UTF-8 char boundary at or before `mid`
            let boundary = Self::floor_char_boundary(line, mid);

            let substr = &line[..boundary];
            let count = tokens::count_tokens(substr)?;

            if count <= token_budget {
                best = boundary;
                if mid == bytes.len() || boundary == bytes.len() {
                    break;
                }
                lo = mid + 1;
            } else {
                if mid == 0 {
                    break;
                }
                hi = mid.saturating_sub(1);
            }
        }

        let mut result = line[..best].to_string();
        result.push_str("\n[... truncated 1 lines]");
        Ok(result)
    }

    /// Find the largest char boundary <= `index` in the string.
    fn floor_char_boundary(s: &str, index: usize) -> usize {
        if index >= s.len() {
            return s.len();
        }
        // Walk backwards to find a valid char boundary
        let mut i = index;
        while i > 0 && !s.is_char_boundary(i) {
            i -= 1;
        }
        i
    }
}

// ============================================================================
// Loud elision markers (#317)
// ============================================================================

/// Build a loud elision marker for output that was bounded by a safety guardrail.
///
/// Skim's contract is "compress, never truncate": wrappers may re-encode output
/// but must never silently show less than the raw tool. When a hard bound is
/// genuinely unavoidable, the elision must state exact counts and how to get
/// the rest. Returns `None` when nothing was omitted (`shown >= total`), so
/// callers can unconditionally `extend()`/`push()` the result.
///
/// # Preferred `unit` strings
///
/// Use these terms consistently across all call sites to keep elision notices
/// uniform (prevent string drift as new callers are added):
///
/// | Context                    | `unit` string     |
/// |----------------------------|-------------------|
/// | table / query result rows  | `"rows"`          |
/// | file body / release notes  | `"body lines"`    |
/// | release / workflow assets  | `"assets"`        |
/// | object keys (JSON/curl)    | `"object keys"`   |
/// | generic line output        | `"lines"`         |
/// | diff file counts           | `"files"`         |
///
/// For streaming sites where the total is unknowable, use
/// [`elision_marker_unbounded`] instead (its `unit` follows the same table).
pub(crate) fn elision_marker(shown: usize, total: usize, unit: &str) -> Option<String> {
    if shown >= total {
        return None;
    }
    let omitted = total - shown;
    Some(format!(
        "[skim] {omitted} {unit} omitted ({shown} of {total} shown) — {ELISION_HINT}"
    ))
}

/// [`elision_marker`] with a caller-supplied remedy clause, for a bound whose
/// total is known and whose remedy is not `SKIM_PASSTHROUGH=1`.
///
/// Returns `None` when nothing was omitted (`shown >= total`). The marker
/// states the kept and the total count exactly:
/// `[skim] lines elided beyond 10000 of 48213 — use -c or -l for every file`.
/// `remedy` is an imperative clause without leading punctuation, as for
/// [`elision_marker_unbounded_with_remedy`].
pub(crate) fn elision_marker_with_remedy(
    shown: usize,
    total: usize,
    unit: &str,
    remedy: &str,
) -> Option<String> {
    (shown < total)
        .then(|| elision_marker_unbounded_with_remedy(&format!("{shown} of {total}"), unit, remedy))
}

/// [`elision_marker_unbounded`] with a caller-supplied remedy clause.
///
/// The standard remedy — `SKIM_PASSTHROUGH=1 for full output` — is only useful
/// when passthrough mode is *not* already active.  Inside the escape hatch it is
/// circular advice: the reader has already taken it, and repeating it tells them
/// nothing they can act on.  Loss-bearing markers are unconditional by ADR-011
/// class 1, so the marker must still fire there; this constructor is how such a
/// site keeps the marker while making its remedy actionable.
///
/// `remedy` is an imperative clause without leading punctuation, e.g.
/// `"run 'grep' directly for the full stream"`.
pub(crate) fn elision_marker_unbounded_with_remedy(
    shown_desc: &str,
    unit: &str,
    remedy: &str,
) -> String {
    format!("[skim] {unit} elided beyond {shown_desc} — {remedy}")
}

/// Streaming variant of [`elision_marker`] for sites where the total is
/// unknowable (the input is consumed incrementally and elision happens
/// mid-stream). `shown_desc` describes what WAS kept (e.g. `"first 64 KiB"`).
pub(crate) fn elision_marker_unbounded(shown_desc: &str, unit: &str) -> String {
    elision_marker_unbounded_with_remedy(shown_desc, unit, ELISION_HINT)
}

/// Marker for a `git log` view that leaves out commit bodies (ADR-011 class 1).
/// `None` if no listed commit has a body.
pub(crate) fn hidden_bodies_marker(bodies: usize, commits: usize) -> Option<String> {
    (bodies > 0).then(|| {
        format!(
            "[skim] git log: commit bodies are hidden ({bodies} of {commits} commits have one) \
             — {ELISION_HINT}"
        )
    })
}

/// Canonical compressed-output hint emitted to stderr for a non-zero exit
/// that skim has compressed (expected failure path).
///
/// Used by [`crate::cmd::test::shared::emit_failure_hint`] and the notice
/// matrix in `crate::cmd::execution::emit_compressed_hint_if_due` to keep the
/// hint string byte-identical across both paths — single source of truth
/// (#317). Both write it before the body.
pub(crate) fn compressed_output_hint(code: i32) -> String {
    format!("[skim] compressed output (exit {code}). {ELISION_HINT}.")
}

/// Diagnostic-summary marker for the build family (ADR-011 class 1 —
/// unconditional).
///
/// Build parsers reduce each compiler diagnostic to a single line
/// (`error[E0499]: cannot borrow … in src/main.rs:5`) and discard the rest of
/// what the tool attached to it. WHICH parts those are differs per parser —
/// [`diagnostic_class_for`] holds the verified per-family answer. For cargo,
/// measured on rustc 1.96.0 via `cargo build --message-format=json`: one E0499
/// carries a 316-byte `rendered` source-snippet frame and two `help`/`note`
/// children, of which the served line keeps 83 bytes, and the trailing
/// `rustc --explain` pointer arrives at `level: "failure-note"` and matches no
/// arm of the parser's level match.
///
/// # Why a class-1 marker, not a class-2 banner
///
/// It fires only on the net-savings guard's `Keep` branch — the branch where
/// the reader is served the summary *instead of* the child's own bytes. On the
/// `Passthrough` branch raw carries every one of those dropped parts, so a
/// marker there would claim a loss that did not occur. Class 1 is unconditional
/// and NOT gated by `SKIM_DEBUG`; do not re-conflate it with the debug-gated
/// raw-fallback banners.
///
/// `diagnostics` is the exact count the parser reported (`errors + warnings`),
/// so the reader can size what is missing. The caller suppresses the marker
/// entirely when the count is zero: a build with no diagnostics has no
/// diagnostic bodies to drop, and the summary line is then the whole truth.
///
/// The parenthetical comes from [`diagnostic_class_for`], keyed on the program,
/// because this one marker serves five parsers with five different discard sets.
/// It was hard-coded to rustc's classes, so `skim make` announced "help/note
/// lines, explain hints dropped" — three classes `make` never emits — and said
/// nothing about what its own parser had dropped. "A tool that emits none of a
/// given kind simply has none to drop" was the hedge that made that look
/// acceptable; ADR-011's 2026-09-24 amendment judges a marker by what the reader
/// is TOLD, and naming absent classes is the misstatement it ranks *below*
/// omission.
///
/// # Remedy (consistency-01)
///
/// `remedy_for` is called with `passthrough_reproduces_argv: false`. That is the
/// honest value here, and the reason its narrow arm had to widen past `Json`:
/// `SKIM_PASSTHROUGH=1` is a measured NO-OP for the build family off a TTY
/// (PF-039, Active). The convergence gate in `cmd/dispatch.rs` declines while
/// `handler_reads_stdin` is true — which off a TTY is every multi-level
/// dispatcher, `cargo` included — and `cmd/build/mod.rs`'s `run_parsed_command`
/// has no passthrough branch of its own: it always spawns and always
/// summarises. Every agent harness and CI job reads this marker from
/// exactly that non-TTY position, so the canonical hint would be a class-1
/// marker advertising a hatch the invocation printing it cannot use.
///
/// # The warning roll-up is a SECOND elided class
///
/// [`diagnostic_class_for`] names what a parser discards from EVERY diagnostic.
/// `rolled_up_warnings` names a loss that fires only above a volume bound:
/// `cmd::build::cargo::WARNING_DETAIL_MAX` (50). Above it, `summarise_warnings`
/// replaces the per-warning diagnostics wholesale with by-lint-code counts, so
/// `warning[dead_code]: unused variable: v17 in src/lib.rs:17` is served as
/// `dead_code: 51 occurrence(s)`. Every warning is still COUNTED — the buckets
/// sum to the total by construction — but the message text and the `file:line`
/// locations are gone, and those are the actionable half.
///
/// Without this clause the marker named cargo's fixed discard set and stopped,
/// so a reader at that volume was told snippets went and told NOTHING about the
/// warning text and locations that went with them. ADR-011's 2026-09-24
/// amendment ranks a marker that misstates its elided class *below* one that
/// omits it, because naming the wrong class sends the reader looking for
/// content they were not served — and "snippets dropped" is exactly that when
/// the messages went too.
///
/// It is appended INSIDE the class parenthetical rather than beside it, which
/// keeps that parenthetical's single meaning: everything in it is what the
/// reader did not get. A second parenthetical would split one answer across two
/// and invite reading the roll-up as a property of the summary rather than as
/// another thing missing from it.
///
/// `0` means no roll-up happened, and the clause is then absent entirely —
/// including its `; ` separator. Below the bound every warning keeps its
/// message and location, so the clause would be a false claim of loss on the
/// same footing as the `diagnostics == 0` suppression above. The count is never
/// `1` when present (the bound is 50), so the plural needs no agreement arm.
///
/// ```text
/// [skim] cargo: 2 diagnostics summarised (source snippets, help/note lines, explain hints dropped) — run 'cargo' directly for the full output
/// [skim] cargo: 53 diagnostics summarised (source snippets, help/note lines, explain hints dropped; 51 warnings rolled up to lint-code counts, per-warning messages and locations dropped) — run 'cargo' directly for the full output
/// ```
pub(crate) fn diagnostics_summary_marker(
    program: &str,
    diagnostics: usize,
    rolled_up_warnings: usize,
) -> String {
    let remedy = fidelity::remedy_for(&fidelity::RemedyCtx {
        tool: program,
        output_format: OutputFormat::Text,
        passthrough_reproduces_argv: false,
    });
    let unit = if diagnostics == 1 {
        "diagnostic"
    } else {
        "diagnostics"
    };
    let class = diagnostic_class_for(program);
    let roll_up = if rolled_up_warnings > 0 {
        format!(
            "; {rolled_up_warnings} warnings rolled up to lint-code counts, \
             per-warning messages and locations dropped"
        )
    } else {
        String::new()
    };
    format!(
        "[skim] {program}: {diagnostics} {unit} summarised ({class}{roll_up}) \u{2014} {remedy}"
    )
}

/// The classes of per-diagnostic body a given build parser discards.
///
/// Keyed on the program because `cmd::build::run_parsed_command` is the single
/// sink for five parsers whose discard sets do not overlap, and naming one
/// parser's classes for another tool's output misstates the elision (ADR-011
/// class 1). Each arm was read off that parser rather than inferred:
///
/// - **cargo** — `cargo.rs::format_diagnostic` renders `level[code]: msg in
///   file:line` and keeps nothing else: the `rendered` source-snippet/caret
///   frame, the `help:`/`note:` children and the `rustc --explain` pointer
///   (which arrives at `level: "failure-note"` and matches no arm of the level
///   match) are all dropped.
/// - **tsc** — `tsc.rs::TSC_ERROR_RE` keeps `TSxxxx: msg (file:line)` per
///   matching line. The captured column is discarded, and so is every line the
///   pattern does not match: the indented related-information lines, the
///   trailing `Found N errors.` summary, and errors carrying no file position.
///   Source snippets are NOT in that list — the regex only matches tsc's
///   non-pretty form, which emits none.
/// - **make** — `make.rs::try_tier1_diagnostics` keeps GCC/Clang diagnostic
///   lines, make failure lines and linker errors. The compiler's source-snippet
///   and caret-frame lines do not match `GCC_DIAGNOSTIC_RE` and go, together
///   with the compiler invocation command lines, `Entering/Leaving directory`,
///   archiver lines and CMake `[ 25%]` progress lines.
/// - **gradle/gradlew** — `gradle.rs::try_tier1_diagnostics` keeps FAILED task
///   names (re-rendered as `Task :x FAILED`), Java/Kotlin diagnostics and the
///   build verdict. The `> Task :x UP-TO-DATE|FROM-CACHE|SKIPPED` progress
///   stream, the `* What went wrong:` / `* Try:` guidance blocks and exception
///   stack traces match nothing and are dropped — which is why this arm names
///   progress LINES rather than "task outcomes": a failed task's outcome does
///   reach the reader, as a summary line.
/// - **mvn/mvnw/maven** — `maven.rs::try_tier1_diagnostics` keeps every
///   `[ERROR]` and `[WARNING]` line, so a maven stack trace (which arrives
///   `[ERROR]`-prefixed) SURVIVES — the reason this arm does not claim stack
///   traces the way gradle's does. What it drops is the `[INFO]` stream: module
///   and phase context, the reactor summary, plugin progress.
///
/// The `_` arm is defensive. `cmd/build/mod.rs`'s dispatcher routes only the
/// eight names above, so no production call reaches it.
fn diagnostic_class_for(program: &str) -> &'static str {
    match program {
        "cargo" => "source snippets, help/note lines, explain hints dropped",
        "tsc" => "related-info lines, columns and the error summary dropped",
        "make" => "source snippets, compiler invocations and progress lines dropped",
        "gradle" | "gradlew" => "task progress lines, stack traces and failure guidance dropped",
        "mvn" | "mvnw" | "maven" => "[INFO] module and phase context dropped",
        _ => "per-diagnostic detail lines dropped",
    }
}

#[cfg(test)]
mod diagnostics_summary_marker_tests {
    use super::*;

    #[test]
    fn test_marker_names_tool_count_class_and_remedy() {
        let m = diagnostics_summary_marker("cargo", 2, 0);
        assert_eq!(
            m,
            "[skim] cargo: 2 diagnostics summarised \
             (source snippets, help/note lines, explain hints dropped) \
             \u{2014} run 'cargo' directly for the full output"
        );
    }

    /// ADR-011 class 1: the marker must carry an exact count, name the elided
    /// CLASS rather than only asserting "not raw", and print a remedy that is
    /// literally reachable — which for the build family is NOT
    /// `SKIM_PASSTHROUGH=1` (PF-039, consistency-01).
    #[test]
    fn test_marker_carries_exact_count_class_and_reachable_remedy() {
        let m = diagnostics_summary_marker("tsc", 17, 0);
        assert!(m.contains("17 diagnostics"), "exact count: {m}");
        assert!(
            m.contains("related-info lines"),
            "tsc's own elided class, not cargo's: {m}"
        );
        assert!(
            m.ends_with("run 'tsc' directly for the full output"),
            "the remedy must be one this invocation can actually use: {m}"
        );
        assert!(
            !m.contains(ELISION_HINT),
            "PF-039: the build family cannot reach the passthrough hatch: {m}"
        );
    }

    /// consistency-06: each parser family gets its OWN class clause.
    ///
    /// RED before this: one hard-coded parenthetical meant `skim make` and
    /// `skim tsc` announced rustc's `help/note` and `--explain` classes, which
    /// neither tool emits, and disclosed nothing their parsers had dropped.
    #[test]
    fn test_marker_class_is_per_parser_family() {
        let cargo = diagnostics_summary_marker("cargo", 1, 0);
        let make = diagnostics_summary_marker("make", 1, 0);
        let tsc = diagnostics_summary_marker("tsc", 1, 0);
        let gradle = diagnostics_summary_marker("gradlew", 1, 0);
        let maven = diagnostics_summary_marker("mvnw", 1, 0);

        assert!(cargo.contains("explain hints"), "{cargo}");
        assert!(!make.contains("explain hints"), "make emits none: {make}");
        assert!(!tsc.contains("explain hints"), "tsc emits none: {tsc}");
        assert!(
            !tsc.contains("source snippets"),
            "the tsc regex only matches the non-pretty form, which has none: {tsc}"
        );
        assert!(make.contains("compiler invocations"), "{make}");
        assert!(gradle.contains("stack traces"), "{gradle}");
        assert!(
            !maven.contains("stack traces"),
            "maven keeps [ERROR]-prefixed stack frames: {maven}"
        );
        assert!(maven.contains("[INFO]"), "{maven}");
    }

    /// Every spelling `cmd/build/mod.rs` routes reaches its family's clause —
    /// the aliases must not fall through to the defensive arm.
    #[test]
    fn test_diagnostic_class_covers_every_routed_spelling() {
        let fallback = diagnostic_class_for("__unrouted__");
        for program in [
            "cargo", "tsc", "make", "gradle", "gradlew", "mvn", "mvnw", "maven",
        ] {
            assert_ne!(
                diagnostic_class_for(program),
                fallback,
                "{program} is routed by the dispatcher and must own a clause"
            );
        }
        assert_eq!(
            diagnostic_class_for("gradle"),
            diagnostic_class_for("gradlew"),
            "the wrapper spelling is the same parser"
        );
        assert_eq!(
            diagnostic_class_for("mvn"),
            diagnostic_class_for("maven"),
            "every maven spelling shares one parser and one clause"
        );
    }

    #[test]
    fn test_marker_singular_for_one_diagnostic() {
        let m = diagnostics_summary_marker("cargo", 1, 0);
        assert!(m.contains("1 diagnostic summarised"), "{m}");
        assert!(!m.contains("1 diagnostics"), "{m}");
    }

    /// The by-lint-code roll-up is disclosed, inside the one parenthetical.
    ///
    /// RED before this: above `cmd::build::cargo::WARNING_DETAIL_MAX` the
    /// parser replaced every warning's message and `file:line` with a bucket
    /// count, and the marker still named only cargo's fixed discard set — the
    /// misstatement ADR-011's 2026-09-24 amendment ranks below omission.
    ///
    /// `53 = 51 warnings + 2 errors`: `diagnostics` is the full count and
    /// `rolled_up_warnings` is the warning subset, so the two are deliberately
    /// different numbers in this fixture. A test using one value for both would
    /// pass even if the call site passed the wrong one.
    #[test]
    fn test_marker_discloses_the_warning_roll_up() {
        let rolled = diagnostics_summary_marker("cargo", 53, 51);
        assert_eq!(
            rolled,
            "[skim] cargo: 53 diagnostics summarised \
             (source snippets, help/note lines, explain hints dropped; \
             51 warnings rolled up to lint-code counts, \
             per-warning messages and locations dropped) \
             \u{2014} run 'cargo' directly for the full output"
        );
    }

    /// Below the bound the clause is absent — separator included.
    ///
    /// Every warning still carries its message and location there, so a clause
    /// claiming otherwise is a false claim of loss, on the same footing as the
    /// `diagnostics == 0` suppression. The `ends_with` assertion is what pins
    /// the `; ` separator to the clause rather than to the parenthetical: a
    /// dangling `dropped; )` would satisfy a bare `!contains("rolled up")`.
    #[test]
    fn test_marker_omits_the_roll_up_clause_below_the_bound() {
        let plain = diagnostics_summary_marker("cargo", 53, 0);
        assert!(
            !plain.contains("rolled up"),
            "no roll-up happened, so nothing may claim one: {plain}"
        );
        assert!(
            plain.ends_with(
                "(source snippets, help/note lines, explain hints dropped) \
                 \u{2014} run 'cargo' directly for the full output"
            ),
            "the absent clause must leave no separator behind: {plain}"
        );
    }
}

// ============================================================================
// Rewrite transparency (hook-rewritten file reads)
// ============================================================================

/// Env-var name injected by the rewrite engine to signal a cat/head/tail rewrite.
///
/// The engine sets this as a leading `KEY=val` prefix token so the executing
/// `skim <file>` process can detect it was launched via a hook rewrite.
/// Validated on read: only `"cat"`, `"head"`, and `"tail"` are accepted.
pub(crate) const REWRITE_ORIGIN_ENV: &str = "SKIM_REWRITTEN_FROM";

/// Return `Some(origin)` when `SKIM_REWRITTEN_FROM` is set to a recognised
/// file-read command name (`cat`, `head`, or `tail`).
///
/// Returns `None` for any other value to prevent stderr-text injection via
/// arbitrary env vars (closed vocabulary guard).
pub(crate) fn rewrite_origin() -> Option<String> {
    std::env::var(REWRITE_ORIGIN_ENV)
        .ok()
        .filter(|value| is_rewrite_origin(value))
}

/// Check the file-read origin without access to the process environment.
#[must_use]
pub(crate) fn is_rewrite_origin(value: &str) -> bool {
    matches!(value, "cat" | "head" | "tail")
}

/// Map a mode name to the ELIDED CLASS — what is gone from the served view.
///
/// Returns the class clause ONLY, not a full label: [`lossy_view_marker`] names
/// the mode itself, exactly once. Before this table's contract changed, the
/// origin form named the mode twice (`transformed view (cat → skim
/// --mode=pseudo): pseudo view: …`) because each arm carried its own `… view:`
/// prefix.
///
/// # Accuracy (ADR-011 class 1)
///
/// A class-1 marker that misstates the elided class is worse than one that
/// omits it: it sends the reader back for content they already have. Every arm
/// below is verified against `transform/pseudo.rs::get_pseudo_rules`,
/// `transform/minimal.rs::is_removable_comment` and `docs/modes.md` — not
/// against one fixture, because what `pseudo` removes is a property of the
/// LANGUAGE as much as of the mode:
///
/// - `pseudo` removes NO body in any language, and exactly one class in EVERY
///   language: non-doc comments outside functions and the module header.
///   A comment anywhere inside a function, method, constructor or closure
///   survives in every language (`is_removable_comment`'s `in_function_body`
///   arm, fed by `utils.rs::get_function_node_kinds`, which also covers
///   functions with no block body; `docs/modes.md`: "they document logic").
///   The clause once read "non-doc comments below the module header …
///   removed", which a Python reader took to cover the `#` comments still on
///   screen in a body (#742).
///
///   Known and accepted overstatements: the body kinds of
///   `get_body_node_kinds` also match some blocks outside a function (a
///   top-level TS/JS `if`, a Rust `const` block, a Java initializer, a Bash
///   `{ … }` group, a Python block after its first line, a Ruby class body
///   after the first member), so a comment there survives too. An
///   overstatement only sends the reader back for content they already have;
///   an understatement would hide a removal. One removal is covered by the
///   other half of the pseudo clause, not by the comment half: a comment
///   INSIDE a syntax-noise node that pseudo strips (a TypeScript variable
///   annotation, a decorator) goes with that node. Beyond comments it varies. TypeScript drops
///   decorators, `abstract`, class-FIELD annotations and their `readonly`, and
///   statement semicolons — but keeps a type-level member's annotation and
///   `readonly` (`property_signature`, `index_signature`) and the `;` that
///   separates members of an `object_type`/`interface_body`; JavaScript drops
///   decorators and semicolons; Python drops decorators, parameter/variable
///   annotations and the `self`/`cls` receiver; Java, C#, Kotlin and Swift drop
///   annotations, generics and non-visibility modifiers; C and C++ drop linkage
///   and cv-qualifier keywords (C++ also access specifiers and template
///   parameter lists); SQL drops statement semicolons and nothing else, and Rust
///   drops statement semicolons only — its declaration terminators (bodyless
///   `fn` signature, unit/tuple `struct`, trait associated `type`) and the
///   array-length `;` of `[u8; 32]` are preserved; **Go, Ruby and Bash drop
///   nothing at all beyond comments**. That last group is why the clause says "any syntax
///   noise" instead of naming constructs: `"annotations, decorators removed"`
///   was affirmatively false for seven of the fifteen tree-sitter languages, and
///   worst for Rust, which HAS attributes and generics and keeps every one of
///   them (`753976d` emptied Rust's `strip_kinds`; see also ADR-007 for return
///   types, E1/ADR-008 for TypeScript parameter annotations — Python's are still
///   stripped, its grammar spelling both positions `type`; TypeScript's
///   type-level members are deliberately NOT filed under ADR-007, since there
///   the annotation IS the declaration rather than decoration on one).
/// - `minimal` removes no body either, and removes comments under the very same
///   `is_removable_comment` rules `pseudo` uses: doc comments, shebangs,
///   comments inside function bodies and — since #476, in EVERY language, not
///   just the four that used to be allowlisted — the module-header comment run
///   all survive. The clause names the header exception because that is the one
///   a reader goes hunting for (SPDX, licence, provenance) and would otherwise
///   re-read raw to find. It names the in-body exception too, because without it
///   the clause claims every comment below the header is gone while the body
///   comments are still on screen (#742). Both modes carry the same comment wording on purpose: two arms
///   that described the same rule differently would read as two rules.
/// - `signatures` carried `structure`'s clause verbatim and under-disclosed:
///   it also drops imports, classes, type definitions and module constants.
///
/// `structure` is the only mode that removes bodies, so its clause is unchanged.
///
/// # Language-agnostic by signature, per-language in truth
///
/// The honest class is a property of `(mode, language)`, but nothing can hand
/// this table a language today: every caller arrives through
/// [`lossy_view_marker`], whose inputs are a mode STRING and counts —
/// `process.rs::single_file_notice` holds only `(mode_str, view_differs)`, and
/// `multi.rs` emits ONE aggregate marker for a batch that may mix languages. So
/// `pseudo`'s arm is worded to be true for all fifteen languages rather than
/// precise for one. Threading `Option<Language>` from `ProcessResult` through
/// `single_file_notice` / `emitted_notice_cost` / `lossy_view_marker` into this
/// table is the strictly better disclosure (Rust would read "…and statement
/// semicolons removed"; Go would read comments only), and it touches
/// `process.rs`, `main.rs` and `multi.rs` — which is why it is not done here.
///
/// Made `pub(crate)` by D1 so downstream callers (e.g. `fidelity::remedy_for`
/// contexts) can name the elided class without duplicating the label table.
pub(crate) fn mode_class_label(mode_str: &str) -> &'static str {
    match mode_str {
        // "any syntax noise" is the conditional half: it is zero for Go, Ruby
        // and Bash, semicolons for Rust and SQL, and a per-language list
        // elsewhere. Naming those constructs unconditionally is the defect this
        // arm replaces.
        "pseudo" => {
            "non-doc comments outside functions and the module header, and any syntax noise removed"
        }
        "minimal" => "non-doc comments outside functions and the module header removed",
        "structure" => "bodies removed",
        "signatures" => "all but signatures removed",
        "types" => "all but types removed",
        // `full` reaches this table only when a line bound elided part of the
        // file (`head`/`tail` rewrites): the served lines are verbatim, so the
        // class names the range, not a transformation.
        "full" => "lines outside range omitted",
        _ => "content removed",
    }
}

/// Input shape controls which bounded remedies can work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoundShape {
    File,
    Stdin,
}

/// Served outcome of the default character bound, shared by emission and cost.
///
/// The original view count includes its notice. No source text enters this value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BoundNotice {
    pub(crate) mode: rskim_core::Mode,
    pub(crate) default_view_chars: usize,
    pub(crate) cut: bool,
    pub(crate) shape: BoundShape,
}

/// The limit for a whole batch, in tokens or Unicode scalar values.
#[derive(Debug, Clone, Copy)]
pub(crate) enum RunBudget {
    Tokens(usize),
    Chars(usize),
}

/// Facts for one run-scoped disclosure. `total` counts successful files only.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RunNoticeFacts<'a> {
    pub(crate) budget: RunBudget,
    pub(crate) requested: rskim_core::Mode,
    pub(crate) served: rskim_core::Mode,
    pub(crate) differing: usize,
    pub(crate) total: usize,
    /// Shown files with a run cut, not files with only a per-file marker.
    pub(crate) cut: usize,
    pub(crate) omitted: usize,
    #[allow(dead_code)] // Outcome metadata for the run executor, not another notice clause.
    pub(crate) kept_pass_1: usize,
    pub(crate) last_shown: Option<&'a std::path::Path>,
    pub(crate) first_omitted: Option<&'a std::path::Path>,
}

/// One unconditional loss-bearing notice replaces the aggregate notice.
/// Batch analytics rows do not charge this run-scoped notice.
pub(crate) fn run_view_marker(facts: &RunNoticeFacts<'_>) -> EmittedNotice {
    let (limit, selection) = match facts.budget {
        RunBudget::Tokens(n) => (
            format!("--tokens {n} budget"),
            "a larger --tokens or fewer files",
        ),
        RunBudget::Chars(limit) => {
            let selection = if facts.total >= 2 {
                "--tokens N, a typed --mode or fewer files"
            } else {
                "--tokens N or a typed --mode"
            };
            (format!("{limit}-character output limit"), selection)
        }
    };
    let mut middle = format!(
        ": {}/{} files; the {limit} covers the whole output of the run",
        facts.differing, facts.total,
    );
    if facts.served != facts.requested {
        middle.push_str(&format!(
            ", so the view stepped down from {}",
            facts.requested.name()
        ));
    }
    if facts.cut > 0 {
        let subject = if facts.cut == 1 {
            "file is"
        } else {
            "files are"
        };
        middle.push_str(&format!(
            "; {} {subject} cut, and the last line of each counts its hidden view lines",
            facts.cut
        ));
    }
    if facts.omitted > 0 {
        middle.push_str(&format!(
            "; {} of {} files are omitted",
            facts.omitted, facts.total
        ));
        if let Some(path) = facts.last_shown {
            middle.push_str(&format!(" after {}", crate::cmd::display_path(path)));
        }
        if let Some(path) = facts.first_omitted {
            middle.push_str(&format!(
                ", first omitted {}",
                crate::cmd::display_path(path)
            ));
        }
        middle.push_str(", and the last stdout line counts them");
    }
    view_notice_line(facts.served.name(), &middle, selection)
}

/// Counts successful files only. The caller puts this on its own stdout line.
pub(crate) fn run_trailer_line(shown: usize, total: usize) -> Option<String> {
    elision_marker(shown, total, "files").map(|marker| format!("// {marker}\n"))
}

/// One builder owns both bounded notices, including their terminator and remedy.
fn view_notice_line(mode: &str, middle: &str, selection: &str) -> EmittedNotice {
    let class = mode_class_label(mode);
    let remedy = fidelity::remedy_for(&fidelity::RemedyCtx {
        tool: "",
        output_format: OutputFormat::Text,
        passthrough_reproduces_argv: true,
    });
    EmittedNotice {
        line: format!(
            "[skim] {mode} view: {class}{middle}; use {selection} for more, or {remedy}\n"
        ),
    }
}

/// Unconditional class-1 notice for a changed or cut default view.
pub(crate) fn bounded_view_marker(bound: BoundNotice) -> EmittedNotice {
    let cut = if bound.cut {
        "; this view is cut to the limit, and the last stdout line counts the hidden lines"
    } else {
        ""
    };
    let selection = match bound.shape {
        BoundShape::File => "--symbol NAME or --max-lines N",
        BoundShape::Stdin => "--max-lines N",
    };
    view_notice_line(
        bound.mode.name(),
        &format!(
            "; the default view has {} characters, over the {MAX_STDOUT_CHARS}-character output limit{cut}",
            bound.default_view_chars,
        ),
        selection,
    )
}

/// Lossy-view marker for file reads (B3 / ADR-011 class 1 — unconditional).
///
/// Fires whenever the served view differs from raw bytes, regardless of whether
/// the read was triggered by a hook rewrite (`SKIM_REWRITTEN_FROM`) or an
/// explicit `skim <file>` invocation.  This is an ADR-011 class 1 marker:
/// it is unconditional and NOT gated by `SKIM_DEBUG`.
///
/// Returns `None` when `differing == 0` (view is byte-identical to raw).
///
/// # Marker format
///
/// This function is the sole place the mode is named, and it names it once.
/// The origin form carries it inside the reproduced command; the direct form
/// carries it in a `<mode> view:` prefix. [`mode_class_label`] contributes only
/// the class clause.
///
/// With hook-rewrite origin (e.g. `SKIM_REWRITTEN_FROM=cat`):
/// ```text
/// [skim] transformed view (cat → skim --mode=pseudo): non-doc comments outside functions and the module header, and any syntax noise removed — SKIM_PASSTHROUGH=1 for full output
/// ```
///
/// Without origin (explicit `skim file.ts --mode=pseudo`):
/// ```text
/// [skim] pseudo view: non-doc comments outside functions and the module header, and any syntax noise removed — SKIM_PASSTHROUGH=1 for full output
/// ```
///
/// Multi-file (with or without origin):
/// ```text
/// [skim] transformed view (cat → skim --mode=pseudo): non-doc comments outside functions and the module header, and any syntax noise removed: 2/3 files — SKIM_PASSTHROUGH=1 for full output
/// ```
pub(crate) fn lossy_view_marker(
    origin: Option<&str>,
    mode_str: &str,
    differing: usize,
    total: usize,
) -> Option<String> {
    view_marker(origin, mode_str, differing, total, false)
}

/// The one line builder of [`lossy_view_marker`] and [`emitted_notice_cost`].
///
/// `headers_added` is true when a hook-rewritten run of two or more files
/// prints a `// path` header before each file. The rewritten command (`cat a
/// b`) prints no header, so the view differs from raw also when `differing` is
/// 0. The marker then names the headers first, and the count still names only
/// the files whose body differs, so it never claims a removal from a raw body:
/// ```text
/// [skim] transformed view (cat → skim --mode=pseudo): each file starts with a // <path> header; non-doc comments outside functions and the module header, and any syntax noise removed: 0/2 files — SKIM_PASSTHROUGH=1 for full output
/// ```
fn view_marker(
    origin: Option<&str>,
    mode_str: &str,
    differing: usize,
    total: usize,
    headers_added: bool,
) -> Option<String> {
    debug_assert!(
        !headers_added || total >= 2,
        "headers print only for two or more paths"
    );
    if differing == 0 && !headers_added {
        return None;
    }
    let class = mode_class_label(mode_str);
    let headers = if headers_added {
        "each file starts with a // <path> header; "
    } else {
        ""
    };
    // Route through `remedy_for` so the printed remedy is always the narrowest
    // one that is literally reachable from this invocation (ADR-011 class 1).
    // The file-read path is non-JSON with passthrough reproducing argv, so
    // `remedy_for` returns the canonical ELISION_HINT default — but the
    // indirection keeps this consistent with `lossy_json_view_marker` and
    // ensures future context changes (e.g. a narrowed remedy for a specific
    // origin tool) are handled automatically.
    let remedy = fidelity::remedy_for(&fidelity::RemedyCtx {
        tool: origin.unwrap_or(""),
        output_format: OutputFormat::Text,
        passthrough_reproduces_argv: true,
    });
    let suffix = format!(" \u{2014} {remedy}");

    let marker = match (origin, total) {
        // Hook-rewritten, single file
        (Some(orig), n) if n <= 1 => format!(
            "[skim] transformed view ({orig} \u{2192} skim --mode={mode_str}): {class}{suffix}"
        ),
        // Hook-rewritten, multi-file
        (Some(orig), _) => format!(
            "[skim] transformed view ({orig} \u{2192} skim --mode={mode_str}): {headers}{class}: {differing}/{total} files{suffix}"
        ),
        // Direct invocation, single file
        (None, n) if n <= 1 => format!("[skim] {mode_str} view: {class}{suffix}"),
        // Direct invocation, multi-file
        (None, _) => {
            format!("[skim] {mode_str} view: {headers}{class}: {differing}/{total} files{suffix}")
        }
    };
    Some(marker)
}

/// Opening of [`post_parsed_view_marker`].
const POST_PARSED_VIEW_PREFIX: &str = "[skim] compressed view";

/// The openings of the two markers the post-run hook writes: its own parsed
/// summary marker, and [`lossy_view_marker`] for a hook-rewritten `cat`. A tool
/// output that already holds either one is not compressed again.
pub(crate) const POST_VIEW_MARKER_PREFIXES: [&str; 2] =
    [POST_PARSED_VIEW_PREFIX, "[skim] transformed view ("];

/// Marker for a parsed summary that the post-run hook serves in place of a
/// tool's captured output (ADR-011 class 1: unconditional).
///
/// It holds the tool label, two byte counts and the remedy, and no text taken
/// from the tool output. `SKIM_PASSTHROUGH=1` on the command makes the hook
/// decline, so the remedy is literally reachable.
pub(crate) fn post_parsed_view_marker(tool: &str, raw_bytes: usize, served_bytes: usize) -> String {
    let remedy = fidelity::remedy_for(&fidelity::RemedyCtx {
        tool,
        output_format: OutputFormat::Text,
        passthrough_reproduces_argv: true,
    });
    format!(
        "{POST_PARSED_VIEW_PREFIX} of '{tool}': parsed summary, {raw_bytes} B \u{2192} {served_bytes} B \u{2014} {remedy}"
    )
}

// ============================================================================
// Delivered cost — what the reader actually received
// ============================================================================

/// Which view the ADR-001 net-savings guard actually served.
///
/// Recorded from the guard's own verdict, never inferred. The only signal a
/// database without these columns can offer is token identity
/// (`raw_tokens == compressed_tokens`),
/// and the field that *looks* like it answers this — `parse_tier` — answers a
/// different question: `parse_tier_from` is evaluated BEFORE
/// the guard runs, and its call site says so in as many words ("the parse tier
/// reflects the transformation, not the final selection").
///
/// Measured on the author's 90-day corpus (68,326 rows, 2026-06-27 → 2026-09-25):
/// of the 6,020 `command_type='file'` rows labelled `parse_tier='full'`, 2,154
/// — **35.8%** — carry `raw_tokens == compressed_tokens`, i.e. are guard
/// Passthroughs wearing a transform's label. Both that figure and the 37.9%
/// reported from an earlier snapshot are estimates of the same quantity through
/// the same proxy; this enum is what replaces the proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Served {
    /// The guard elected raw: the reader received the source's own bytes.
    Raw,
    /// The guard kept the compressed view: the reader received a transform.
    Transformed,
}

impl Served {
    /// Stable DB spelling for the `served` column.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Transformed => "transformed",
        }
    }
}

/// The exact stderr disclosure an invocation emits, carried as the bytes that
/// go on the wire so its cost cannot be a second estimate of itself.
///
/// [`EmittedNotice::line`] is what the emitter writes; [`EmittedNotice::bytes`]
/// and [`EmittedNotice::tokens`] measure that same `String`. There is no
/// separate cost model to drift out of step with the text — the failure mode a
/// const per-mode cost table would have (PF-027 genus: silently wrong, no
/// failing test, no visible diff).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EmittedNotice {
    /// Terminator included. The emitter writes this verbatim with `eprint!`;
    /// folding the `\n` in here rather than leaving it to `eprintln!` is what
    /// makes the measured string and the written string the same string, so the
    /// reader is charged for the byte they actually receive.
    line: String,
}

impl EmittedNotice {
    /// The exact bytes to write to stderr. Emit with `eprint!`, not `eprintln!`
    /// — the terminator is already here, and that is the point.
    pub(crate) fn line(&self) -> &str {
        &self.line
    }

    /// Byte cost of the disclosure as emitted.
    pub(crate) fn bytes(&self) -> usize {
        self.line.len()
    }

    /// cl100k token cost of the disclosure as emitted.
    ///
    /// `None` when the tokeniser is unavailable — which is a measurement
    /// failure, not a cost of zero, and is stored as SQL NULL so the two stay
    /// distinguishable.
    ///
    /// Not cached: the only caller is the analytics background thread, which
    /// asks once per row. Computing it eagerly in [`emitted_notice_cost`] would
    /// put a BPE call on the main thread for every lossy read, including the
    /// runs that never record.
    pub(crate) fn tokens(&self) -> Option<usize> {
        crate::tokens::count_tokens(&self.line).ok()
    }
}

/// The disclosure this invocation emits, and therefore charges the reader.
///
/// Arguments are [`lossy_view_marker`]'s plus `headers_added` (see
/// [`view_marker`]), and `None` propagates from the builder: no differing view
/// and no added header, no marker, no cost.
///
/// # Why one function with two callers
///
/// `write_result_and_stats` emits it and `record_file_analytics` records it.
/// Before this existed the recorded cost did not exist at all — `compressed_tokens`
/// counts the stdout body and stops there, so every lossy file read understated
/// what it put in the reader's context by the width of its own disclosure.
/// Routing both through here makes the recorded number the emitted number by
/// construction rather than by a second derivation that agrees today.
///
/// # Size of this defect, stated honestly
///
/// This is the **smallest of the three** analytics defects fixed alongside it,
/// and it is worth naming the gap rather than letting the fix imply importance.
/// Measured on the 90-day corpus (68,326 rows). Every single-file marker
/// variant was tokenised: the emitted cost spans **23–41 cl100k tokens**
/// (77–163 bytes) — 23–33 for a direct `skim <file>`, 31–41 once a hook origin
/// puts `cat → skim --mode=…` in the line. The top of that band moved when
/// [`mode_class_label`]'s `pseudo` and `minimal` clauses were corrected
/// (rust-02 / consistency-13); the floor is `structure`, which did not move.
///
/// - Excluding this notice moves the headline by **−0.134% to −0.239%**
///   (4,670 single-`file` rows whose view differs × 23–41 tokens, against an
///   80,238,562-token headline). Triage reported −0.14%, which is this band's
///   direct-invocation floor; the corpus rows themselves were recorded under the
///   narrower pre-correction band, so the widened top is forward-looking.
/// - The `ELSE 0` clamp in `query_summary` hides **11,983,387** tokens of real
///   expansion, making the same headline **+17.6% over truth**.
/// - `AVG(savings_pct)` over all rows reads 13.41% where the same average over
///   rows that actually changed reads 35.96% — a **22.5-point** dilution by
///   42,844 no-op rows.
///
/// So the defect that prompted this work is ~120× smaller than the largest one
/// standing beside it, by headline movement. Shipping it alone would have
/// corrected 0.14% and left 17.6% in place. What it is *not* small in is sign:
/// the notice exceeds the whole saving on **9.3%–10.7%** of saving file rows
/// (422–487 of 4,550), which turns a recorded win into a real loss — a fact no
/// aggregate can show, and the reason this is worth recording per row rather
/// than subtracting in the dashboard.
pub(crate) fn emitted_notice_cost(
    origin: Option<&str>,
    mode_str: &str,
    differing: usize,
    total: usize,
    headers_added: bool,
) -> Option<EmittedNotice> {
    let marker = view_marker(origin, mode_str, differing, total, headers_added)?;
    Some(EmittedNotice {
        line: format!("{marker}\n"),
    })
}

/// The aggregate view notice of a run whose files serve two or more views
/// (#681). `--tokens` steps each file down on its own, so one mode name would
/// be false for some files. The notice names each view with its own count of
/// changed files, in the order of `views`:
///
/// ```text
/// [skim] structure view: bodies removed: 1/4 files; signatures view: all but signatures removed: 2/4 files — SKIM_PASSTHROUGH=1 for full output
/// ```
///
/// A hook-rewritten run keeps the rewritten command, with the mode it asked for.
pub(crate) fn emitted_views_notice(
    origin: Option<&str>,
    requested: &str,
    views: &[(&str, usize)],
    total: usize,
    headers_added: bool,
) -> EmittedNotice {
    debug_assert!(views.len() >= 2, "one view uses emitted_notice_cost");
    let remedy = fidelity::remedy_for(&fidelity::RemedyCtx {
        tool: origin.unwrap_or(""),
        output_format: OutputFormat::Text,
        passthrough_reproduces_argv: true,
    });
    let lead = match origin {
        Some(orig) => {
            format!("[skim] transformed view ({orig} \u{2192} skim --mode={requested}): ")
        }
        None => "[skim] ".to_string(),
    };
    let headers = if headers_added {
        "each file starts with a // <path> header; "
    } else {
        ""
    };
    let clauses = views
        .iter()
        .map(|(mode, n)| format!("{mode} view: {}: {n}/{total} files", mode_class_label(mode)))
        .collect::<Vec<_>>()
        .join("; ");
    EmittedNotice {
        line: format!("{lead}{headers}{clauses} \u{2014} {remedy}\n"),
    }
}

/// Lossy-view marker for `--json` command output (D1 / ADR-011 class 1 —
/// unconditional).
///
/// The JSON sibling of [`lossy_view_marker`].  A JSON envelope always differs
/// textually from raw, so the byte comparison that drives the file-read marker
/// cannot decide anything here; the caller declares
/// [`fidelity::Completeness::Lossy`] instead and this function renders the
/// disclosure.
///
/// # Why this is a class-1 marker, not a class-2 banner
///
/// It fires exactly when the reader is served *less* than the tool produced.
/// ADR-011 class 1 is unconditional and NOT gated by `SKIM_DEBUG`; class 2
/// (`debug_log!`) is for lossless internal decisions.  Do not re-conflate them.
///
/// # Format
///
/// Countable — `elided = Some((kept, total, unit))` with `kept < total`:
/// ```text
/// [skim] json view of 'git': 41 lines omitted (3 of 44 shown) — SKIM_PASSTHROUGH=1 for full output
/// ```
///
/// Countless — `elided = None`, or a `(kept, total, _)` pair with no loss to
/// report (`kept >= total`), which is what a summarising parser with no 1:1 unit
/// produces:
/// ```text
/// [skim] json view of 'git': summarised, not the full tool output — SKIM_PASSTHROUGH=1 for full output
/// ```
///
/// `remedy` comes from [`fidelity::remedy_for`] so the hint is only printed when
/// it is literally reachable from the invocation that printed it.
pub(crate) fn lossy_json_view_marker(
    tool: &str,
    elided: Option<(usize, usize, &str)>,
    remedy: &str,
) -> String {
    let body = match elided {
        Some((kept, total, unit)) if kept < total => {
            format!("{} {unit} omitted ({kept} of {total} shown)", total - kept)
        }
        _ => "summarised, not the full tool output".to_string(),
    };
    format!("[skim] json view of '{tool}': {body} \u{2014} {remedy}")
}

#[cfg(test)]
mod lossy_json_view_marker_tests {
    use super::*;

    /// Countable arm: the marker names the exact number of omitted units and the
    /// kept/total pair, so the reader can size what they are missing.
    #[test]
    fn test_lossy_json_view_marker_countable() {
        let m = lossy_json_view_marker("git", Some((3, 44, "lines")), ELISION_HINT);
        assert!(m.starts_with("[skim] json view of 'git':"), "got: {m:?}");
        assert!(
            m.contains("41 lines omitted"),
            "must name the delta; got: {m:?}"
        );
        assert!(
            m.contains("(3 of 44 shown)"),
            "must name kept/total; got: {m:?}"
        );
        assert!(m.contains(ELISION_HINT), "must carry the remedy");
    }

    /// Countless arm: a summarising parser has no 1:1 unit to count, so the
    /// marker still discloses, it just cannot quantify.
    #[test]
    fn test_lossy_json_view_marker_countless() {
        let m = lossy_json_view_marker("git", None, ELISION_HINT);
        assert_eq!(
            m,
            format!(
                "[skim] json view of 'git': summarised, not the full tool output — {ELISION_HINT}"
            )
        );
    }

    /// `kept >= total` is not a countable loss — the marker must fall back to the
    /// countless wording rather than print "0 lines omitted" or underflow.
    #[test]
    fn test_lossy_json_view_marker_kept_ge_total_falls_back() {
        for pair in [(5usize, 5usize), (7, 2)] {
            let m = lossy_json_view_marker(
                "psql",
                Some((pair.0, pair.1, "rows")),
                "run 'psql' directly for the full output",
            );
            assert!(
                m.contains("summarised, not the full tool output"),
                "kept={} total={} must use the countless wording; got: {m:?}",
                pair.0,
                pair.1
            );
            assert!(!m.contains("omitted"), "must not claim a count; got: {m:?}");
        }
    }

    /// The remedy is a parameter, not a literal: the narrow `remedy_for` arm must
    /// reach stderr verbatim, with no `SKIM_PASSTHROUGH=1` leaking in.
    #[test]
    fn test_lossy_json_view_marker_carries_narrow_remedy() {
        let m = lossy_json_view_marker("psql", None, "run 'psql' directly for the full output");
        assert!(
            m.ends_with("run 'psql' directly for the full output"),
            "got: {m:?}"
        );
        assert!(
            !m.contains("SKIM_PASSTHROUGH=1"),
            "the narrow remedy must not be padded with the unreachable hatch; got: {m:?}"
        );
    }
}

#[cfg(test)]
mod run_view_marker_tests {
    use super::*;
    use rskim_core::Mode;
    use std::path::Path;

    fn facts() -> RunNoticeFacts<'static> {
        RunNoticeFacts {
            budget: RunBudget::Tokens(2000),
            requested: Mode::Structure,
            served: Mode::Signatures,
            differing: 12,
            total: 40,
            cut: 3,
            omitted: 28,
            kept_pass_1: 0,
            last_shown: Some(Path::new("src/b.rs")),
            first_omitted: Some(Path::new("src/c.rs")),
        }
    }

    #[test]
    fn approved_run_notice_is_byte_exact() {
        let notice = run_view_marker(&facts());
        assert_eq!(
            notice.line(),
            "[skim] signatures view: all but signatures removed: 12/40 files; the --tokens 2000 budget covers the whole output of the run, so the view stepped down from structure; 3 files are cut, and the last line of each counts its hidden view lines; 28 of 40 files are omitted after src/b.rs, first omitted src/c.rs, and the last stdout line counts them; use a larger --tokens or fewer files for more, or SKIM_PASSTHROUGH=1 for full output\n"
        );
        assert!(!notice.line().contains(['\u{2014}', '\u{2013}']));
    }

    #[test]
    fn approved_char_run_notice_is_byte_exact() {
        let notice = run_view_marker(&RunNoticeFacts {
            budget: RunBudget::Chars(MAX_STDOUT_CHARS),
            ..facts()
        });
        assert_eq!(
            notice.line(),
            "[skim] signatures view: all but signatures removed: 12/40 files; the 29000-character output limit covers the whole output of the run, so the view stepped down from structure; 3 files are cut, and the last line of each counts its hidden view lines; 28 of 40 files are omitted after src/b.rs, first omitted src/c.rs, and the last stdout line counts them; use --tokens N, a typed --mode or fewer files for more, or SKIM_PASSTHROUGH=1 for full output\n"
        );
    }

    #[test]
    fn one_file_char_run_notice_has_no_fewer_files_remedy() {
        let notice = run_view_marker(&RunNoticeFacts {
            budget: RunBudget::Chars(500),
            requested: Mode::Structure,
            served: Mode::Structure,
            differing: 1,
            total: 1,
            cut: 1,
            omitted: 0,
            kept_pass_1: 0,
            last_shown: None,
            first_omitted: None,
        });
        assert_eq!(
            notice.line(),
            "[skim] structure view: bodies removed: 1/1 files; the 500-character output limit covers the whole output of the run; 1 file is cut, and the last line of each counts its hidden view lines; use --tokens N or a typed --mode for more, or SKIM_PASSTHROUGH=1 for full output\n"
        );
    }

    #[test]
    fn zero_clauses_drop_out_and_only_run_cuts_count() {
        let mut f = facts();
        f.served = f.requested;
        f.cut = 0;
        f.omitted = 0;
        f.kept_pass_1 = 9;
        let notice = run_view_marker(&f);
        assert_eq!(
            notice.line(),
            "[skim] structure view: bodies removed: 12/40 files; the --tokens 2000 budget covers the whole output of the run; use a larger --tokens or fewer files for more, or SKIM_PASSTHROUGH=1 for full output\n"
        );
        f.cut = 1;
        assert!(
            run_view_marker(&f).line().contains(
                "; 1 file is cut, and the last line of each counts its hidden view lines"
            )
        );
    }

    #[test]
    fn trailer_only_notice_has_no_last_shown_path() {
        let mut f = facts();
        f.last_shown = None;
        f.omitted = f.total;
        let notice = run_view_marker(&f);
        assert!(notice.line().contains("40 of 40 files are omitted, first omitted src/c.rs, and the last stdout line counts them"));
        assert!(!notice.line().contains("after "));
    }

    #[test]
    fn path_controls_cannot_split_the_notice() {
        let mut f = facts();
        f.last_shown = Some(Path::new("a\n\r\u{1b}.rs"));
        f.first_omitted = f.last_shown;
        let notice = run_view_marker(&f);
        assert_eq!(notice.line().lines().count(), 1);
        assert!(!notice.line().trim_end().contains(['\n', '\r', '\u{1b}']));
        assert!(
            notice
                .line()
                .contains(&crate::cmd::display_path(f.last_shown.unwrap()))
        );
    }

    #[test]
    fn trailer_counts_files_and_keeps_the_shared_remedy() {
        assert_eq!(
            run_trailer_line(12, 40),
            Some(format!("// {}\n", elision_marker(12, 40, "files").unwrap()))
        );
        assert_eq!(run_trailer_line(40, 40), None);
        assert_eq!(run_trailer_line(0, 0), None);
    }
}

#[cfg(test)]
mod bounded_view_marker_tests {
    use super::*;
    use rskim_core::Mode;

    #[test]
    fn bounded_notice_names_the_served_view_and_only_shape_valid_remedies() {
        for (shape, remedies) in [
            (BoundShape::File, "--symbol NAME or --max-lines N"),
            (BoundShape::Stdin, "--max-lines N"),
        ] {
            for (mode, class) in [
                (Mode::Signatures, "all but signatures removed"),
                (Mode::Types, "all but types removed"),
                (Mode::Full, "lines outside range omitted"),
            ] {
                for cut in [false, true] {
                    let notice = bounded_view_marker(BoundNotice {
                        mode,
                        default_view_chars: 34001,
                        cut,
                        shape,
                    });
                    let cut_clause = if cut {
                        "; this view is cut to the limit, and the last stdout line counts the hidden lines"
                    } else {
                        ""
                    };
                    assert_eq!(
                        notice.line(),
                        format!(
                            "[skim] {} view: {class}; the default view has 34001 characters, over the 29000-character output limit{cut_clause}; use {remedies} for more, or SKIM_PASSTHROUGH=1 for full output\n",
                            mode.name(),
                        )
                    );
                    assert_eq!(notice.line().lines().count(), 1);
                    assert_eq!(notice.bytes(), notice.line().len());
                    assert!(!notice.line().contains(['\u{2014}', '\u{2013}']));
                    assert!(!notice.line().contains(" - "));
                    assert!(!notice.line().contains("token"));
                }
            }
        }
    }
}

#[cfg(test)]
mod emitted_notice_cost_tests {
    use super::*;

    /// The measured line is the emitted line: marker plus the one terminator
    /// `eprint!("{}", notice.line())` puts on the wire.
    #[test]
    fn line_is_the_marker_plus_its_terminator() {
        let marker = lossy_view_marker(None, "structure", 1, 1).expect("marker");
        let notice = emitted_notice_cost(None, "structure", 1, 1, false).expect("notice");

        assert_eq!(notice.line(), format!("{marker}\n"));
        assert_eq!(notice.bytes(), marker.len() + 1);
    }

    /// The terminator costs exactly one cl100k token.
    ///
    /// `fidelity::decide_with_notice` charges the TRIMMED marker and documents
    /// the wire cost as "one byte and one token higher". This pins that claim
    /// from the emitting side, so the guard's charge and the recorded cost
    /// cannot drift apart by an unexamined newline.
    #[test]
    fn terminator_costs_exactly_one_token() {
        for mode in ["structure", "pseudo", "minimal", "signatures", "types"] {
            for origin in [None, Some("cat")] {
                let marker = lossy_view_marker(origin, mode, 1, 1).expect("marker");
                let trimmed = crate::tokens::count_tokens(&marker).expect("tokeniser");
                let emitted = emitted_notice_cost(origin, mode, 1, 1, false)
                    .expect("notice")
                    .tokens()
                    .expect("tokeniser");
                assert_eq!(
                    emitted,
                    trimmed + 1,
                    "{mode}/{origin:?}: emitted cost must be the trimmed cost plus one terminator"
                );
            }
        }
    }

    /// No differing view, no marker, no cost — `None` propagates rather than
    /// becoming a zero-cost notice that a recorder would store as a measured 0.
    #[test]
    fn identical_view_has_no_notice_at_all() {
        assert!(emitted_notice_cost(None, "structure", 0, 1, false).is_none());
        assert!(emitted_notice_cost(Some("cat"), "pseudo", 0, 3, false).is_none());
    }

    /// The multi-file marker is one line for the whole run, and costs one line.
    #[test]
    fn multi_file_notice_is_a_single_line() {
        let notice = emitted_notice_cost(Some("cat"), "structure", 2, 3, false).expect("notice");
        assert_eq!(
            notice.line().matches('\n').count(),
            1,
            "an aggregate marker is one line; charging it to one row must charge one line"
        );
        assert!(notice.line().contains("2/3 files"));
    }

    /// Added headers alone make the view differ, so the marker prints with no
    /// changed body. It names the headers and claims no removal from a body.
    #[test]
    fn added_headers_print_the_marker_with_the_exact_body_count() {
        let notice = emitted_notice_cost(Some("cat"), "pseudo", 0, 2, true).expect("notice");
        assert_eq!(
            notice.line(),
            "[skim] transformed view (cat \u{2192} skim --mode=pseudo): each file starts with \
             a // <path> header; non-doc comments outside functions and the module \
             header, and any syntax noise removed: 0/2 files \u{2014} SKIM_PASSTHROUGH=1 for full output\n"
        );
        let changed = emitted_notice_cost(Some("cat"), "pseudo", 1, 2, true).expect("notice");
        assert!(
            changed.line().contains("header; non-doc") && changed.line().contains(": 1/2 files "),
            "{}",
            changed.line()
        );
        let plain = emitted_notice_cost(Some("cat"), "pseudo", 1, 2, false).expect("notice");
        assert!(!plain.line().contains("<path>"), "{}", plain.line());
    }

    #[test]
    fn served_spellings_are_stable() {
        assert_eq!(Served::Raw.as_str(), "raw");
        assert_eq!(Served::Transformed.as_str(), "transformed");
    }
}

#[cfg(test)]
mod lossy_view_marker_tests {
    use super::*;

    #[test]
    fn test_lossy_view_marker_with_origin_single_file() {
        // With origin: "transformed view" header + class description.
        let result = lossy_view_marker(Some("cat"), "pseudo", 1, 1);
        let marker = result.expect("differing=1 must produce a marker");
        assert!(
            marker.contains("[skim] transformed view"),
            "must have header"
        );
        assert!(marker.contains("cat"), "must name origin");
        assert!(marker.contains("pseudo"), "must name mode");
        assert!(
            marker.contains("non-doc comments outside functions and the module header"),
            "B4: must name the class pseudo elides in EVERY language, with the \
             function-body exception (#742); got: {marker:?}"
        );
        assert!(
            marker.contains("any syntax noise removed"),
            "B4: must name the per-language class, conditionally; got: {marker:?}"
        );
        assert!(
            !marker.contains("annotations") && !marker.contains("decorators"),
            "rust-02: must not name constructs Rust and Go keep; got: {marker:?}"
        );
        assert!(
            !marker.contains("bodies removed"),
            "pseudo keeps every body — the marker must not claim otherwise; got: {marker:?}"
        );
        assert!(
            marker.contains("SKIM_PASSTHROUGH=1"),
            "must carry remedy hint"
        );
        // The mode is named exactly once: inside the reproduced command.
        assert_eq!(
            marker.matches("pseudo").count(),
            1,
            "the mode must be named exactly once; got: {marker:?}"
        );
    }

    #[test]
    fn test_lossy_view_marker_with_origin_multi_file() {
        let result = lossy_view_marker(Some("cat"), "pseudo", 2, 3);
        let marker = result.expect("differing=2 must produce a marker");
        assert!(marker.contains("transformed view"), "must have header");
        assert!(marker.contains("2/3"), "must have file counts");
        assert!(marker.contains("pseudo"), "must name mode");
        assert!(
            marker.contains("SKIM_PASSTHROUGH=1"),
            "must carry remedy hint"
        );
    }

    #[test]
    fn test_lossy_view_marker_without_origin_direct_invocation() {
        // B3: fires without SKIM_REWRITTEN_FROM — no "transformed view" header.
        let result = lossy_view_marker(None, "pseudo", 1, 1);
        let marker = result.expect("differing=1 must produce a marker");
        // B4: the direct form carries the mode in a `<mode> view:` prefix, since
        // there is no reproduced command to carry it.
        assert!(
            marker.starts_with("[skim] pseudo view: "),
            "direct form must name the mode once, as a prefix; got: {marker:?}"
        );
        assert!(
            marker.contains("non-doc comments outside functions and the module header"),
            "B4: must name the class pseudo elides in EVERY language, with the \
             function-body exception (#742); got: {marker:?}"
        );
        assert!(
            marker.contains("any syntax noise removed"),
            "B4: must name the per-language class, conditionally; got: {marker:?}"
        );
        assert!(
            !marker.contains("annotations") && !marker.contains("decorators"),
            "rust-02: must not name constructs Rust and Go keep; got: {marker:?}"
        );
        assert!(
            !marker.contains("bodies removed"),
            "pseudo keeps every body — the marker must not claim otherwise; got: {marker:?}"
        );
        assert!(
            marker.contains("SKIM_PASSTHROUGH=1"),
            "must carry remedy hint"
        );
        assert_eq!(
            marker.matches("pseudo").count(),
            1,
            "the mode must be named exactly once; got: {marker:?}"
        );
    }

    #[test]
    fn test_lossy_view_marker_zero_differing_returns_none() {
        assert_eq!(lossy_view_marker(Some("cat"), "pseudo", 0, 1), None);
        assert_eq!(lossy_view_marker(None, "structure", 0, 5), None);
    }

    #[test]
    fn test_lossy_view_marker_head_structure_b4() {
        let m = lossy_view_marker(Some("head"), "structure", 1, 1)
            .expect("head + differing=1 must produce a marker");
        assert!(m.contains("head"), "marker must name the origin command");
        assert!(m.contains("structure"), "marker must name the mode");
        assert!(
            m.contains("SKIM_PASSTHROUGH=1"),
            "marker must include passthrough hint"
        );
        // B4: structure class is named
        assert!(
            m.contains("bodies removed"),
            "B4: structure marker must name 'bodies removed'"
        );
    }

    #[test]
    fn test_rewrite_origin_env_constant() {
        assert_eq!(REWRITE_ORIGIN_ENV, "SKIM_REWRITTEN_FROM");
    }

    /// The post-run hook declines tool output that already holds one of its own
    /// markers, by `POST_VIEW_MARKER_PREFIXES`, so each marker it writes must
    /// start with a listed prefix, on one line.
    #[test]
    fn test_post_view_markers_name_the_tool_sizes_remedy_and_a_listed_prefix() {
        let parsed = post_parsed_view_marker("cargo test", 4821, 112);
        assert_eq!(
            parsed,
            "[skim] compressed view of 'cargo test': parsed summary, 4821 B \u{2192} 112 B \
             \u{2014} SKIM_PASSTHROUGH=1 for full output"
        );
        let cat = lossy_view_marker(Some("cat"), "pseudo", 1, 1).expect("marker");
        for marker in [parsed, cat] {
            let starts_listed = |p: &&str| marker.starts_with(*p);
            assert!(
                POST_VIEW_MARKER_PREFIXES.iter().any(starts_listed),
                "{marker:?}"
            );
            assert!(!marker.contains('\n'), "{marker:?}");
        }
    }

    /// The class clause must name what is GONE — the property ADR-011 asks for.
    ///
    /// Replaces a `label.len() > "transformed view".len()` floor that measured
    /// nothing useful. Length is not correlated with disclosure: the floor
    /// passed for any 17 characters of noise, and it REJECTED the correct
    /// 14-character answer (`structure` -> `"bodies removed"`), so it could not
    /// have survived this commit's accuracy fix regardless.
    ///
    /// The three assertions below are the properties ADR-011 actually names:
    /// every known mode owns an arm, the clause states that something is gone,
    /// and it says WHAT — a clause that only restates the mode ("pseudo view")
    /// is explicitly ruled insufficient.
    #[test]
    fn test_mode_class_label_names_the_elided_class() {
        let fallback = super::mode_class_label("__nonexistent__");

        for mode in &[
            "pseudo",
            "minimal",
            "structure",
            "signatures",
            "types",
            "full",
        ] {
            let label = super::mode_class_label(mode);

            // 1. Every known mode owns an arm; none falls through to the catch-all.
            assert_ne!(
                label, fallback,
                "mode {mode} must not fall through to the {fallback:?} catch-all"
            );

            // 2. The clause names an ELISION: it says something is gone.
            assert!(
                label.ends_with(" removed") || label.ends_with(" omitted"),
                "ADR-011: the clause for {mode} must name an elision; got: {label:?}"
            );

            // 3. It names WHAT is gone. A bare verb names no class, and a clause
            //    that only restates the mode name carries no information the
            //    marker does not already print beside it.
            let subject = label
                .rsplit_once(' ')
                .expect("an elision clause has a subject before its verb")
                .0;
            assert!(
                !subject.is_empty(),
                "ADR-011: the clause for {mode} must name the elided subject; got: {label:?}"
            );
            assert!(
                !subject.eq_ignore_ascii_case(mode),
                "ADR-011: the clause for {mode} must name the elided class, not restate \
                 the mode name; got: {label:?}"
            );
        }
    }

    /// Two modes that elide different things must not share a clause.
    ///
    /// RED at efac056: `signatures` carried `structure`'s `"bodies removed"`
    /// verbatim, so the marker disclosed only the bodies. Measured on
    /// `tests/fixtures/python/mixed_priority.py` (37 lines), `--mode=signatures`
    /// emits 5 `def` lines: it also drops the imports, both classes, every
    /// docstring and both module constants.
    ///
    /// This is the assertion the replaced length floor was structurally unable
    /// to make — two identical labels both cleared the floor.
    #[test]
    fn test_mode_class_labels_are_distinct_per_mode() {
        const MODES: [&str; 6] = [
            "pseudo",
            "minimal",
            "structure",
            "signatures",
            "types",
            "full",
        ];

        for (i, a) in MODES.iter().enumerate() {
            for b in &MODES[i + 1..] {
                assert_ne!(
                    super::mode_class_label(a),
                    super::mode_class_label(b),
                    "modes {a} and {b} elide different things and must not share a class clause"
                );
            }
        }
    }

    /// RED at 167e73f: `mode_class_label("full")` falls through to the generic
    /// `"transformed view"` catch-all instead of a dedicated description.
    ///
    /// Today: `mode_class_label("full")` returns `"transformed view"`.
    /// After fix: returns the `full` class clause.
    ///
    /// The clause was `"line-sliced view: content verbatim, lines outside the
    /// range omitted"` until the table's contract narrowed to the elided class
    /// alone; `lossy_view_marker` now supplies the `full view:` prefix, and the
    /// "content verbatim" half restated what `full` means rather than naming
    /// anything elided.
    #[test]
    fn test_mode_class_label_full_has_dedicated_arm() {
        let label = super::mode_class_label("full");
        let fallback = super::mode_class_label("__nonexistent__");
        assert_eq!(
            label, "lines outside range omitted",
            "full mode must have a dedicated class label, got: {label:?}"
        );
        assert_ne!(
            label, fallback,
            "full mode label must differ from the default fallback ({fallback:?})"
        );
    }

    /// Ceiling: the exact byte and cl100k-token cost of all 14 composed markers
    /// (7 class clauses x direct/origin form).
    ///
    /// Every one of these is an ADR-011 class-1 disclosure — unconditional — so
    /// its cost is paid on every lossy read. ADR-001's net-savings guard is a
    /// SIZE comparison, which makes the marker's own size load-bearing: on a
    /// small file it can decide whether skim serves the transform or falls back
    /// to raw (ADR-008 measured 186 B raw -> 166 B stdout plus a 277 B stderr
    /// marker = net +257 B, +138%). Pinning the costs here makes a future label
    /// edit show its guard consequence as a visible diff instead of silently
    /// moving that decision.
    ///
    /// # Two rows moved (rust-02 / consistency-13)
    ///
    /// `pseudo` went 90 → 128 B (24 → 32 t) direct and 124 → 162 B (32 → 40 t)
    /// origin; `minimal` went 84 → 108 B (24 → 28 t) and 118 → 142 B
    /// (32 → 36 t). Both clauses stopped naming classes their mode removes zero
    /// of in some languages and started naming the one it removes in all of
    /// them, which the ADR-011 amendment ranks above terseness for a class-1
    /// marker. The guard consequence runs in the safe direction: because
    /// `fidelity::decide_with_notice` charges the notice, a wider disclosure
    /// makes a marginal small file fall back to RAW — the reader then receives
    /// more content, never less.
    ///
    /// # The same two rows moved again (#742)
    ///
    /// `pseudo` went 128 → 145 B (32 → 35 t) direct and 162 → 179 B
    /// (40 → 43 t) origin; `minimal` went 108 → 124 B (28 → 30 t) and
    /// 142 → 158 B (36 → 38 t). Both clauses now name the function exception,
    /// because a comment inside a function stays on screen in every language
    /// and the old clause claimed it was gone. The guard consequence runs in the
    /// same safe direction as above.
    ///
    /// # What is pinned, exactly
    ///
    /// The `String` [`lossy_view_marker`] returns. The line that reaches stderr
    /// carries its own terminator ([`EmittedNotice::line`], which `process.rs`
    /// and `multi.rs` write with `eprint!`), so the cost ON THE WIRE is one byte
    /// and one cl100k token more than every number below (measured, not
    /// assumed).
    ///
    /// The origin column is held at `cat` for all seven rows so a row-to-row
    /// diff isolates the class clause rather than the origin word. A
    /// `head`/`tail` origin is one byte longer: `full` — the only mode that
    /// reaches this table via `head`/`tail` — costs 119 B / 32 t in its
    /// production origin form.
    ///
    /// The last row exercises the `_` fallback arm. No production `mode_str`
    /// reaches it (`multi.rs` derives the string from a closed mode enum), so
    /// `"unknown"` is a documented 7-character stand-in: the row pins the cost
    /// of the fallback CLAUSE, with the mode-name contribution held fixed.
    ///
    /// Token counts are cl100k_base via `tokens::count_tokens`, the same
    /// encoding `--show-stats` reports.
    #[test]
    fn test_lossy_view_marker_composed_cost_ceiling() {
        // (mode_str, direct bytes, direct tokens, origin bytes, origin tokens)
        const COSTS: &[(&str, usize, usize, usize, usize)] = &[
            ("pseudo", 145, 35, 179, 43),
            ("minimal", 124, 30, 158, 38),
            ("structure", 76, 22, 110, 30),
            ("signatures", 89, 24, 123, 33),
            ("types", 79, 24, 113, 32),
            ("full", 84, 24, 118, 32),
            ("unknown", 75, 22, 109, 30),
        ];

        for &(mode, direct_bytes, direct_tokens, origin_bytes, origin_tokens) in COSTS {
            let direct =
                lossy_view_marker(None, mode, 1, 1).expect("differing=1 must produce a marker");
            let origin = lossy_view_marker(Some("cat"), mode, 1, 1)
                .expect("differing=1 must produce a marker");

            assert_eq!(
                direct.len(),
                direct_bytes,
                "direct marker bytes moved for {mode}: {direct:?}"
            );
            assert_eq!(
                origin.len(),
                origin_bytes,
                "origin marker bytes moved for {mode}: {origin:?}"
            );
            assert_eq!(
                crate::tokens::count_tokens(&direct).expect("cl100k count is infallible"),
                direct_tokens,
                "direct marker tokens moved for {mode}: {direct:?}"
            );
            assert_eq!(
                crate::tokens::count_tokens(&origin).expect("cl100k count is infallible"),
                origin_tokens,
                "origin marker tokens moved for {mode}: {origin:?}"
            );
        }
    }

    /// The `head`/`tail` origin word is one byte longer than `cat`, and `full`
    /// only ever reaches the marker table through those two rewrites — so this
    /// is `full`'s real production cost, pinned beside the `cat`-normalised
    /// table above.
    #[test]
    fn test_lossy_view_marker_full_head_origin_cost() {
        let m = lossy_view_marker(Some("head"), "full", 1, 1)
            .expect("differing=1 must produce a marker");
        assert_eq!(m.len(), 119, "head-origin full marker bytes moved: {m:?}");
        assert_eq!(
            crate::tokens::count_tokens(&m).expect("cl100k count is infallible"),
            32,
            "head-origin full marker tokens moved: {m:?}"
        );
    }
}

// ============================================================================
// FilterTransparencyHeader
// ============================================================================

/// Emits filter transparency headers to stderr for observability.
///
/// Format: `[skim:{filter_name}:{tier}] {input} → {output} ({savings}%)`
pub(crate) struct FilterTransparencyHeader;

impl FilterTransparencyHeader {
    /// Emit a filter transparency header to the given writer (DI for testing).
    pub(crate) fn emit_to(
        writer: &mut impl Write,
        filter_name: &str,
        tier: &str,
        input_tokens: usize,
        output_tokens: usize,
    ) -> io::Result<()> {
        let savings = if input_tokens == 0 || output_tokens >= input_tokens {
            0
        } else {
            // Use u128 to avoid overflow when (input - output) * 100 exceeds usize::MAX.
            ((input_tokens - output_tokens) as u128 * 100 / input_tokens as u128) as usize
        };

        writeln!(
            writer,
            "[skim:{filter_name}:{tier}] {} \u{2192} {} ({savings}%)",
            tokens::format_number(input_tokens),
            tokens::format_number(output_tokens),
        )
    }

    /// Convenience wrapper: emit to stderr, locking once for the whole write.
    pub(crate) fn emit(filter_name: &str, tier: &str, input_tokens: usize, output_tokens: usize) {
        let stderr = io::stderr();
        let mut handle = stderr.lock();
        // Best-effort: ignore write errors to stderr
        let _ = Self::emit_to(&mut handle, filter_name, tier, input_tokens, output_tokens);
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shown_text_preserves_context_indent_and_discloses_clipping() {
        assert_eq!(shown_text("  match\t ", 0, true), "match\t ");
        assert_eq!(shown_text("  context\t ", 0, false), "  context\t ");
        assert_eq!(shown_text("  λ\u{1b}[2J", 1, true), "λ\\x1B[2J…[+1 byte]");
        assert_eq!(shown_text("  λ\u{1b}[2J", 7, true), "λ\\x1B[2J…[+7 bytes]");
    }

    fn quoted(arg: &str) -> Option<String> {
        shell_command(&["skim"], &[arg.to_owned()])
            .map(|line| line.strip_prefix("skim ").expect("the program").to_owned())
    }

    #[test]
    fn a_plain_argument_prints_without_quotes() {
        for arg in ["src/a.rs", "--top=3", "-g", "@scope/pkg", "a,b:c+d%e"] {
            assert_eq!(quoted(arg).as_deref(), Some(arg));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_special_argument_goes_in_single_quotes() {
        for (arg, want) in [
            ("", "''"),
            ("two words", "'two words'"),
            ("it's", r"'it'\''s'"),
            ("$HOME `id` \"x\" \\", "'$HOME `id` \"x\" \\'"),
            ("src/**", "'src/**'"),
            ("!vendor", "'!vendor'"),
            ("~/x", "'~/x'"),
            ("=ls", "'=ls'"),
            ("a;b|c&d", "'a;b|c&d'"),
            ("café", "'café'"),
        ] {
            assert_eq!(quoted(arg).as_deref(), Some(want), "{arg:?}");
        }
    }

    #[test]
    fn an_argument_that_changes_the_terminal_or_the_paste_gives_no_command() {
        for arg in [
            "a\nb",
            "a\rb",
            "a\tb",
            "\u{1b}[31m",
            "\u{7f}",
            "\u{9b}x",
            "a\u{202e}b",
            "a\u{200b}b",
            "a\u{a0}b",
            "\u{2028}",
        ] {
            assert_eq!(quoted(arg), None, "{arg:?}");
        }
    }

    #[test]
    fn a_command_above_the_byte_limit_is_not_printed() {
        let fits = "a".repeat(MAX_COMMAND_BYTES - "skim ".len());
        assert!(quoted(&fits).is_some());
        assert_eq!(quoted(&format!("{fits}a")), None);
    }

    #[test]
    fn output_limit_is_strict_and_stays_at_29000_characters() {
        assert_eq!(MAX_STDOUT_CHARS, 29_000);
        assert!(within_output_limit(28_999));
        assert!(!within_output_limit(29_000));
        assert!(!within_output_limit(29_001));
    }

    // ========================================================================
    // elision_marker tests
    // ========================================================================

    #[test]
    fn test_elision_marker_none_when_nothing_omitted() {
        assert_eq!(elision_marker(5, 5, "rows"), None);
        assert_eq!(elision_marker(6, 5, "rows"), None);
        assert_eq!(elision_marker(0, 0, "rows"), None);
    }

    #[test]
    fn test_elision_marker_exact_counts_and_escape_hatch() {
        let marker = elision_marker(300, 412, "lines").unwrap();
        assert!(
            marker.contains("112 lines omitted"),
            "must state exact omitted count: {marker}"
        );
        assert!(
            marker.contains("300 of 412 shown"),
            "must state shown/total: {marker}"
        );
        assert!(
            marker.contains("SKIM_PASSTHROUGH=1"),
            "must surface the escape hatch: {marker}"
        );
    }

    #[test]
    fn test_elision_marker_with_remedy_none_when_nothing_omitted() {
        assert_eq!(elision_marker_with_remedy(5, 5, "lines", "narrow it"), None);
        assert_eq!(elision_marker_with_remedy(6, 5, "lines", "narrow it"), None);
    }

    #[test]
    fn test_elision_marker_with_remedy_states_counts_and_its_own_remedy() {
        let marker = elision_marker_with_remedy(
            10_000,
            48_213,
            "lines",
            "use -c or -l for every file, or narrow the pattern",
        )
        .unwrap();
        assert_eq!(
            marker,
            "[skim] lines elided beyond 10000 of 48213 — use -c or -l for every file, \
             or narrow the pattern"
        );
        assert!(!marker.contains(ELISION_HINT), "{marker}");
    }

    #[test]
    fn test_elision_marker_unbounded_describes_kept_portion() {
        let marker = elision_marker_unbounded("first 64 KiB", "line content");
        assert!(marker.contains("first 64 KiB"), "{marker}");
        assert!(marker.contains("SKIM_PASSTHROUGH=1"), "{marker}");
    }

    // ========================================================================
    // ParseResult tests
    // ========================================================================

    #[test]
    fn test_full_is_full() {
        let result: ParseResult<String> = ParseResult::Full("hello".to_string());
        assert!(result.is_full());
        assert!(!result.is_degraded());
        assert!(!result.is_passthrough());
    }

    #[test]
    fn test_degraded_is_degraded() {
        let markers = vec!["missing field".to_string(), "bad format".to_string()];
        let result: ParseResult<String> =
            ParseResult::Degraded("partial".to_string(), markers.clone());
        assert!(result.is_degraded());
        assert!(!result.is_full());
        assert!(!result.is_passthrough());
        // Markers are accessible
        if let ParseResult::Degraded(_, m) = &result {
            assert_eq!(m.len(), 2);
            assert_eq!(m[0], "missing field");
            assert_eq!(m[1], "bad format");
        } else {
            panic!("expected Degraded variant");
        }
    }

    #[test]
    fn test_passthrough_is_passthrough() {
        let result: ParseResult<String> = ParseResult::Passthrough("raw output".to_string());
        assert!(result.is_passthrough());
        assert!(!result.is_full());
        assert!(!result.is_degraded());
    }

    #[test]
    fn test_raw_passthrough_is_passthrough() {
        // RawPassthrough is the payload-less passthrough variant; is_passthrough()
        // must return true so execution.rs routes it through the same passthrough
        // path as Passthrough(String).
        let result: ParseResult<String> = ParseResult::RawPassthrough;
        assert!(
            result.is_passthrough(),
            "RawPassthrough must be recognised as passthrough tier"
        );
        assert!(!result.is_full());
        assert!(!result.is_degraded());
    }

    #[test]
    fn test_raw_passthrough_tier_name() {
        let result: ParseResult<String> = ParseResult::RawPassthrough;
        assert_eq!(
            result.tier_name(),
            "passthrough",
            "RawPassthrough tier_name must be \"passthrough\""
        );
    }

    #[test]
    fn test_raw_passthrough_content_is_empty() {
        // content() returns "" for RawPassthrough — the actual bytes live in
        // CommandOutput::stdout, not in the parse result.
        let result: ParseResult<String> = ParseResult::RawPassthrough;
        assert_eq!(
            result.content(),
            "",
            "RawPassthrough content() must be empty; bytes come from CommandOutput::stdout"
        );
    }

    #[test]
    fn test_tier_names() {
        let full: ParseResult<String> = ParseResult::Full("a".to_string());
        let degraded: ParseResult<String> =
            ParseResult::Degraded("b".to_string(), vec!["w".to_string()]);
        let passthrough: ParseResult<String> = ParseResult::Passthrough("c".to_string());
        let raw_passthrough: ParseResult<String> = ParseResult::RawPassthrough;

        assert_eq!(full.tier_name(), "full");
        assert_eq!(degraded.tier_name(), "degraded");
        assert_eq!(passthrough.tier_name(), "passthrough");
        assert_eq!(raw_passthrough.tier_name(), "passthrough");
    }

    #[test]
    fn test_content_accessor() {
        let full: ParseResult<String> = ParseResult::Full("full content".to_string());
        let degraded: ParseResult<String> =
            ParseResult::Degraded("degraded content".to_string(), vec![]);
        let passthrough: ParseResult<String> =
            ParseResult::Passthrough("passthrough content".to_string());
        let raw_passthrough: ParseResult<String> = ParseResult::RawPassthrough;

        assert_eq!(full.content(), "full content");
        assert_eq!(degraded.content(), "degraded content");
        assert_eq!(passthrough.content(), "passthrough content");
        // RawPassthrough carries no payload; content() returns "" so callers
        // know to read from CommandOutput::stdout directly.
        assert_eq!(raw_passthrough.content(), "");
    }

    #[test]
    fn test_into_content() {
        let full: ParseResult<String> = ParseResult::Full("full".to_string());
        assert_eq!(full.into_content(), "full");

        let degraded: ParseResult<String> =
            ParseResult::Degraded("degraded".to_string(), vec!["m".to_string()]);
        assert_eq!(degraded.into_content(), "degraded");

        let passthrough: ParseResult<String> = ParseResult::Passthrough("passthrough".to_string());
        assert_eq!(passthrough.into_content(), "passthrough");
    }

    #[test]
    fn test_emit_markers_full_is_noop() {
        let result: ParseResult<String> = ParseResult::Full("ok".to_string());
        let mut buf = Vec::new();
        result.emit_markers(&mut buf).unwrap();
        assert!(buf.is_empty(), "Full should write nothing");
    }

    #[test]
    fn test_emit_markers_degraded_writes_warnings() {
        let _guard = crate::debug::DebugTestGuard::acquire();
        crate::debug::force_enable_debug();
        let markers = vec!["issue one".to_string(), "issue two".to_string()];
        let result: ParseResult<String> = ParseResult::Degraded("content".to_string(), markers);
        let mut buf = Vec::new();
        result.emit_markers(&mut buf).unwrap();
        let output = String::from_utf8(buf).unwrap();
        assert!(
            output.contains("[skim:warning] issue one"),
            "expected warning for first marker, got: {output}"
        );
        assert!(
            output.contains("[skim:warning] issue two"),
            "expected warning for second marker, got: {output}"
        );
    }

    #[test]
    fn test_emit_markers_passthrough_writes_notice() {
        let _guard = crate::debug::DebugTestGuard::acquire();
        crate::debug::force_enable_debug();
        let result: ParseResult<String> = ParseResult::Passthrough("raw".to_string());
        let mut buf = Vec::new();
        result.emit_markers(&mut buf).unwrap();
        let output = String::from_utf8(buf).unwrap();
        assert!(
            output.contains("[skim:notice]"),
            "expected notice in output, got: {output}"
        );
    }

    #[test]
    fn test_emit_markers_degraded_silent_without_debug() {
        let _guard = crate::debug::DebugTestGuard::acquire();
        let markers = vec!["issue one".to_string(), "issue two".to_string()];
        let result: ParseResult<String> = ParseResult::Degraded("content".to_string(), markers);
        let mut buf = Vec::new();
        result.emit_markers(&mut buf).unwrap();
        assert!(
            buf.is_empty(),
            "Degraded should write nothing when debug is disabled"
        );
    }

    #[test]
    fn test_emit_markers_passthrough_silent_without_debug() {
        let _guard = crate::debug::DebugTestGuard::acquire();
        let result: ParseResult<String> = ParseResult::Passthrough("raw".to_string());
        let mut buf = Vec::new();
        result.emit_markers(&mut buf).unwrap();
        assert!(
            buf.is_empty(),
            "Passthrough should write nothing when debug is disabled"
        );
    }

    // ========================================================================
    // PassthroughCleaner tests
    // ========================================================================

    #[test]
    fn test_strip_ansi_cow_borrows_when_clean() {
        let input = "no ansi codes here";
        let result = strip_ansi_cow(input);
        assert!(
            matches!(result, std::borrow::Cow::Borrowed(_)),
            "expected Borrowed for input without ESC bytes"
        );
        assert_eq!(result, "no ansi codes here");
    }

    #[test]
    fn test_strip_ansi_cow_allocates_when_ansi_present() {
        let input = "\x1b[31mred\x1b[0m";
        let result = strip_ansi_cow(input);
        assert!(
            matches!(result, std::borrow::Cow::Owned(_)),
            "expected Owned for input with ESC bytes"
        );
        assert_eq!(result, "red");
    }

    #[test]
    fn test_strip_ansi_cow_empty_input() {
        let input = "";
        let result = strip_ansi_cow(input);
        assert!(
            matches!(result, std::borrow::Cow::Borrowed(_)),
            "expected Borrowed for empty input"
        );
        assert_eq!(result, "");
    }

    /// Issue #465 regression: `strip_ansi_cow` must preserve TABs when ESC bytes
    /// are present.  Before the fix, `strip_ansi_escapes::strip_str` (vte-based)
    /// discarded ALL C0 control bytes — including TABs — whenever a single ESC byte
    /// appeared anywhere in the buffer, even on completely different lines.
    #[test]
    fn test_strip_ansi_cow_preserves_tabs_when_esc_present() {
        // Three lines: line 1 has a TAB only, line 2 has both CSI sequences and a
        // TAB, line 3 has a TAB only.  One ESC byte was enough to destroy all three
        // tabs under the old implementation.
        let input = "a\tb\n\x1b[32mc\x1b[0m\td\n e\tf\n";
        let result = strip_ansi_cow(input);
        assert!(
            matches!(result, std::borrow::Cow::Owned(_)),
            "ESC byte present — must allocate (Cow::Owned)"
        );
        assert_eq!(
            &*result, "a\tb\nc\td\n e\tf\n",
            "CSI sequences stripped; all 3 TABs preserved (#465)"
        );
        assert_eq!(
            result.matches('\t').count(),
            3,
            "exactly 3 TABs must survive"
        );
        assert!(
            !result.contains('\x1b'),
            "no ESC bytes must remain after stripping"
        );
    }

    /// Negative / pinning test for #465: C0 controls other than ESC-sequence bytes
    /// themselves (BEL, BS, VT, FF, CR) must survive the strip.
    ///
    /// `strip_ansi_escapes::strip_str` would have destroyed every one of these (it
    /// emits only printables + `\n`); `strip_escape_sequences` must not.
    #[test]
    fn test_strip_ansi_cow_preserves_other_c0_controls_when_esc_present() {
        // A CSI sequence at the start + every problematic C0 control after it.
        let input = "\x1b[31mstart\x1b[0m\x07\x08\x0b\x0c\x0d";
        let result = strip_ansi_cow(input);
        assert!(
            matches!(result, std::borrow::Cow::Owned(_)),
            "ESC byte present — Cow::Owned"
        );
        assert_eq!(
            &*result, "start\x07\x08\x0b\x0c\x0d",
            "BEL(\\x07), BS(\\x08), VT(\\x0b), FF(\\x0c), CR(\\x0d) must survive — \
             the old strip_ansi_escapes::strip_str destroyed them (issue #465)"
        );
    }

    /// OSC termination variants and truncated-sequence robustness.
    #[test]
    fn test_strip_ansi_cow_osc_and_truncated_sequences() {
        // BEL-terminated OSC (e.g. terminal title set).
        let result = strip_ansi_cow("before\x1b]0;title\x07after");
        assert_eq!(
            &*result, "beforeafter",
            "OSC terminated by BEL must be fully stripped"
        );

        // ST-terminated OSC (ESC \).
        let result = strip_ansi_cow("before\x1b]0;title\x1b\\after");
        assert_eq!(
            &*result, "beforeafter",
            "OSC terminated by ST (ESC \\) must be fully stripped"
        );

        // Unterminated CSI: input ends before final byte — must emit literally,
        // not silently drop content (#317 / Group 1b).
        let result = strip_ansi_cow("ok\x1b[32");
        assert_eq!(
            &*result, "ok\x1b[32",
            "unterminated CSI: consumed bytes must be emitted literally, not dropped"
        );

        // Unterminated OSC: input ends without BEL or ST — must emit literally,
        // not silently drop content (#317 / Group 1a).
        let result = strip_ansi_cow("ok\x1b]0;title");
        assert_eq!(
            &*result, "ok\x1b]0;title",
            "unterminated OSC: consumed bytes must be emitted literally, not dropped"
        );

        // Content after a complete sequence (including a TAB) must be preserved.
        let result = strip_ansi_cow("\x1b[32mcolored\x1b[0m extra\ttext");
        assert_eq!(
            &*result, "colored extra\ttext",
            "content after sequence including TAB must be preserved"
        );
    }

    /// Group 1a: unterminated OSC with a non-empty body — the body MUST survive.
    ///
    /// Before the fix: the OSC body was silently consumed, violating #317.
    /// After the fix: the consumed bytes are emitted literally.
    #[test]
    fn test_strip_escape_sequences_unterminated_osc_emits_literally() {
        // OSC with a long body and no BEL/ST terminator.
        let input = "preamble\x1b]osc-body-must-survive";
        let result = strip_escape_sequences(input);
        assert_eq!(
            result, "preamble\x1b]osc-body-must-survive",
            "unterminated OSC body must not be silently discarded (#317 / Group 1a)"
        );
    }

    /// Group 1b: unterminated CSI with a non-empty body — the body MUST survive.
    ///
    /// Before the fix: the CSI body was silently consumed, violating #317.
    /// After the fix: the consumed bytes are emitted literally.
    #[test]
    fn test_strip_escape_sequences_unterminated_csi_emits_literally() {
        // CSI with parameter bytes (digits, all in 0x30..=0x3F) and no final byte.
        let input = "preamble\x1b[9999;9999";
        let result = strip_escape_sequences(input);
        assert_eq!(
            result, "preamble\x1b[9999;9999",
            "unterminated CSI body must not be silently discarded (#317 / Group 1b)"
        );
    }

    /// Group 1c: bare ESC immediately before `\n` must NOT consume the newline.
    ///
    /// Before the fix: the `_ => {}` arm consumed the next byte unconditionally,
    /// so ESC before `\n` caused two lines to merge.
    /// After the fix: control characters are not consumed by the bare-ESC arm.
    #[test]
    fn test_strip_escape_sequences_bare_esc_before_newline_preserves_newline() {
        let input = "line1\x1b\nline2";
        let result = strip_escape_sequences(input);
        // `\n` must survive; the bare ESC is emitted literally (safe direction).
        assert!(
            result.contains('\n'),
            "newline after bare ESC must survive — two lines must not merge (Group 1c); \
             got: {result:?}"
        );
        assert_eq!(
            result, "line1\x1b\nline2",
            "bare ESC emitted literally and newline preserved (Group 1c)"
        );
    }

    /// #317: a malformed CSI must not scan across a newline and swallow it.
    ///
    /// `ESC [ 3 2` with no final byte before the line break used to keep scanning
    /// until it hit the first byte in `0x40..=0x7e` — the `H` of the *next* line —
    /// consuming the `\n` and the `H` with it.  Two lines merged and two content
    /// bytes vanished.  The body-validity bail stops the scan at the newline and
    /// emits the consumed bytes literally.
    #[test]
    fn test_strip_escape_sequences_malformed_csi_does_not_swallow_newline() {
        let input = "line1 \x1b[32\nHello world\tkeep\n";
        let result = strip_escape_sequences(input);
        assert_eq!(
            result, input,
            "a malformed CSI is not a real sequence — every byte must survive (#317)"
        );
        assert_eq!(
            result.matches('\n').count(),
            2,
            "both newlines must survive — lines must not merge"
        );
    }

    /// #317: an unterminated OSC must not scan across a newline to a later BEL.
    ///
    /// Without the C0 bail, `ESC ]` would consume everything up to the next stray
    /// BEL anywhere downstream, silently deleting whole lines of real content.
    #[test]
    fn test_strip_escape_sequences_malformed_osc_does_not_swallow_lines() {
        let input = "one\x1b]notice\ntwo\tthree\x07four\n";
        let result = strip_escape_sequences(input);
        assert_eq!(
            result, input,
            "an OSC body cannot contain a newline — bail and emit literally (#317)"
        );
    }

    /// Byte-conservation property: output length equals input length minus the
    /// bytes of genuinely well-formed escape sequences, and never less.
    #[test]
    fn test_strip_escape_sequences_never_loses_content_bytes() {
        // (input, expected) — expected is input minus only well-formed sequences.
        let cases: &[(&str, &str)] = &[
            ("\x1b[1;31mred\x1b[0m", "red"),
            ("\x1b]0;title\x07body", "body"),
            ("\x1b]0;title\x1b\\body", "body"),
            // Malformed / non-sequence ESC usage — nothing may be dropped.
            ("a\x1b[32\nb", "a\x1b[32\nb"),
            ("a\x1b[9999;9999", "a\x1b[9999;9999"),
            ("a\x1b]unterminated", "a\x1b]unterminated"),
            ("a\x1b\nb", "a\x1b\nb"),
            ("a\x1b[\tb", "a\x1b[\tb"),
            ("a\x1b]x\ny\x07z", "a\x1b]x\ny\x07z"),
        ];
        for (input, expected) in cases {
            let result = strip_escape_sequences(input);
            assert_eq!(
                &result, expected,
                "byte conservation violated for input {input:?}"
            );
        }
    }

    /// Group 2 regression: `strip_ansi` must preserve TABs when an ESC is present.
    ///
    /// The old `strip_ansi_escapes::strip_str` destroyed ALL C0 controls including
    /// TABs when any ESC byte appeared anywhere in the buffer (issue #465 / PF-006).
    #[test]
    fn test_strip_ansi_preserves_tabs_when_esc_present() {
        // ESC sequence on line 2; TABs on all three lines.
        let input = "a\tb\n\x1b[32mc\x1b[0m\td\ne\tf\n";
        let result = strip_ansi(input);
        assert_eq!(
            result, "a\tb\nc\td\ne\tf\n",
            "CSI sequences stripped; all TABs must survive — \
             old strip_ansi_escapes::strip_str destroyed them (#465 / Group 2)"
        );
        assert!(!result.contains('\x1b'), "no ESC bytes must remain");
    }

    #[test]
    fn test_strip_ansi_removes_color_codes() {
        let input = "\x1b[31mred\x1b[0m";
        let result = strip_ansi(input);
        assert_eq!(result, "red");
    }

    #[test]
    fn test_strip_ansi_preserves_plain_text() {
        let input = "plain text with no escapes";
        let result = strip_ansi(input);
        assert_eq!(result, "plain text with no escapes");
    }

    #[test]
    fn test_strip_ansi_handles_only_escape_codes() {
        // Input that is entirely ANSI escape sequences
        let input = "\x1b[31m\x1b[1m\x1b[0m";
        let result = strip_ansi(input);
        assert_eq!(result, "");
    }

    // ========================================================================
    // PassthroughTruncator tests
    // ========================================================================

    #[test]
    fn test_truncate_within_budget() {
        // Short content should be returned unchanged
        let content = "hello world";
        let budget = 1000;
        let result = PassthroughTruncator::truncate_to_budget(content, budget).unwrap();
        assert_eq!(result, content);
    }

    #[test]
    fn test_truncate_over_budget_reduces() {
        // Create content that exceeds budget
        let lines: Vec<String> = (0..100)
            .map(|i| format!("This is line number {i} with some extra content to use tokens"))
            .collect();
        let content = lines.join("\n");

        let budget = 20;
        let result = PassthroughTruncator::truncate_to_budget(&content, budget).unwrap();

        // Output tokens should be within budget (approximately — the truncation marker
        // adds a few tokens, but the kept lines should be <= budget)
        let output_tokens = tokens::count_tokens(&result).unwrap();
        // Allow some margin for the truncation marker itself
        assert!(
            output_tokens < budget + 20,
            "output tokens ({output_tokens}) should be close to budget ({budget})"
        );
        assert!(
            result.len() < content.len(),
            "truncated output should be shorter"
        );
    }

    #[test]
    fn test_truncate_appends_marker() {
        let lines: Vec<String> = (0..50)
            .map(|i| format!("Line {i} with enough content to generate several tokens"))
            .collect();
        let content = lines.join("\n");

        let budget = 10;
        let result = PassthroughTruncator::truncate_to_budget(&content, budget).unwrap();

        assert!(
            result.contains("[... truncated"),
            "expected truncation marker in output, got: {result}"
        );
    }

    #[test]
    fn test_truncate_empty_input() {
        let result = PassthroughTruncator::truncate_to_budget("", 100).unwrap();
        assert_eq!(result, "");
    }

    #[test]
    fn test_truncate_single_long_line() {
        // A single very long line with no \n
        let long_line = "word ".repeat(500);
        let budget = 10;
        let result = PassthroughTruncator::truncate_to_budget(&long_line, budget).unwrap();

        assert!(
            result.contains("[... truncated"),
            "expected truncation marker for single long line"
        );
        assert!(
            result.len() < long_line.len(),
            "truncated output should be shorter than input"
        );
    }

    // ========================================================================
    // FilterTransparencyHeader tests
    // ========================================================================

    #[test]
    fn test_header_format() {
        let mut buf = Vec::new();
        FilterTransparencyHeader::emit_to(&mut buf, "test-filter", "full", 1000, 200).unwrap();
        let output = String::from_utf8(buf).unwrap();

        assert!(
            output.contains("[skim:test-filter:full]"),
            "expected header prefix, got: {output}"
        );
        assert!(
            output.contains("\u{2192}"),
            "expected Unicode arrow, got: {output}"
        );
        assert!(
            output.contains("80%"),
            "expected 80% savings, got: {output}"
        );
    }

    #[test]
    fn test_header_zero_input_tokens() {
        let mut buf = Vec::new();
        FilterTransparencyHeader::emit_to(&mut buf, "filter", "passthrough", 0, 0).unwrap();
        let output = String::from_utf8(buf).unwrap();

        assert!(
            output.contains("0%"),
            "expected 0% savings for zero input, got: {output}"
        );
        // Should not panic from division by zero
    }

    #[test]
    fn test_header_output_exceeds_input_no_underflow() {
        // When output_tokens > input_tokens, savings should be 0% (not panic from usize underflow)
        let mut buf = Vec::new();
        FilterTransparencyHeader::emit_to(&mut buf, "filter", "degraded", 100, 200).unwrap();
        let output = String::from_utf8(buf).unwrap();

        assert!(
            output.contains("0%"),
            "expected 0% savings when output exceeds input, got: {output}"
        );
    }

    #[test]
    fn test_header_uses_format_number() {
        let mut buf = Vec::new();
        FilterTransparencyHeader::emit_to(&mut buf, "f", "full", 1_500_000, 500_000).unwrap();
        let output = String::from_utf8(buf).unwrap();

        assert!(
            output.contains("1,500,000"),
            "expected thousands-separated input tokens, got: {output}"
        );
        assert!(
            output.contains("500,000"),
            "expected thousands-separated output tokens, got: {output}"
        );
    }

    // ========================================================================
    // OutputMode tests
    // ========================================================================

    #[test]
    fn test_from_exit_code_zero_is_compact() {
        assert_eq!(OutputMode::from_exit_code(0), OutputMode::Compact);
    }

    #[test]
    fn test_from_exit_code_nonzero_is_verbose() {
        assert_eq!(OutputMode::from_exit_code(1), OutputMode::Verbose);
    }

    #[test]
    fn test_from_exit_code_negative_is_verbose() {
        assert_eq!(OutputMode::from_exit_code(-1), OutputMode::Verbose);
    }

    #[test]
    fn test_from_optional_none_is_verbose() {
        assert_eq!(
            OutputMode::from_optional_exit_code(None),
            OutputMode::Verbose
        );
    }

    #[test]
    fn test_from_optional_some_zero_is_compact() {
        assert_eq!(
            OutputMode::from_optional_exit_code(Some(0)),
            OutputMode::Compact
        );
    }

    #[test]
    fn test_from_optional_some_nonzero_is_verbose() {
        assert_eq!(
            OutputMode::from_optional_exit_code(Some(1)),
            OutputMode::Verbose
        );
    }

    #[test]
    fn test_truncate_zero_budget_non_empty() {
        let content = "line one\nline two\nline three";
        let result = PassthroughTruncator::truncate_to_budget(content, 0).unwrap();
        assert!(
            result.contains("[... truncated 3 lines]"),
            "expected truncation marker for 3 lines, got: {result}"
        );
        assert!(
            !result.contains("line one"),
            "expected no original content in zero-budget output, got: {result}"
        );
    }

    #[test]
    fn test_clean_unicode_with_ansi() {
        let input = "\x1b[31m🦀 hello\x1b[0m";
        assert_eq!(strip_ansi(input), "🦀 hello");
    }

    #[test]
    fn test_clean_8bit_color_codes() {
        // 256-color ANSI: ESC[38;5;196m (foreground color 196 = bright red)
        let input = "\x1b[38;5;196mred\x1b[0m";
        assert_eq!(strip_ansi(input), "red");
    }

    // ========================================================================
    // Adversarial PassthroughTruncator tests
    // ========================================================================

    #[test]
    fn test_truncate_budget_one_token() {
        // With budget of 1, almost all multi-token content should be truncated
        let content = "This is a fairly long line with many words\nAnother line here\nAnd a third";
        let result = PassthroughTruncator::truncate_to_budget(content, 1).unwrap();
        assert!(
            result.contains("[... truncated"),
            "expected truncation marker with budget=1, got: {result}"
        );
        assert!(
            result.len() < content.len(),
            "expected shorter output with budget=1"
        );
    }

    #[test]
    fn test_truncate_unicode_char_boundaries() {
        // Many multi-byte characters — binary search must not split a char
        let content = "🦀".repeat(200);
        let budget = 5;
        let result = PassthroughTruncator::truncate_to_budget(&content, budget).unwrap();
        // Must be valid UTF-8 (would panic on construction if not)
        assert!(
            result.contains("[... truncated"),
            "expected truncation marker for long unicode content"
        );
    }

    #[test]
    fn test_truncate_only_blank_lines() {
        // Input is only newlines — should not panic
        let content = "\n\n\n\n\n";
        let result = PassthroughTruncator::truncate_to_budget(content, 2).unwrap();
        // Either fits (blank lines are cheap tokens) or truncates gracefully
        assert!(!result.is_empty() || content.is_empty());
    }

    #[test]
    fn test_truncate_content_exactly_at_budget() {
        // Content that fits exactly should be returned unchanged
        let content = "hello";
        let tokens = tokens::count_tokens(content).unwrap();
        let result = PassthroughTruncator::truncate_to_budget(content, tokens).unwrap();
        assert_eq!(
            result, content,
            "content at exact budget should be unchanged"
        );
    }

    #[test]
    fn test_truncate_mixed_newline_styles() {
        // Content with \r\n — truncator splits on \n, leaving \r at end of lines
        let content = "line1\r\nline2\r\nline3\r\nline4\r\nline5\r\nline6\r\nline7\r\nline8\r\nline9\r\nline10";
        let result = PassthroughTruncator::truncate_to_budget(content, 5).unwrap();
        // Should not panic and should produce valid output
        assert!(!result.is_empty());
    }

    // ========================================================================
    // Adversarial FilterTransparencyHeader tests
    // ========================================================================

    #[test]
    fn test_header_large_token_no_overflow() {
        // usize::MAX / 2 * 100 would overflow usize — verify no panic
        let mut buf = Vec::new();
        FilterTransparencyHeader::emit_to(&mut buf, "filter", "full", usize::MAX / 2, 0).unwrap();
        let output = String::from_utf8(buf).unwrap();

        // Should produce ~100% savings without panic
        assert!(
            output.contains("100%") || output.contains("99%"),
            "expected ~100% savings for huge input with zero output, got: {output}"
        );
    }

    // ========================================================================
    // to_json_envelope tests
    // ========================================================================

    /// Minimal type for testing to_json_envelope without coupling to canonical types.
    #[derive(Debug, Clone, serde::Serialize)]
    struct StubResult {
        name: String,
        count: usize,
    }

    #[test]
    fn test_to_json_envelope_full_no_wrapper() {
        let inner = StubResult {
            name: "test".to_string(),
            count: 42,
        };
        let result: ParseResult<StubResult> = ParseResult::Full(inner);
        let json_str = result.to_json_envelope().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        // Full: direct serialization, no envelope
        assert_eq!(parsed["name"], "test");
        assert_eq!(parsed["count"], 42);
        assert!(parsed.get("tier").is_none(), "Full should have no tier key");
    }

    #[test]
    fn test_to_json_envelope_degraded_has_envelope() {
        let inner = StubResult {
            name: "partial".to_string(),
            count: 7,
        };
        let warnings = vec!["regex fallback".to_string(), "missing field".to_string()];
        let result: ParseResult<StubResult> = ParseResult::Degraded(inner, warnings);
        let json_str = result.to_json_envelope().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed["tier"], "degraded");
        assert_eq!(parsed["warnings"][0], "regex fallback");
        assert_eq!(parsed["warnings"][1], "missing field");
        assert_eq!(parsed["result"]["name"], "partial");
        assert_eq!(parsed["result"]["count"], 7);
    }

    #[test]
    fn test_to_json_envelope_passthrough_has_envelope() {
        let result: ParseResult<StubResult> =
            ParseResult::Passthrough("raw output here".to_string());
        let json_str = result.to_json_envelope().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        assert_eq!(parsed["tier"], "passthrough");
        assert_eq!(parsed["raw"], "raw output here");
        assert!(
            parsed.get("result").is_none(),
            "Passthrough should have no result key"
        );
    }

    /// Pins the exact field set of the passthrough JSON envelope so that
    /// `Passthrough(String)` (via `to_json_envelope`) and `RawPassthrough`
    /// (inline `serde_json::json!` in `execution.rs`) cannot drift apart.
    ///
    /// Both variants must produce exactly two fields — `tier` and `raw` — with
    /// no legacy `tool` field or any other additions.  Eight wrappers rely on
    /// this equivalence: `grep`, `rg` (Passthrough(String)) and `find`, `wc`,
    /// `df`, `du`, `ps`, `ls` (RawPassthrough).  The `RawPassthrough` half is
    /// covered by the `test_subcommand_file_json_passthrough_envelope`
    /// integration test in `cli_subcommand.rs`.
    #[test]
    fn test_to_json_envelope_passthrough_exact_fields() {
        let raw = "./src/main.rs\n./src/lib.rs\n";
        let result: ParseResult<String> = ParseResult::Passthrough(raw.to_string());
        let json_str = result.to_json_envelope().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json_str).unwrap();
        let obj = parsed.as_object().unwrap();
        // Exactly two fields: tier and raw.
        assert_eq!(
            obj.len(),
            2,
            "passthrough envelope must have exactly 2 fields (tier, raw), got: {obj:?}"
        );
        assert_eq!(
            parsed["tier"], "passthrough",
            "tier field must be \"passthrough\""
        );
        assert_eq!(
            parsed["raw"].as_str(),
            Some(raw),
            "raw field must carry the payload verbatim"
        );
        // No 'tool' field — this was the pre-ADR-009 Full(FileResult) shape.
        assert!(
            parsed.get("tool").is_none(),
            "passthrough envelope must not contain 'tool' field"
        );
    }
}
