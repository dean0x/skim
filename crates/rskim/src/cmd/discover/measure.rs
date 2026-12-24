//! Label and measure stored tool results without opening their paths or running commands.

use std::collections::HashMap;
use std::panic::{self, PanicHookInfo, UnwindSafe};
use std::path::Path;

use rskim_core::{Language, Mode, TransformConfig, transform_with_line_map_for_path};
use sha2::{Digest, Sha256};

use crate::cmd::report_view::safe_label;
use crate::cmd::rewrite::{
    CommandClassification, ServedView, ViewDecline, classify_command, command_head_shape,
    command_heads, is_rule_program, rule_starts_with, served_view,
};
use crate::cmd::session::ScanResult;
use crate::cmd::{RAW_BY_DESIGN_TOOLS, is_known_subcommand};
use crate::output::is_rewrite_origin;
use crate::tokens;

pub(super) const MAX_TRANSFORM_INPUT_BYTES: usize = 1024 * 1024;
pub(super) const MAX_COMMAND_BYTES: usize = 64 * 1024;
const MAX_HEAD_BYTES: usize = 32;
const MAX_READ_MEMO_ENTRIES: usize = 4096;
const OTHER: &str = "(other)";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum CommandStatus {
    Rewritable,
    RawByDesign,
    Unhandled,
    AlreadyCompact,
    ServedBySkim,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct CommandLabel {
    pub(super) label: String,
    /// The safe head of a single segment. Compound and unknown labels have none.
    pub(super) head: Option<String>,
    pub(super) status: CommandStatus,
    pub(super) over_cap: bool,
}

/// Label from names only. A second word qualifies only if it is in the rule table.
#[must_use]
pub(super) fn label_command(command: &str) -> CommandLabel {
    if command.len() > MAX_COMMAND_BYTES {
        return CommandLabel {
            label: OTHER.into(),
            head: None,
            status: CommandStatus::Unhandled,
            over_cap: true,
        };
    }

    let command = command.trim();
    let (base, origin, _) = super::analysis::strip_assignments(command);
    let (first, tail) = first_word(base);
    let served = first == "skim";
    let (label, head) = if served {
        served_label(tail, origin)
    } else {
        label_parts(command)
    };
    let status = if served {
        CommandStatus::ServedBySkim
    } else if head
        .as_deref()
        .is_some_and(|h| RAW_BY_DESIGN_TOOLS.contains(&h))
    {
        CommandStatus::RawByDesign
    } else {
        // Use the rewrite rules to classify only. Drop the rewritten text.
        match classify_command(command) {
            CommandClassification::Rewritten(_) => CommandStatus::Rewritable,
            CommandClassification::AlreadyCompact => CommandStatus::AlreadyCompact,
            CommandClassification::RawByDesign => CommandStatus::RawByDesign,
            CommandClassification::Unhandled => CommandStatus::Unhandled,
        }
    };
    CommandLabel {
        label,
        head,
        status,
        over_cap: false,
    }
}

/// A logged skim invocation can be a file read. Do not treat its file as a program.
fn served_label(tail: &str, origin: Option<&str>) -> (String, Option<String>) {
    match origin {
        Some(origin) if is_rewrite_origin(origin) => label_parts(origin),
        None => {
            let (program, _) = first_word(tail);
            if is_known_subcommand(program) || is_rule_program(program) {
                label_parts(tail)
            } else {
                (OTHER.into(), None)
            }
        }
        Some(_) => (OTHER.into(), None),
    }
}

fn first_word(text: &str) -> (&str, &str) {
    let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    (first, rest.trim_start())
}

fn label_parts(command: &str) -> (String, Option<String>) {
    let shape = command_head_shape(command);
    if shape.segments > 1 {
        return ("(compound)".into(), None);
    }
    if shape.segments != 1 {
        return (OTHER.into(), None);
    }
    // Confirm that the candidate occupies the program position before displaying it.
    let mut program = command.trim_end_matches([' ', '\t', '\r', '\n', ';']);
    for _ in 0..command.len() {
        program = super::analysis::strip_assignments(program).0;
        let (prefix, rest) = first_word(program);
        if !matches!(prefix, "sudo" | "command") {
            break;
        }
        program = rest;
    }
    let (first, rest) = first_word(program);
    let mut heads = command_heads(program);
    let head = (heads.len() == 1)
        .then(|| heads.pop())
        .flatten()
        .filter(|h| {
            Some(h.as_str()) == first.rsplit('/').next()
                && h.len() <= MAX_HEAD_BYTES
                && safe_label(h) != OTHER
        });
    if first.contains('/') || shape.path_head {
        return ("(script)".into(), head);
    }
    let Some(head) = head else {
        return (OTHER.into(), None);
    };
    let word = rest.split_whitespace().next();
    let label = match word {
        Some(word) if rule_starts_with(&head, word) => format!("{head} {word}"),
        _ => head.clone(),
    };
    (label, Some(head))
}

/// Keep a tool name or the server part of an MCP name. Never keep the MCP action.
#[must_use]
pub(super) fn family_label(tool_name: &str) -> String {
    if let Some(name) = tool_name.strip_prefix("mcp__") {
        let server = match name.split_once("__") {
            Some((server, tool)) if !tool.is_empty() => safe_label(server),
            _ => OTHER,
        };
        format!("mcp {server}")
    } else {
        safe_label(tool_name).to_owned()
    }
}

/// Remove only a complete, consecutive line number series. Keep the source bytes
/// after each separator, including each line ending and the lack of a final one.
#[must_use]
pub(super) fn strip_read_prefixes(text: &str) -> Option<String> {
    let mut source = String::new();
    let mut previous: Option<u64> = None;
    for line in text.split_inclusive('\n') {
        let separator = line.find(['\t', '→'])?;
        let (prefix, tail) = line.split_at(separator);
        let (digits, content) = if let Some(content) = tail.strip_prefix('\t') {
            (prefix, content)
        } else {
            (prefix.trim_start_matches(' '), tail.strip_prefix('→')?)
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let number = digits.parse::<u64>().ok()?;
        if previous.is_some_and(|n| n.checked_add(1) != Some(number)) {
            return None;
        }
        previous = Some(number);
        source.push_str(content);
    }
    Some(source)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ViewTokens {
    pub(super) raw: usize,
    pub(super) served: usize,
    pub(super) marker: usize,
}

impl ViewTokens {
    #[must_use]
    pub(super) fn saving(self) -> usize {
        self.raw
            .saturating_sub(self.served)
            .saturating_sub(self.marker)
    }
}

/// One fixed reason per declined result. Never retain the caught error or view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum MeasureDecline {
    ErrorResult,
    PartialRead,
    EmptyRead,
    UnknownReadPrefix,
    OverCap,
    NoLanguage,
    TokenizerNotReady,
    TransformError,
    Panic,
    Degraded,
    InterruptedOrPersisted,
    Shape,
    NoParser,
    ParserDeclined,
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct ReadKey {
    digest: [u8; 32],
    language: Language,
    // The same Language variant selects two grammars by path extension.
    tsx: bool,
}

/// One memo per session. Keep only measured counts and never cache a failure.
#[derive(Default)]
pub(super) struct ReadMemo(HashMap<ReadKey, (usize, usize)>);

#[cfg(test)]
impl ReadMemo {
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
}

type StructureResult = rskim_core::Result<(String, bool, Option<Vec<usize>>, bool)>;

pub(super) fn measure_read(
    path: &Path,
    partial: bool,
    result: &ScanResult<'_>,
    tokenizer_ready: bool,
    memo: &mut ReadMemo,
) -> Result<ViewTokens, MeasureDecline> {
    measure_read_with(
        path,
        partial,
        result,
        tokenizer_ready,
        memo,
        |text, language, path| {
            transform_with_line_map_for_path(
                text,
                language,
                path,
                &TransformConfig::with_mode(Mode::Structure),
            )
        },
    )
}

fn measure_read_with(
    path: &Path,
    partial: bool,
    result: &ScanResult<'_>,
    tokenizer_ready: bool,
    memo: &mut ReadMemo,
    transform: impl FnOnce(&str, Language, &Path) -> StructureResult + UnwindSafe,
) -> Result<ViewTokens, MeasureDecline> {
    let (text, language) = read_input(path, partial, result, tokenizer_ready)?;
    let key = ReadKey {
        digest: Sha256::digest(text.as_bytes()).into(),
        language,
        tsx: language == Language::TypeScript
            && path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tsx")),
    };
    if let Some(&(raw, served)) = memo.0.get(&key) {
        return Ok(ViewTokens {
            raw,
            served,
            marker: 0,
        });
    }
    let view = match panic::catch_unwind(|| transform(&text, language, path)) {
        Ok(Ok((view, _, _, false))) => view,
        Ok(Ok(_)) => return Err(MeasureDecline::Degraded),
        Ok(Err(_)) => return Err(MeasureDecline::TransformError),
        Err(_) => return Err(MeasureDecline::Panic),
    };
    let counts = view_tokens(&text, &view, "")?;
    if memo.0.len() < MAX_READ_MEMO_ENTRIES {
        memo.0.insert(key, (counts.raw, counts.served));
    }
    Ok(counts)
}

fn read_input(
    path: &Path,
    partial: bool,
    result: &ScanResult<'_>,
    tokenizer_ready: bool,
) -> Result<(String, Language), MeasureDecline> {
    if result.is_error {
        return Err(MeasureDecline::ErrorResult);
    }
    if partial {
        return Err(MeasureDecline::PartialRead);
    }
    if result.text.is_empty() {
        return Err(MeasureDecline::EmptyRead);
    }
    let text = strip_read_prefixes(&result.text).ok_or(MeasureDecline::UnknownReadPrefix)?;
    if text.is_empty() {
        return Err(MeasureDecline::EmptyRead);
    }
    check_size(&text)?;
    let language = Language::from_path(path).ok_or(MeasureDecline::NoLanguage)?;
    if !tokenizer_ready {
        return Err(MeasureDecline::TokenizerNotReady);
    }
    Ok((text, language))
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct BashMeasure {
    pub(super) outcome: Result<ViewTokens, MeasureDecline>,
    pub(super) stdout_not_separable: bool,
}

/// Use the same view and notice as the post-run hook without calling the hook.
#[must_use]
pub(super) fn measure_bash(command: Option<&str>, result: &ScanResult<'_>) -> BashMeasure {
    measure_bash_with(command, result, served_view)
}

fn measure_bash_with(
    command: Option<&str>,
    result: &ScanResult<'_>,
    view: impl FnOnce(&str, &str, &str) -> Result<ServedView, ViewDecline> + UnwindSafe,
) -> BashMeasure {
    let (stdout, stderr) = result
        .streams
        .as_ref()
        .map_or((result.text.as_ref(), ""), |(out, err)| {
            (out.as_ref(), err.as_ref())
        });
    let outcome = if result.interrupted || result.persisted {
        Err(MeasureDecline::InterruptedOrPersisted)
    } else {
        bash_tokens(command, stdout, stderr, view)
    };
    BashMeasure {
        outcome,
        stdout_not_separable: result.streams.is_none(),
    }
}

fn bash_tokens(
    command: Option<&str>,
    stdout: &str,
    stderr: &str,
    view: impl FnOnce(&str, &str, &str) -> Result<ServedView, ViewDecline> + UnwindSafe,
) -> Result<ViewTokens, MeasureDecline> {
    let command = command
        .filter(|cmd| cmd.len() <= MAX_COMMAND_BYTES)
        .ok_or(MeasureDecline::Shape)?;
    check_size(stdout)?;
    check_size(stderr)?;
    let ServedView { served, marker } = match panic::catch_unwind(|| view(command, stdout, stderr))
    {
        Ok(Ok(view)) => view,
        Ok(Err(ViewDecline::Shape)) => return Err(MeasureDecline::Shape),
        Ok(Err(ViewDecline::NoParser)) => return Err(MeasureDecline::NoParser),
        Ok(Err(ViewDecline::Tokenizer)) => return Err(MeasureDecline::TokenizerNotReady),
        Ok(Err(ViewDecline::Text | ViewDecline::View | ViewDecline::NoSaving)) => {
            return Err(MeasureDecline::ParserDeclined);
        }
        Err(_) => return Err(MeasureDecline::Panic),
    };
    view_tokens(stdout, &served, &marker)
}

#[must_use]
pub(super) fn measure_grep(text: &str, tokenizer_ready: bool) -> Option<usize> {
    count_stored_tokens(text, tokenizer_ready)
}

/// Count stored Bash or Grep text without a view. `None` leaves only the byte count.
#[must_use]
pub(super) fn count_stored_tokens(text: &str, tokenizer_ready: bool) -> Option<usize> {
    if !tokenizer_ready {
        return None;
    }
    count_bounded(text).ok()
}

fn check_size(text: &str) -> Result<(), MeasureDecline> {
    if text.len() > MAX_TRANSFORM_INPUT_BYTES {
        return Err(MeasureDecline::OverCap);
    }
    Ok(())
}

fn count_bounded(text: &str) -> Result<usize, MeasureDecline> {
    check_size(text)?;
    tokens::count_tokens(text).map_err(|_| MeasureDecline::TokenizerNotReady)
}

fn view_tokens(raw: &str, served: &str, marker: &str) -> Result<ViewTokens, MeasureDecline> {
    Ok(ViewTokens {
        raw: count_bounded(raw)?,
        served: count_bounded(served)?,
        marker: count_bounded(marker)?,
    })
}

type PanicHook = Box<dyn Fn(&PanicHookInfo<'_>) + Sync + Send + 'static>;

/// Suppress panic payloads during the pass. Install before the outer `catch_unwind`
/// and before workers start. Drop after the catch returns and all workers stop:
/// `set_hook` cannot run on an unwinding thread.
#[must_use]
pub(super) struct QuietPanicGuard(Option<PanicHook>);

impl QuietPanicGuard {
    pub(super) fn install() -> Self {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(|_| {}));
        Self(Some(previous))
    }
}

impl Drop for QuietPanicGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.0.take() {
            panic::set_hook(previous);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{output::POST_VIEW_MARKER_PREFIXES, tokens};

    #[test]
    fn head_rule_cases_give_the_right_label() {
        for (command, label, head) in [
            ("git diff example.rs", "git diff", Some("git")),
            ("VAR=value git log", "git log", Some("git")),
            ("MODE='one two three' git log", "git log", Some("git")),
            ("./tool=debug example", "(script)", None),
            ("command cargo test", "cargo test", Some("cargo")),
            ("git arbitrary-argument", "git", Some("git")),
            ("VAR=value", "(other)", None),
            ("out=$(git diff)", "(other)", None),
        ] {
            let item = label_command(command);
            assert_eq!((item.label.as_str(), item.head.as_deref()), (label, head));
        }
    }

    #[test]
    fn path_invoked_script_prints_as_script_and_long_head_as_other() {
        let long = "a".repeat(33);
        for (command, label) in [
            ("./x.sh a", "(script)"),
            ("/test/private-script a", "(script)"),
            ("./x.sh a && ./x.sh b", "(compound)"),
            (long.as_str(), "(other)"),
        ] {
            assert_eq!(label_command(command).label, label);
        }
    }

    #[test]
    fn tool_and_mcp_names_pass_the_safe_name_check() {
        for (name, label) in [
            ("Read", "Read"),
            ("bad\nname", "(other)"),
            ("mcp__server-1__tool", "mcp server-1"),
            ("mcp__server/path__tool", "mcp (other)"),
            ("mcp__server", "mcp (other)"),
            ("mcp____tool", "mcp (other)"),
        ] {
            assert_eq!(family_label(name), label);
        }
    }

    #[test]
    fn command_over_64_kib_is_other_and_not_classified() {
        let command = format!("grep {}", "a".repeat(64 * 1024));
        assert_eq!(
            label_command(&command),
            CommandLabel {
                label: "(other)".into(),
                head: None,
                status: CommandStatus::Unhandled,
                over_cap: true,
            }
        );
    }

    #[test]
    fn compound_command_is_labelled_compound() {
        for command in ["git diff a && git diff b", "ls; wc -l", "rg a | rg b"] {
            let item = label_command(command);
            assert_eq!(item.label, "(compound)");
            assert_eq!(item.head, None);
            assert_ne!(item.status, CommandStatus::RawByDesign);
        }
    }

    #[test]
    fn raw_by_design_keys_on_the_head_for_each_of_the_eight_tools() {
        for head in ["df", "du", "find", "grep", "ls", "ps", "rg", "wc"] {
            let item = label_command(&format!("VAR=example {head} --fixture"));
            assert_eq!(item.head.as_deref(), Some(head));
            assert_eq!(item.status, CommandStatus::RawByDesign);
        }
    }

    #[test]
    fn cat_of_a_code_file_is_raw_by_design() {
        for (command, status) in [
            ("cat src/main.rs", CommandStatus::RawByDesign),
            ("cat -n README.md src/main.rs", CommandStatus::RawByDesign),
            ("cat a.ts; cat b.ts", CommandStatus::RawByDesign),
            ("cat a.ts && git status", CommandStatus::Rewritable),
            ("cat types.d.ts", CommandStatus::Rewritable),
            ("cat \"types.d.ts\"", CommandStatus::Unhandled),
            ("cat notes.txt", CommandStatus::Unhandled),
            ("cat > a.ts", CommandStatus::Unhandled),
        ] {
            assert_eq!(label_command(command).status, status, "{command}");
        }
    }

    #[test]
    fn a_search_is_never_a_saving_and_does_not_hide_the_other_segments() {
        for (command, status) in [
            ("grep -rn x src", CommandStatus::RawByDesign),
            ("rg x", CommandStatus::RawByDesign),
            ("grep x a && rg y", CommandStatus::RawByDesign),
            ("rg x | cat", CommandStatus::RawByDesign),
            ("cargo test && grep x a", CommandStatus::Rewritable),
            ("rg x | head", CommandStatus::Unhandled),
        ] {
            assert_eq!(label_command(command).status, status, "{command}");
        }
    }

    #[test]
    fn served_by_skim_label_uses_only_known_names() {
        for (command, label) in [
            (
                "SKIM_REWRITTEN_FROM=cat skim example.rs --mode=pseudo",
                "cat",
            ),
            ("skim git diff example.rs", "git diff"),
            ("skim grep query", "grep"),
            ("skim notes.md", "(other)"),
            ("SKIM_REWRITTEN_FROM=fixture skim git diff", "(other)"),
            ("SKIM_REWRITTEN_FROM=.bad skim git diff", "(other)"),
        ] {
            let item = label_command(command);
            assert_eq!(item.label, label);
            assert_eq!(item.status, CommandStatus::ServedBySkim);
        }
    }

    #[test]
    fn already_compact_status_for_an_acknowledged_command() {
        assert_eq!(
            label_command("git worktree list").status,
            CommandStatus::AlreadyCompact
        );
        assert_eq!(label_command("git diff").status, CommandStatus::Rewritable);
    }

    fn result(text: &str) -> ScanResult<'_> {
        ScanResult {
            text: text.into(),
            is_error: false,
            streams: None,
            interrupted: false,
            persisted: false,
        }
    }

    fn prefixed(text: &str) -> String {
        text.split_inclusive('\n')
            .enumerate()
            .map(|(i, line)| format!("{}\t{line}", i + 1))
            .collect()
    }

    #[test]
    fn read_saving_equals_the_token_difference() {
        let path = Path::new("/missing/fixture.rs");
        let raw = format!(
            "fn example() {{\n{}}}\n",
            "    let value = [9, 8, 7, 6, 5, 4];\n".repeat(8)
        );
        let config = rskim_core::TransformConfig::with_mode(rskim_core::Mode::Structure);
        let (view, _, _, degraded) =
            rskim_core::transform_with_line_map_for_path(&raw, Language::Rust, path, &config)
                .unwrap();
        assert!(!degraded);
        let raw_tokens = tokens::count_tokens(&raw).unwrap();
        let view_tokens = tokens::count_tokens(&view).unwrap();
        let count = measure_read(
            path,
            false,
            &result(&prefixed(&raw)),
            true,
            &mut ReadMemo::default(),
        )
        .unwrap();
        assert_eq!(
            (count.raw, count.served, count.marker),
            (raw_tokens, view_tokens, 0)
        );
        assert_eq!(count.saving(), raw_tokens - view_tokens);
        assert!(count.saving() > 0);
        assert_ne!(count.saving(), raw_tokens * 7 / 10);
    }

    #[test]
    fn strict_strip_accepts_the_tab_and_arrow_forms() {
        let text = "4\t  first → part\n   5→\tsecond\n6\tthird";
        assert_eq!(
            strip_read_prefixes(text).as_deref(),
            Some("  first → part\n\tsecond\nthird")
        );
    }

    #[test]
    fn strict_strip_refuses_an_unprefixed_line_or_a_number_gap() {
        for text in [
            "1\tfoo\nbar",
            "  1→foo\n3\tbar",
            " 1\tfoo",
            "+1→foo",
            "1\tfoo\n",
            "18446744073709551615\tx\n0\ty",
        ] {
            if text == "1\tfoo\n" {
                assert_eq!(strip_read_prefixes(text).as_deref(), Some("foo\n"));
            } else {
                assert_eq!(strip_read_prefixes(text), None);
            }
        }
    }

    #[test]
    fn read_not_measured_cases_each_have_a_count() {
        use MeasureDecline::*;
        for (path, text, is_error, partial, ready, reason) in [
            ("a.txt", "", true, true, false, ErrorResult),
            ("a.txt", "", false, true, false, PartialRead),
            ("a.txt", "", false, false, false, EmptyRead),
            (
                "a.txt",
                "not numbered",
                false,
                false,
                false,
                UnknownReadPrefix,
            ),
            ("a.txt", "1\ttext", false, false, false, NoLanguage),
            ("a.rs", "1\ttext", false, false, false, TokenizerNotReady),
        ] {
            let result = ScanResult {
                is_error,
                ..result(text)
            };
            assert_eq!(
                measure_read(
                    Path::new(path),
                    partial,
                    &result,
                    ready,
                    &mut ReadMemo::default()
                ),
                Err(reason)
            );
        }
    }

    #[test]
    fn over_cap_read_is_not_token_counted() {
        let text = format!("1\t{}", "x".repeat(MAX_TRANSFORM_INPUT_BYTES + 1));
        let count = measure_read_with(
            Path::new("file.rs"),
            false,
            &result(&text),
            true,
            &mut ReadMemo::default(),
            |_, _, _| panic!("over-cap text must not reach the transform"),
        );
        assert_eq!(count, Err(MeasureDecline::OverCap));
    }

    #[test]
    fn degraded_markdown_read_is_not_measured() {
        let text = format!("1\t{}end", "> ".repeat(4096));
        let count = measure_read(
            Path::new("file.md"),
            false,
            &result(&text),
            true,
            &mut ReadMemo::default(),
        );
        assert_eq!(count, Err(MeasureDecline::Degraded));
    }

    fn cargo_stdout() -> String {
        let rows: String = (0..40)
            .map(|i| format!("test fixture::case_{i} ... ok\n"))
            .collect();
        format!(
            "running 40 tests\n{rows}\ntest result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
        )
    }

    #[test]
    fn bash_measure_uses_stdout_when_separable() {
        let stdout = cargo_stdout();
        let result = ScanResult {
            streams: Some((stdout.as_str().into(), "diagnostic".into())),
            ..result("not a test log")
        };
        let count = measure_bash(Some("cargo test"), &result);
        assert!(!count.stdout_not_separable);
        let count = count.outcome.unwrap();
        let view = served_view("cargo test", &stdout, "diagnostic").unwrap();
        let raw = tokens::count_tokens(&stdout).unwrap();
        let served = tokens::count_tokens(&view.served).unwrap();
        let marker = tokens::count_tokens(&view.marker).unwrap();
        assert_eq!(
            count,
            ViewTokens {
                raw,
                served,
                marker
            }
        );
        assert_eq!(count.saving(), raw - served - marker);
        assert!(count.saving() > 0 && marker > 0);
    }

    #[test]
    fn bash_measure_counts_stdout_not_separable() {
        let stdout = cargo_stdout();
        let count = measure_bash(Some("cargo test"), &result(&stdout));
        assert!(count.stdout_not_separable);
        assert_eq!(
            count.outcome.unwrap().raw,
            tokens::count_tokens(&stdout).unwrap()
        );
    }

    #[test]
    fn bash_buckets_shape_no_parser_and_parser_declined() {
        for (command, reason) in [
            ("cargo test > fixture.txt", MeasureDecline::Shape),
            ("echo fixture", MeasureDecline::NoParser),
            ("cargo test", MeasureDecline::ParserDeclined),
        ] {
            assert_eq!(
                measure_bash(Some(command), &result("\0")).outcome,
                Err(reason)
            );
        }
    }

    #[test]
    fn bash_measure_maps_each_view_decline() {
        for (decline, expected) in [
            (ViewDecline::Shape, MeasureDecline::Shape),
            (ViewDecline::NoParser, MeasureDecline::NoParser),
            (ViewDecline::Text, MeasureDecline::ParserDeclined),
            (ViewDecline::View, MeasureDecline::ParserDeclined),
            (ViewDecline::NoSaving, MeasureDecline::ParserDeclined),
        ] {
            let count = measure_bash_with(Some("cargo test"), &result("output"), |_, _, _| {
                Err(decline)
            });
            assert_eq!(count.outcome, Err(expected));
        }

        let count = measure_bash_with(Some("cargo test"), &result("output"), |cmd, out, err| {
            crate::cmd::rewrite::served_view_with_tokenizer(cmd, out, err, || false)
        });
        assert_eq!(count.outcome, Err(MeasureDecline::TokenizerNotReady));
    }

    #[test]
    fn bash_measure_counts_parser_declined_for_a_marker_result() {
        let stdout = cargo_stdout();
        let stderr = format!("{} fixture\n", POST_VIEW_MARKER_PREFIXES[0]);
        let result = ScanResult {
            streams: Some((stdout.as_str().into(), stderr.into())),
            ..result(&stdout)
        };
        let count = measure_bash(Some("cargo test"), &result);
        assert_eq!(count.outcome, Err(MeasureDecline::ParserDeclined));
        assert!(!count.stdout_not_separable);
    }

    #[test]
    fn bash_measure_counts_interrupted_or_persisted_results_as_not_measured() {
        for (interrupted, persisted) in [(true, false), (false, true)] {
            let result = ScanResult {
                interrupted,
                persisted,
                ..result("output")
            };
            let count = measure_bash_with(Some("cargo test"), &result, |_, _, _| {
                panic!("incomplete output must not reach the view")
            });
            assert_eq!(count.outcome, Err(MeasureDecline::InterruptedOrPersisted));
        }
    }

    #[test]
    fn grep_measures_tokens_only_within_the_cap() {
        let text = "one match with some context\n";
        assert_eq!(
            measure_grep(text, true),
            Some(tokens::count_tokens(text).unwrap())
        );
        assert_eq!(measure_grep(text, false), None);
        assert_eq!(
            measure_grep(&"x".repeat(MAX_TRANSFORM_INPUT_BYTES + 1), true),
            None
        );
    }

    const MARKER: &str = "fixture-content-not-for-report";

    #[test]
    fn measure_error_with_the_marker_becomes_a_count() {
        let count = measure_read_with(
            Path::new("file.rs"),
            false,
            &result("1\ttext"),
            true,
            &mut ReadMemo::default(),
            |_, _, _| Err(rskim_core::SkimError::UnsupportedLanguage(MARKER.into())),
        );
        assert_eq!(format!("{count:?}"), "Err(TransformError)");
    }

    fn panic_child(guarded: bool, case: &str) -> anyhow::Result<()> {
        const CHILD: &str = "SKIM_TEST_DISCOVER_PANIC_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let _guard = guarded.then(QuietPanicGuard::install);
            let count = measure_read_with(
                Path::new("file.rs"),
                false,
                &result("1\ttext"),
                true,
                &mut ReadMemo::default(),
                |_, _, _| panic!("{MARKER}"),
            );
            assert_eq!(count, Err(MeasureDecline::Panic));
            return Ok(());
        }
        let sandbox = tempfile::tempdir()?;
        let (_, module) = module_path!().split_once("::").unwrap();
        let output = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", &format!("{module}::{case}"), "--nocapture"])
            .env(CHILD, "1")
            .env("SKIM_CACHE_DIR", sandbox.path())
            .output()?;
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed")
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stderr).contains(MARKER),
            !guarded
        );
        if guarded {
            assert!(output.stderr.is_empty());
        }
        assert!(!sandbox.path().join("hook.log").exists());
        Ok(())
    }

    #[test]
    fn panic_in_the_guard_is_quiet_in_a_child_process() -> anyhow::Result<()> {
        panic_child(true, "panic_in_the_guard_is_quiet_in_a_child_process")
    }

    #[test]
    fn unguarded_panic_shows_the_marker_in_a_child_process() -> anyhow::Result<()> {
        panic_child(false, "unguarded_panic_shows_the_marker_in_a_child_process")
    }
}
