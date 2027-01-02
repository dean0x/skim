//! The output of `skim search`: the text views, the `-l` and `-c` forms, and
//! the JSON envelope.
//!
//! Every function here turns a finished [`ScanOutput`] into strings. Nothing
//! reads a file or writes to a stream, so the caller owns the exit code, the
//! broken-pipe rule and the buffering.
//!
//! # Views
//!
//! - The **labelled view** (one pattern): the `def` lines, a clash note, then
//!   one section per role in tier order, an `other:` line for the roles the
//!   default view only counts, notes, and the `total:` line.
//! - The **word view** (several plain words): a `files:` line, then per file
//!   the word counts, the pointers to its definitions and the best matched lines.
//!
//! # Escapes
//!
//! Text output never prints a control byte or a bidirectional format control
//! (U+202A to U+202E, U+2066 to U+2069) from a file name or a line. A path with
//! one of them is C-quoted (`"a\nb"`; a C1 control or a format control prints as
//! the octal escapes of its UTF-8 bytes, `"\302\233"`); so is a path that
//! starts with a quote, because it would otherwise look like the quoted form of
//! another path; a path that is not UTF-8 is quoted with octal escapes for
//! every byte above `0x7F`, as git does with `core.quotePath`. In line text,
//! C0 controls except TAB and DEL print as `\xHH`, and C1 controls and format
//! controls print as `\u{HH}`, so a hit cannot move the cursor, rewrite the
//! screen or reorder the text around it. Letters of a right-to-left script
//! print as they are. The JSON output keeps the serde escapes and marks a path
//! that is not UTF-8 with `"path_lossy": true`.
//!
//! # Bounds
//!
//! A bound that hides lines prints a note with exact counts: the stored-line
//! cap, the definition caps, the context cap, the files the parse budget left
//! unlabelled, and the files a `--limit` page leaves out. The scan records
//! which cap cut lines ([`CapsHit`]); the notes name the caps from that record
//! and never infer a cause from the totals.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::RangeInclusive;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::args::MAX_LIMIT;
use super::rank::{
    FALLBACK_MIN_FILES, FilePrior, LabelledInput, Ranked, RankedList, WORD_VIEW_BEST_LINES,
    WORD_VIEW_DEFAULT_LIMIT, WordInput, files_with_all_words, merge_word_lists, rank_counted_view,
    rank_labelled, rank_word_view,
};
use super::roles::{BestDeclaration, CalledName, Role, Unlabelled, WordDeclaration, shown_places};
use super::scan::{
    COUNTED_PARSE_BYTES, COUNTED_PARSE_FILES, CapsHit, DefBody, DefText, DefinitionSite, FileScan,
    Limits, Record, ScanOutput, best_word_lines,
};
use super::universe::LeftOut;
use crate::output::{elision_marker_with_remedy, escape_text, quote_path, shown_text};

/// A section above this many lines prints line numbers only, unless `--full`
/// or `-C` is given.
pub(super) const COMPACT_GROUP_LINES: usize = 30;

/// The remedy clause of the stderr marker for lines the stored-line cap or the
/// definition cap over all files left out: `-c` and `-l` still reach every file.
const FILES_REMEDY: &str = "use -c or -l for every file";

/// The remedy clause of the stderr marker for definitions the per-file cap left
/// out: `-c` and `-l` list no line, and a narrower pattern keeps the same
/// definitions of the same file, so the way to see them is to read the file.
const FILE_DEFS_REMEDY: &str = "read the file with skim FILE --mode=signatures";

/// The last remedy clause of every cap marker.
const NARROW_REMEDY: &str = "or narrow the pattern";

/// The remedy of the stderr marker for context lines the context cap left out.
const CONTEXT_REMEDY: &str = "use a smaller -C, or narrow the pattern";

/// Macro names the notice about macro blocks gives. The number of names comes
/// from the files, so the notice counts the rest.
const MAX_MACROS_SHOWN: usize = 10;

/// Sections of the default labelled view, in output order.
const DEFAULT_SECTIONS: [Role; 3] = [Role::Call, Role::Ref, Role::Unlabelled];

/// Sections of the `--all` labelled view, in output order.
const ALL_SECTIONS: [Role; 8] = [
    Role::Call,
    Role::Ref,
    Role::Unlabelled,
    Role::Import,
    Role::StringLit,
    Role::Comment,
    Role::Text,
    Role::Partial,
];

/// Characters of a query that make it a regex when `-E` is given.
const REGEX_META: &str = ".*+?[](){}|^$\\";

// ============================================================================
// Inputs
// ============================================================================

/// How the query text is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MatchMode {
    /// The pattern is a literal string.
    Literal,
    /// A literal that must not sit inside a longer identifier (`-w`).
    Word,
    /// A regular expression (`-E`).
    Regex,
    /// Several plain words: the word view.
    Words,
}

impl MatchMode {
    /// The name in the JSON `match_mode` field.
    pub(super) fn key(self) -> &'static str {
        match self {
            MatchMode::Literal => "literal",
            MatchMode::Word => "word",
            MatchMode::Regex => "regex",
            MatchMode::Words => "words",
        }
    }
}

/// The query as the user gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct QueryInfo {
    /// The pattern, or the whole phrase of a word query.
    pub(super) text: String,
    /// The words of a word query, in order; empty for a pattern.
    pub(super) words: Vec<String>,
    pub(super) mode: MatchMode,
    pub(super) ignore_case: bool,
}

/// Which of the two views a query gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    Labelled,
    Words,
}

impl View {
    fn key(self) -> &'static str {
        match self {
            View::Labelled => "labelled",
            View::Words => "words",
        }
    }
}

impl QueryInfo {
    fn view(&self) -> View {
        if self.mode == MatchMode::Words {
            View::Words
        } else {
            View::Labelled
        }
    }

    /// The typed words that the word rule does not count, escaped and joined,
    /// or `None`. Each shows one time by ASCII case, as first typed. A word
    /// query under another rule counts each word, so it has none.
    fn ignored_list(&self) -> Option<String> {
        if self.view() != View::Words {
            return None;
        }
        let ignored: Vec<_> = self.ignored_words().into_iter().map(escape_text).collect();
        (!ignored.is_empty()).then(|| ignored.join(", "))
    }

    fn ignored_words(&self) -> Vec<&str> {
        let mut ignored: Vec<&str> = Vec::new();
        for typed in self.text.split_ascii_whitespace() {
            let known = self
                .words
                .iter()
                .map(String::as_str)
                .chain(ignored.iter().copied())
                .any(|word| word.eq_ignore_ascii_case(typed));
            if !known {
                ignored.push(typed);
            }
        }
        ignored
    }
}

/// What the flags ask of the layout.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Layout {
    /// `--all`: list every section, with no `other:` line.
    pub(super) all: bool,
    /// `--full`: print the text of every line, whatever the group size.
    pub(super) full: bool,
    /// `-C N`: context lines around each listed line. It implies `--full`.
    pub(super) context: usize,
    /// `--limit N`.
    pub(super) limit: Option<usize>,
    /// `--offset N`.
    pub(super) offset: usize,
    /// `--def`: include the body only for one known definition.
    pub(super) def: bool,
    /// The bounds the scan ran with, for the notes that name them.
    pub(super) limits: Limits,
}

/// Everything the renderer needs.
pub(super) struct Report<'a> {
    pub(super) query: &'a QueryInfo,
    pub(super) scan: &'a ScanOutput,
    pub(super) layout: Layout,
    pub(super) duration_ms: u64,
}

/// The output form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    /// The labelled view or the word view.
    Text,
    /// One JSON object on one line.
    Json,
    /// `-l`: the paths, one per line. For a list of words, the files that hold
    /// all the words.
    FilesWithMatches,
    /// `-c`: `path:count`, one per line.
    Counts,
}

/// The rendered streams. Each stderr entry is one whole line, without the
/// newline.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Rendered {
    pub(super) stdout: String,
    pub(super) stderr: Vec<String>,
}

impl Rendered {
    pub(super) fn prepend_cut_line_notice(&mut self, has_cut_line: bool) {
        if has_cut_line {
            self.stderr.insert(
                0,
                format!("skim search: {}", crate::output::CUT_LINE_NOTICE),
            );
        }
    }

    /// Keep this note before stdout and outside the token budget.
    pub(super) fn prepend_markdown_sections_notice(&mut self, note: Option<String>) {
        if let Some(note) = note {
            self.stderr.insert(0, format!("skim search: {note}"));
        }
    }
}

/// Render `report` in `format`. A query with no match prints nothing on stdout
/// in the text forms, a JSON envelope with `total_lines: 0` in JSON, and one
/// line on stderr in all forms.
pub(super) fn render(report: &Report<'_>, format: Format) -> Rendered {
    let request = report.layout.def.then(|| definition_answer(report.scan));
    let answer = request.as_ref().and_then(|result| result.as_ref().ok());
    let no_match = report.scan.total_lines() == 0;
    let mut rendered = match (format, no_match) {
        (Format::Json, _) => Rendered {
            stdout: json_line(report, answer),
            stderr: Vec::new(),
        },
        (_, true) => Rendered::default(),
        (Format::Text, false) => render_text(report, answer),
        (Format::FilesWithMatches, false) => files_with_matches(report),
        (Format::Counts, false) => counts(report),
    };
    if no_match {
        rendered
            .stderr
            .push(no_match_line(report.query, report.scan));
    }
    match request {
        Some(Err(reason)) => rendered.stderr.push(format!(
            "skim search: --def prints no definition text: {reason}"
        )),
        Some(Ok(answer)) if format == Format::Text && answer.body.text_view.lines_escaped > 0 => {
            rendered.stderr.push(format!(
                "skim search: --def escaped {}; use --json for exact text",
                plural(
                    answer.body.text_view.lines_escaped as u64,
                    "definition line"
                )
            ));
        }
        _ => {}
    }
    rendered
}

/// The JSON object of an error, on one line.
pub(super) fn json_error(message: &str) -> String {
    json!({ "error": message }).to_string()
}

/// The stderr line of a query with no match.
pub(super) fn no_match_line(query: &QueryInfo, scan: &ScanOutput) -> String {
    let ignored = query
        .ignored_list()
        .map_or_else(String::new, |list| format!("; ignored: {list}"));
    let mut line = format!(
        "skim search: no match for {:?} ({} files searched, {} left out{ignored})",
        query.text,
        scan.searched_files,
        scan.left_out.total()
    );
    if query.mode != MatchMode::Regex && query.text.chars().any(|c| REGEX_META.contains(c)) {
        line.push_str("; the pattern is a literal, use -E for a regex");
    }
    line
}

// ============================================================================
// Wording
// ============================================================================

/// `1 file`, `2 files`.
fn plural(n: u64, one: &str) -> String {
    if n == 1 {
        format!("{n} {one}")
    } else {
        format!("{n} {one}s")
    }
}

/// `2 lines in 2 files`.
fn lines_in_files(lines: u64, files: u64) -> String {
    format!("{} in {}", plural(lines, "line"), plural(files, "file"))
}

/// `364 files searched, 0 left out (3 binary, 1 not_utf8)`.
fn searched_clause(scan: &ScanOutput) -> String {
    let left_out = scan.left_out.total();
    let mut clause = format!(
        "{} files searched, {left_out} left out",
        scan.searched_files
    );
    if left_out > 0 {
        let parts: Vec<String> = scan
            .left_out
            .iter()
            .filter(|(_, n)| *n > 0)
            .map(|(reason, n)| format!("{n} {}", reason.key()))
            .collect();
        clause.push_str(&format!(" ({})", parts.join(", ")));
    }
    clause
}

/// `32 MiB` for a whole number of MiB, bytes otherwise.
fn bytes_label(bytes: usize) -> String {
    const MIB: usize = 1024 * 1024;
    if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else {
        format!("{bytes} bytes")
    }
}

fn parse_budget_label(files: usize, bytes: usize) -> String {
    format!(
        "parse budget: {} or {}",
        plural(files as u64, "file"),
        bytes_label(bytes)
    )
}

/// Why matched files have no labels, for the note.
fn unlabelled_reason(reason: Unlabelled, limits: &Limits) -> String {
    match reason {
        Unlabelled::Budget => parse_budget_label(limits.parse_files, limits.parse_bytes),
        Unlabelled::CountedBudget => parse_budget_label(COUNTED_PARSE_FILES, COUNTED_PARSE_BYTES),
        Unlabelled::ParseCap => format!(
            "above the per-file parse cap of {}",
            bytes_label(limits.per_file_parse_cap)
        ),
        Unlabelled::ParseFailed => "the parser failed".to_owned(),
        Unlabelled::Changed => "changed during the search".to_owned(),
        Unlabelled::WalkCap => "declaration walk cap".to_owned(),
    }
}

/// The reasons as the note names them. With `--tokens` the note uses the budget
/// of the answer, so files past the parse budget and files past the reserve
/// share one entry, under the budget. JSON keeps the reason of each file.
fn note_reasons(by_reason: &BTreeMap<Unlabelled, u64>) -> Vec<(Unlabelled, u64)> {
    let mut reasons = by_reason.clone();
    if reasons.contains_key(&Unlabelled::Budget)
        && let Some(reserve) = reasons.remove(&Unlabelled::CountedBudget)
    {
        *reasons.entry(Unlabelled::Budget).or_insert(0) += reserve;
    }
    reasons.into_iter().collect()
}

// ============================================================================
// Paging and notes
// ============================================================================

/// `--limit` and `--offset` over a list of files in rank order.
#[derive(Debug, Clone, Copy)]
struct Page {
    offset: usize,
    limit: Option<usize>,
}

impl Page {
    fn of(layout: &Layout, view: View) -> Self {
        Page {
            offset: layout.offset,
            limit: match (layout.limit, view) {
                (Some(limit), _) => Some(limit),
                (None, View::Words) => Some(WORD_VIEW_DEFAULT_LIMIT),
                (None, View::Labelled) => None,
            },
        }
    }

    /// The items of the page, and how many items follow it.
    fn take<'a, T>(&self, items: &'a [T]) -> (&'a [T], usize) {
        let start = self.offset.min(items.len());
        let end = self.limit.map_or(items.len(), |limit| {
            start.saturating_add(limit).min(items.len())
        });
        (&items[start..end], items.len() - end)
    }
}

/// Lines a view wanted to list and could not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Shortfall {
    /// Lines the view lists when nothing is cut.
    wanted: u64,
    /// Lines it wanted and has no text for.
    lines: u64,
    /// Files that lack at least one such line.
    files: u64,
}

impl Shortfall {
    fn add(&mut self, wanted: u64, shown: u64) {
        self.wanted += wanted;
        if wanted > shown {
            self.lines += wanted - shown;
            self.files += 1;
        }
    }
}

/// The matched files that hold the line records of `roles`, summed.
fn labelled_shortfall(files: &[FileScan], roles: &[Role]) -> Shortfall {
    let mut shortfall = Shortfall::default();
    for file in files {
        let wanted: u64 = roles.iter().map(|r| u64::from(file.roles.get(*r))).sum();
        let shown = file
            .defs
            .iter()
            .chain(&file.records)
            .filter(|r| roles.contains(&r.role))
            .count();
        shortfall.add(wanted, shown as u64);
    }
    shortfall
}

/// The caps that cut stored lines, from the record the scan made where each
/// cut happened: each as the name and the value the notes show.
fn caps_reached(caps: &CapsHit, limits: &Limits) -> Vec<(&'static str, usize)> {
    let mut reached = Vec::new();
    if caps.stored_lines {
        reached.push(("stored-line cap", limits.max_stored_lines));
    }
    if caps.file_defs {
        reached.push(("per-file definition cap", limits.max_def_sites_per_file));
    }
    if caps.all_defs {
        reached.push(("definition cap", limits.max_def_sites));
    }
    reached
}

/// The remedy of the stderr marker for the stored lines the caps left out: one
/// clause for each way out that the reached caps leave open.
fn cap_remedy(caps: &CapsHit) -> String {
    let mut clauses = Vec::new();
    if caps.stored_lines || caps.all_defs {
        clauses.push(FILES_REMEDY);
    }
    if caps.file_defs {
        clauses.push(FILE_DEFS_REMEDY);
    }
    clauses.push(NARROW_REMEDY);
    clauses.join(", ")
}

/// The first printed match group for each file whose Markdown sections are
/// not shown. Unbudgeted text and JSON put all visible matches in group zero.
#[derive(Default)]
struct PrintedMarkdown<'a>(BTreeMap<&'a Path, usize>);

impl<'a> PrintedMarkdown<'a> {
    fn record(&mut self, file: &'a FileScan, group: usize) {
        if file.markdown_sections_not_shown {
            self.0.entry(&file.path).or_insert(group);
        }
    }

    fn notice(&self, prefix: usize) -> Option<String> {
        markdown_sections_notice(
            self.0
                .iter()
                .filter_map(|(&path, &group)| (group < prefix).then_some(path)),
        )
    }
}

fn markdown_sections_notice<'a>(files: impl Iterator<Item = &'a Path>) -> Option<String> {
    let count = files.count();
    let (subject, outcome) = match count {
        0 => return None,
        1 => ("file has", "its sections are not shown"),
        _ => ("files have", "their sections are not shown"),
    };
    Some(format!(
        "{count} Markdown {subject} too many headings or headings that share a line; {outcome}"
    ))
}

/// Notes that can share the text result's budget, without the `note: ` prefix.
fn notices(
    report: &Report<'_>,
    shortfall: Shortfall,
    word_page: Option<(&[Ranked], &CalledDefinitions<'_>)>,
) -> Vec<String> {
    let scan = report.scan;
    let limits = &report.layout.limits;
    let called = word_page.map(|(_, called)| called);
    let mut notes = Vec::new();
    if let Some(called) = called.filter(|c| c.hidden > 0) {
        notes.push(format!(
            "not listed: {} more called definitions (display cap {}; narrow the pattern to see others)",
            called.hidden, limits.max_called_shown
        ));
    }

    let unlabelled = scan.parse.unlabelled_files;
    if unlabelled > 0 {
        let reasons = note_reasons(&scan.parse.by_reason);
        let detail = match reasons.as_slice() {
            [(reason, _)] => unlabelled_reason(*reason, limits),
            many => many
                .iter()
                .map(|(r, n)| format!("{n} {}", unlabelled_reason(*r, limits)))
                .collect::<Vec<_>>()
                .join(", "),
        };
        let verb = if unlabelled == 1 {
            "file has"
        } else {
            "files have"
        };
        let outcome = if let Some((page, _)) = word_page {
            let listed = page
                .iter()
                .filter(|r| scan.files[r.index].unlabelled.is_some())
                .count();
            let verb = if listed == 1 {
                "file shows"
            } else {
                "files show"
            };
            format!("{listed} listed {verb} no definition or section name")
        } else {
            "their lines are under \"unlabelled\"".to_owned()
        };
        notes.push(format!(
            "{unlabelled} matched {verb} no labels ({detail}); {outcome}"
        ));
    }

    if shortfall.lines > 0 {
        let verb = if shortfall.lines == 1 { "is" } else { "are" };
        let caps = caps_reached(&scan.caps, limits);
        let cause = if caps.is_empty() {
            String::new()
        } else {
            let named: Vec<String> = caps
                .iter()
                .map(|(name, value)| format!("{name} {value}"))
                .collect();
            format!(" ({})", named.join(", "))
        };
        notes.push(format!(
            "{} {verb} counted, not listed{cause}",
            lines_in_files(shortfall.lines, shortfall.files)
        ));
    }

    if scan.context_hidden > 0 {
        notes.push(format!(
            "{} are not shown (context cap {})",
            plural(scan.context_hidden, "context line"),
            limits.max_context_lines
        ));
    }
    if let Some(called) = called {
        name_link_notices(report, called, &mut notes);
    }
    notes
}

/// Name-link cuts use only the scan's counters and cap flags. They do not
/// describe lost matching lines. Both output forms use these same notes.
fn name_link_notices(report: &Report<'_>, called: &CalledDefinitions<'_>, notes: &mut Vec<String>) {
    let scan = report.scan;
    let limits = &report.layout.limits;
    if scan.caps.called_names {
        let dropped: u64 = scan.files.iter().map(|f| f.links.called_dropped).sum();
        notes.push(format!(
            "{dropped} called names are not stored (per-file called-name cap {}); \
             narrow the pattern or read the source files with skim FILE --mode=full",
            limits.max_called_names_per_file
        ));
    }
    if scan.caps.file_word_defs || scan.caps.all_word_defs {
        let dropped: u64 = scan.files.iter().map(|f| f.links.defs_dropped).sum();
        let mut causes = Vec::new();
        if scan.caps.file_word_defs {
            causes.push(format!(
                "per-file word-definition cap {}",
                limits.max_word_defs_per_file
            ));
        }
        if scan.caps.all_word_defs {
            causes.push(format!("word-definition cap {}", limits.max_word_defs));
        }
        notes.push(format!(
            "{dropped} callable definitions are not stored ({}); \
             narrow the pattern or read the files with skim FILE --mode=signatures",
            causes.join(", ")
        ));
    }
    if scan.caps.name_bytes {
        let dropped: u64 = scan.files.iter().map(|f| f.links.long_names).sum();
        notes.push(format!(
            "{dropped} names exceed {} bytes: call names with a query word, and declaration \
             names and headings with or without one. Read the files with skim FILE --mode=full.",
            limits.max_name_bytes
        ));
    }
    if called.unmatched > 0 && scan.parse.unlabelled_files > 0 {
        let definition = if scan.caps.file_word_defs || scan.caps.all_word_defs {
            "stored definition"
        } else {
            "definition"
        };
        let names = if called.unmatched == 1 {
            "name has"
        } else {
            "names have"
        };
        let verb = if scan.parse.unlabelled_files == 1 {
            "file has"
        } else {
            "files have"
        };
        let budgets = [Unlabelled::Budget, Unlabelled::CountedBudget];
        let remedy = if budgets
            .iter()
            .any(|reason| scan.parse.by_reason.contains_key(reason))
        {
            "; narrow the pattern to label more files"
        } else {
            ""
        };
        notes.push(format!(
            "{} called {names} no {definition} in the parsed files; \
             {} matched {verb} no labels{remedy}",
            called.unmatched, scan.parse.unlabelled_files
        ));
    }
}

/// The stderr marker for the lines the stored-line cap and the definition caps
/// left out, if they left any out.
fn cap_marker(report: &Report<'_>, shortfall: Shortfall) -> Option<String> {
    let caps = &report.scan.caps;
    if shortfall.lines == 0 || caps_reached(caps, &report.layout.limits).is_empty() {
        return None;
    }
    let wanted = usize::try_from(shortfall.wanted).unwrap_or(usize::MAX);
    let left = usize::try_from(shortfall.lines).unwrap_or(usize::MAX);
    elision_marker_with_remedy(
        wanted.saturating_sub(left),
        wanted,
        "lines",
        &cap_remedy(caps),
    )
}

/// The stderr marker for the context lines the context cap left out, if it
/// left any out. Its counts are exact: the lines shown and the lines wanted.
fn context_marker(scan: &ScanOutput) -> Option<String> {
    let shown: u64 = scan.files.iter().map(|f| f.context.len() as u64).sum();
    let wanted = shown.saturating_add(scan.context_hidden);
    elision_marker_with_remedy(
        usize::try_from(shown).unwrap_or(usize::MAX),
        usize::try_from(wanted).unwrap_or(usize::MAX),
        "context lines",
        CONTEXT_REMEDY,
    )
}

/// The stderr markers of a text result, one line each.
fn markers(report: &Report<'_>, shortfall: Shortfall) -> Vec<String> {
    cap_marker(report, shortfall)
        .into_iter()
        .chain(context_marker(report.scan))
        .collect()
}

/// One intact block of the usual view. Ranges identify the matching records,
/// not the number of display lines (a packed call line can hold many records).
struct Group {
    end: usize,
    /// Empty for a summary line, such as a heading, `other:` or a note.
    ranges: Vec<RangeInclusive<u32>>,
    word_file: bool,
}

#[derive(Default)]
struct Groups {
    items: Vec<Group>,
    /// The group of the `files:` line, and what it needs to print again.
    word_head: Option<(usize, WordHeading)>,
    /// The group of the note above it.
    word_fallback: Option<usize>,
    /// The files that the line below it counts, and the group of that line. The
    /// uncut view has no such line if it lists each file with all the words.
    word_unlisted: Option<(Option<usize>, UnlistedFull)>,
}

/// Unbudgeted text uses the same writer without the group index.
#[derive(Default)]
struct Text<'a> {
    text: String,
    groups: Option<Groups>,
    markdown: PrintedMarkdown<'a>,
    first_cut_group: Option<usize>,
}

impl<'a> Text<'a> {
    fn push_line(&mut self, line: &str) {
        self.text.push_str(line);
        self.text.push('\n');
    }

    fn line(&mut self, line: &str) {
        self.push_line(line);
        self.end_group(false, std::iter::empty());
    }

    fn record_cut(&mut self, truncated_bytes: u32) {
        if truncated_bytes > 0 && self.first_cut_group.is_none() {
            self.first_cut_group =
                Some(self.groups.as_ref().map_or(0, |groups| groups.items.len()));
        }
    }

    fn record_match(&mut self, file: &'a FileScan) {
        let group = self.groups.as_ref().map_or(0, |groups| groups.items.len());
        self.markdown.record(file, group);
    }

    fn match_line(
        &mut self,
        file: &'a FileScan,
        line: &str,
        ranges: impl IntoIterator<Item = RangeInclusive<u32>>,
    ) {
        self.record_match(file);
        self.push_line(line);
        self.end_group(false, ranges);
    }

    fn end_group(
        &mut self,
        word_file: bool,
        ranges: impl IntoIterator<Item = RangeInclusive<u32>>,
    ) {
        if let Some(groups) = &mut self.groups {
            groups.items.push(Group {
                end: self.text.len(),
                ranges: ranges.into_iter().collect(),
                word_file,
            });
        }
    }

    fn word_fallback(&mut self, heading: &WordHeading) {
        if let Some(groups) = &mut self.groups {
            groups.word_fallback = Some(groups.items.len());
        }
        self.line(&heading.fallback_note(usize::MAX));
    }

    fn word_head(&mut self, heading: WordHeading, listed: usize) {
        let line = heading.line(listed);
        if let Some(groups) = &mut self.groups {
            groups.word_head = Some((groups.items.len(), heading));
        }
        self.line(&line);
    }

    fn word_unlisted(&mut self, unlisted: UnlistedFull) {
        let note = unlisted.note(unlisted.page.len());
        if let Some(groups) = &mut self.groups {
            let group = note.is_some().then_some(groups.items.len());
            groups.word_unlisted = Some((group, unlisted));
        }
        if let Some(note) = note {
            self.line(&note);
        }
    }
}

/// Access to the usual view in print order, without the fixed total line.
pub(super) struct UsualView<'a> {
    text: String,
    groups: Groups,
    markdown: PrintedMarkdown<'a>,
    first_cut_group: Option<usize>,
    pub(super) stderr: Vec<String>,
}

impl UsualView<'_> {
    pub(super) fn len(&self) -> usize {
        self.groups.items.len()
    }

    #[cfg(test)]
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn parts(&self) -> impl Iterator<Item = &str> {
        let mut start = 0;
        self.groups.items.iter().map(move |group| {
            let text = &self.text[start..group.end];
            start = group.end;
            text
        })
    }

    pub(super) fn records(&self, prefix: usize) -> usize {
        self.groups.items[..prefix]
            .iter()
            .map(|g| g.ranges.len())
            .sum()
    }

    /// The summary lines that a cut to `prefix` groups drops. `None` for no cut.
    pub(super) fn summary_lines_cut(&self, prefix: usize) -> Option<usize> {
        let dropped = &self.groups.items[prefix..];
        (!dropped.is_empty()).then(|| dropped.iter().filter(|g| g.ranges.is_empty()).count())
    }

    pub(super) fn prefix_has_cut_line(&self, prefix: usize) -> bool {
        self.first_cut_group.is_some_and(|group| group < prefix)
    }

    pub(super) fn write_prefix(&self, out: &mut String, prefix: usize) -> Option<String> {
        if prefix == self.len() {
            out.push_str(&self.text);
        } else {
            self.write_cut_prefix(out, prefix);
        }
        self.markdown.notice(prefix)
    }

    fn write_cut_prefix(&self, out: &mut String, prefix: usize) {
        let listed = self.groups.items[..prefix]
            .iter()
            .filter(|g| g.word_file)
            .count();
        let head = self.groups.word_head.as_ref();
        let unlisted = self.groups.word_unlisted.as_ref();
        for (index, part) in self.parts().take(prefix).enumerate() {
            if let Some((at, heading)) = head
                && *at == index
            {
                out.push_str(&heading.line(listed));
                out.push('\n');
                // The uncut view has no line to correct. With no file listed,
                // the count of the line above is the count of this one.
                if listed > 0
                    && let Some((None, unlisted)) = unlisted
                    && let Some(note) = unlisted.note(listed)
                {
                    out.push_str(&note);
                    out.push('\n');
                }
            } else if let Some((_, heading)) = head
                && self.groups.word_fallback == Some(index)
            {
                out.push_str(&heading.fallback_note(listed));
                out.push('\n');
            } else if let Some((Some(at), unlisted)) = unlisted
                && *at == index
                && let Some(note) = unlisted.note(listed)
            {
                out.push_str(&note);
                out.push('\n');
            } else {
                out.push_str(part);
            }
        }
    }
}

/// Body coverage is a source range, not a property of the rendered text.
fn in_body(sites: &[&DefinitionSite], file: &FileScan, line: u32) -> bool {
    sites
        .iter()
        .any(|site| site.path == file.path && (site.first_line..=site.last_line).contains(&line))
}

// ============================================================================
// Ranking
// ============================================================================

fn word_inputs(files: &[FileScan]) -> Vec<WordInput<'_>> {
    files.iter().map(FileScan::word_input).collect()
}

/// Every matched file in rank order for the view of the query, with the place of
/// each in the list of today, and how many places of that list are of the exact
/// group. Without the counted word rule the whole list is of today.
fn ranked_files(report: &Report<'_>) -> (RankedList, usize) {
    let files = &report.scan.files;
    let ranked = match report.query.view() {
        View::Labelled => {
            let inputs: Vec<LabelledInput<'_>> = files
                .iter()
                .map(|f| LabelledInput {
                    path: &f.path,
                    prior: f.prior,
                    lines: f.lines,
                    best: f.roles.best().unwrap_or(Role::Unlabelled),
                })
                .collect();
            rank_labelled(&inputs)
        }
        View::Words if report.scan.counted_words => {
            let exact = files
                .iter()
                .chain(&report.scan.link_only)
                .enumerate()
                .filter_map(|(index, file)| {
                    Some((index, file.exact.as_ref()?.input(&file.path, file.prior)))
                });
            let inputs = word_inputs(files);
            let (today, exact_places) = rank_counted_view(exact, &inputs);
            let mut marked: Vec<(usize, usize)> = files
                .iter()
                .enumerate()
                .filter_map(|(index, file)| Some((file.new_place?, index)))
                .collect();
            marked.sort_unstable();
            let new_order: Vec<usize> = marked.into_iter().map(|(_, index)| index).collect();
            let list = merge_word_lists(&today, &new_order, |i| inputs[i].may_be_added());
            return (list, exact_places);
        }
        View::Words => rank_word_view(&word_inputs(files)),
    };
    let all = ranked.len();
    (RankedList::of_today(ranked), all)
}

/// How many files hold all the words of a word query.
fn all_words_count(report: &Report<'_>) -> usize {
    files_with_all_words(&word_inputs(&report.scan.files), report.query.words.len())
}

/// The files a view pages through: for a word query that is the files holding
/// all the words, or every matched file when fewer than
/// [`FALLBACK_MIN_FILES`] hold them all. Under the counted word rule it is the
/// whole list, which [`ranked_files`] already made.
fn candidates<'r>(report: &Report<'_>, ranked: &'r [Ranked]) -> &'r [Ranked] {
    match report.query.view() {
        View::Labelled => ranked,
        View::Words if report.scan.counted_words => ranked,
        View::Words => {
            let all = all_words_count(report);
            if all >= FALLBACK_MIN_FILES {
                &ranked[..all.min(ranked.len())]
            } else {
                ranked
            }
        }
    }
}

/// A file of a word query holds all the words.
fn holds_all_words(report: &Report<'_>, file: &Ranked) -> bool {
    report.scan.files[file.index].word_input().words_matched() == report.query.words.len()
}

/// The flag that reaches the full files at the positions `first` to `last` of
/// the list, for a page at `offset`, and whether its page holds all of them.
/// `--limit` accepts at most [`MAX_LIMIT`]; a larger value is a usage error, so
/// past it only `--offset` helps.
fn full_files_flag(offset: usize, first: usize, last: usize) -> (String, bool) {
    let limit = last - offset + 1;
    if limit <= MAX_LIMIT {
        (format!("--limit {limit}"), true)
    } else {
        (format!("--offset {first}"), false)
    }
}

/// [`full_files_flag`] and what it does, for a note with no other cause.
fn full_files_remedy(offset: usize, first: usize, last: usize) -> String {
    let (flag, all) = full_files_flag(offset, first, last);
    let does = if all { "lists" } else { "starts at" };
    let what = match (first == last, all) {
        (true, _) => "it",
        (false, true) => "them",
        (false, false) => "the first of them",
    };
    format!("{flag} {does} {what}")
}

/// The files with all the words that an answer of the counted word rule does not
/// list. A page drops those after it, and a cut to a token limit drops more.
/// Files before the offset are not missing.
struct UnlistedFull {
    words: usize,
    offset: usize,
    /// For each file of the page, in order: it holds all the words.
    page: Vec<bool>,
    /// The list positions after the page that hold them: count, first, last.
    after: Option<(usize, usize, usize)>,
}

impl UnlistedFull {
    /// `end` is the position after `page`. `None` without the counted word rule:
    /// there the line at the end of the page counts the files after it.
    fn of(report: &Report<'_>, list: &[Ranked], page: &[Ranked], end: usize) -> Option<Self> {
        if !report.scan.counted_words {
            return None;
        }
        let mut full = (end..list.len()).filter(|&at| holds_all_words(report, &list[at]));
        let after = full.next().map(|first| {
            full.fold((1, first, first), |(count, first, _), at| {
                (count + 1, first, at)
            })
        });
        Some(Self {
            words: report.query.words.len(),
            offset: report.layout.offset,
            page: page
                .iter()
                .map(|file| holds_all_words(report, file))
                .collect(),
            after,
        })
    }

    fn after_page(&self) -> usize {
        self.after.map_or(0, |(count, ..)| count)
    }

    /// The line for an answer that lists the first `listed` files of the page.
    fn note(&self, listed: usize) -> Option<String> {
        let cut = self.page.iter().skip(listed).filter(|full| **full).count();
        let cause = match (cut, self.after) {
            (0, None) => return None,
            (0, Some((_, first, last))) => full_files_remedy(self.offset, first, last),
            (1, None) => "a larger --tokens N lists it".to_owned(),
            (_, None) => "a larger --tokens N lists them".to_owned(),
            (_, Some((after, first, last))) => {
                let needs = |count| if count == 1 { "needs" } else { "need" };
                let (flag, all) = full_files_flag(self.offset, first, last);
                // `--offset` is a usage error next to `--tokens`.
                let how = if all { "too" } else { "without --tokens" };
                format!(
                    "{cut} {} a larger --tokens N; {after} {} {flag} {how}",
                    needs(cut),
                    needs(after)
                )
            }
        };
        let count = cut + self.after_page();
        let verb = if count == 1 { "holds" } else { "hold" };
        Some(format!(
            "not listed: {} {verb} all {} words ({cause})",
            plural(count as u64, "more file"),
            self.words
        ))
    }
}

/// Only the complete name at its declaration site counts as shown. The same
/// text elsewhere on a clipped line does not replace a pointer.
fn word_definition_is_shown(best: &BestDeclaration, record: &Record) -> bool {
    let name = &best.site.name;
    record.line == best.site.line
        && record
            .text
            .get(best.name_column..best.name_column + name.len())
            == Some(name.as_str())
}

/// Text prints a pointer to a definition that no listed line shows, or that has
/// comment evidence which a listed line does not carry.
fn pointer_adds(definition: &BestDeclaration, listed: &[&Record]) -> bool {
    definition.doc_limited
        || !definition.doc_words.is_empty()
        || !listed
            .iter()
            .any(|r| word_definition_is_shown(definition, r))
}

/// A name-only pointer from the first listed caller to an already parsed site.
struct CalledDefinition<'a> {
    site: &'a WordDeclaration,
    path: &'a Path,
    caller: &'a Path,
    caller_line: u32,
    caller_order: usize,
}

#[derive(Default)]
struct CalledDefinitions<'a> {
    sites: Vec<CalledDefinition<'a>>,
    hidden: usize,
    unmatched: usize,
}

/// The called names and definitions of `file` that come first in the block: all
/// of them when the counted word rule is not in use, else those of a file of
/// the exact group.
fn base_links(counted: bool, file: &FileScan) -> (&[CalledName], &[WordDeclaration]) {
    let links = &file.links;
    if !counted {
        return (&links.called, &links.defs);
    }
    let (called, defs) = file.exact.as_ref().map_or((0, 0), |e| (e.called, e.defs));
    (
        &links.called[..called.min(links.called.len())],
        &links.defs[..defs.min(links.defs.len())],
    )
}

/// The page shows `site` of `file`: as a pointer, or as a line with the name.
fn page_shows(file: &FileScan, site: &WordDeclaration) -> bool {
    shown_places(file.best_declaration.as_ref(), file.best_name.as_ref())
        .chain(&file.added_place)
        .chain(&file.extra_place)
        .any(|best| best.site == *site)
        || best_word_lines(file)
            .iter()
            .any(|r| r.line == site.line && r.text.contains(&site.name))
}

/// Join exact names from stored evidence only. Caller priority is the order of
/// `callers`, then first call line. The map is never an output iterator, so its
/// seed cannot change order. `keep` sees each site with a called name and the
/// position of its file in `files`. Returns the kept sites in order, and how
/// many names have no site.
fn join_links<'a>(
    callers: impl Iterator<Item = (&'a Path, &'a [CalledName])>,
    files: impl Iterator<Item = (&'a Path, &'a [WordDeclaration])>,
    mut keep: impl FnMut(usize, &'a WordDeclaration) -> bool,
) -> (Vec<CalledDefinition<'a>>, usize) {
    let mut names = HashMap::new();
    for (caller, calls) in callers {
        let mut calls: Vec<_> = calls.iter().collect();
        calls.sort_by_key(|c| c.line);
        for call in calls {
            let order = names.len();
            names
                .entry(call.name.as_str())
                .or_insert((order, caller, call.line, false));
        }
    }
    let mut sites = Vec::new();
    for (index, (path, defs)) in files.enumerate() {
        for site in defs {
            if let Some((order, caller, line, found)) = names.get_mut(site.name.as_str()) {
                *found = true;
                if keep(index, site) {
                    sites.push(CalledDefinition {
                        site,
                        path,
                        caller,
                        caller_line: *line,
                        caller_order: *order,
                    });
                }
            }
        }
    }
    sites.sort_by(|a, b| {
        (a.caller_order, a.path, a.site.line).cmp(&(b.caller_order, b.path, b.site.line))
    });
    let unmatched = names.values().filter(|(_, _, _, found)| !found).count();
    (sites, unmatched)
}

/// The pointers from the listed source files. The scan bounds the input; the
/// display cap cuts only the sorted pointers, not file rows.
///
/// `today` and `exact_places` are those of [`ranked_files`]. The pointers that
/// the page files of today give come first, so the cap removes a pointer of the
/// new order before one of them: those of the exact group, then the other calls
/// of a file of today, then the calls of the files that have no place or that
/// only the reserve parsed. A definition in a listed file of the exact group
/// satisfies a name and needs no pointer. In another listed file, only a
/// definition that the page shows needs none.
fn called_definitions<'a>(
    report: &Report<'a>,
    page: &[Ranked],
    today: &HashMap<usize, usize>,
    exact_places: usize,
) -> CalledDefinitions<'a> {
    if report.query.view() != View::Words {
        return CalledDefinitions::default();
    }
    let scan = report.scan;
    let counted = scan.counted_words;
    let listed: HashSet<usize> = page.iter().map(|r| r.index).collect();
    let in_exact_group = |index: usize| today.get(&index).is_some_and(|&at| at < exact_places);
    let needs_pointer = |index: usize, site: &WordDeclaration| {
        !listed.contains(&index)
            || (!in_exact_group(index) && !page_shows(&scan.files[index], site))
    };
    // A file that only the reserve parsed gives no link today, so it calls with
    // the files that have no place.
    let place_of_today = |index: usize| {
        today
            .get(&index)
            .copied()
            .filter(|_| !scan.files[index].reserved_parse)
    };
    // The page files in the order of today, then the others in page order.
    let mut callers: Vec<usize> = page.iter().map(|r| r.index).collect();
    callers.sort_by_key(|&index| {
        let place = place_of_today(index);
        (place.is_none(), place)
    });
    let source = |index: usize| {
        let file = &scan.files[index];
        (file.prior == FilePrior::Source).then_some(file)
    };

    let mut joined = HashSet::new();
    let (mut sites, _) = join_links(
        callers
            .iter()
            .filter(|&&index| in_exact_group(index))
            .filter_map(|&index| source(index))
            .map(|f| (f.path.as_path(), base_links(counted, f).0)),
        scan.files
            .iter()
            .map(|f| (f.path.as_path(), base_links(counted, f).1)),
        |index, site| {
            let keep = needs_pointer(index, site);
            if keep {
                joined.insert(std::ptr::from_ref(site));
            }
            keep
        },
    );
    let (mut rest, unmatched) = join_links(
        callers
            .iter()
            .filter_map(|&index| source(index))
            .map(|f| (f.path.as_path(), f.links.called.as_slice())),
        scan.files
            .iter()
            .map(|f| (f.path.as_path(), f.links.defs.as_slice())),
        |index, site| !joined.contains(&std::ptr::from_ref(site)) && needs_pointer(index, site),
    );
    let callers_of_today: HashSet<&Path> = callers
        .iter()
        .filter(|&&index| place_of_today(index).is_some())
        .map(|&index| scan.files[index].path.as_path())
        .collect();
    let reserved: HashSet<&Path> = scan
        .files
        .iter()
        .filter(|f| f.reserved_parse)
        .map(|f| f.path.as_path())
        .collect();
    // Stable: within a group the order of the join stays. A definition that only
    // the reserve parsed is new, also when a file of today calls it.
    rest.sort_by_key(|s| {
        (
            !callers_of_today.contains(s.caller),
            reserved.contains(s.path),
        )
    });
    sites.extend(rest);
    let hidden = sites
        .len()
        .saturating_sub(report.layout.limits.max_called_shown);
    sites.truncate(report.layout.limits.max_called_shown);
    CalledDefinitions {
        sites,
        hidden,
        unmatched,
    }
}

// ============================================================================
// Text lines
// ============================================================================

const DOC_LIMIT_MARK: &str = "[doc limited]";

fn heading_brackets_need_escape(text: &str) -> bool {
    let mut depth = 0_usize;
    for (offset, byte) in text.bytes().enumerate() {
        match byte {
            b'[' if text[offset..].starts_with(DOC_LIMIT_MARK) => return true,
            b'[' => depth += 1,
            b']' if depth == 0 => return true,
            b']' => depth -= 1,
            _ => {}
        }
    }
    depth != 0
}

/// Keep Markdown names in the label field, not in the surrounding frame.
fn heading_label(name: &str) -> Cow<'_, str> {
    let text = escape_text(name);
    let starts_with_def = name.split_ascii_whitespace().next() == Some("def");
    let escape_brackets = heading_brackets_need_escape(&text);
    let mut escapes = text.char_indices().filter_map(|(byte, ch)| {
        let escaped = match ch {
            '[' if escape_brackets => "\\x5B",
            ']' if escape_brackets => "\\x5D",
            ':' if text[..byte].ends_with("doc") => "\\x3A",
            'd' if byte == 0 && starts_with_def => "\\x64",
            '\u{2028}' => "\\u{2028}",
            '\u{2029}' => "\\u{2029}",
            _ => return None,
        };
        Some((byte, ch.len_utf8(), escaped))
    });
    let Some(first) = escapes.next() else {
        return text;
    };
    let mut out = String::with_capacity(text.len() + 8);
    let mut start = 0;
    for (byte, len, escaped) in std::iter::once(first).chain(escapes) {
        out.push_str(&text[start..byte]);
        out.push_str(escaped);
        start = byte + len;
    }
    out.push_str(&text[start..]);
    Cow::Owned(out)
}

/// `[holder] ` for a line with a holder, and `[top] ` for a code line without
/// one. A heading already names its own Markdown section.
fn holder_prefix(record: &Record) -> String {
    match &record.holder {
        Some(holder) => {
            let Some(heading_last_line) = holder.heading_last_line else {
                return format!("[{}] ", escape_text(&holder.name));
            };
            if (holder.first_line..=heading_last_line).contains(&record.line) {
                return String::new();
            }
            let label = heading_label(&holder.name);
            if label.is_empty() {
                String::new()
            } else {
                format!("[{label}] ")
            }
        }
        None if matches!(
            record.role,
            Role::Def | Role::Call | Role::Ref | Role::Comment | Role::StringLit
        ) =>
        {
            "[top] ".to_owned()
        }
        None => String::new(),
    }
}

/// Count definition-role lines for the normal view, including files off the page.
fn definition_count(scan: &ScanOutput) -> u64 {
    scan.files
        .iter()
        .map(|file| u64::from(file.roles.get(Role::Def)))
        .sum()
}

#[derive(Default)]
struct UnreadMacroBlocks {
    blocks: u64,
    files: u64,
}

impl UnreadMacroBlocks {
    /// Count every scanned file, independent of the result page.
    fn count(scan: &ScanOutput) -> Self {
        let mut count = Self::default();
        for file in &scan.files {
            if file.macro_blocks_not_read > 0 {
                count.blocks += file.macro_blocks_not_read as u64;
                count.files += 1;
            }
        }
        count
    }

    fn note(&self) -> Option<String> {
        (self.blocks > 0).then(|| {
            format!(
                "{} in {} not read",
                plural(self.blocks, "macro block"),
                plural(self.files, "file")
            )
        })
    }
}

struct DefinitionAnswer<'a> {
    path: &'a Path,
    body: &'a DefBody,
}

impl<'a> DefinitionAnswer<'a> {
    fn body_at(&self, file: &FileScan) -> Option<&'a DefBody> {
        (self.path == file.path).then_some(self.body)
    }
}

/// Select a body only if the whole scan proves the site is unique. A page
/// cannot prove uniqueness, and a partial scan cannot rule out another site.
fn definition_answer(scan: &ScanOutput) -> Result<DefinitionAnswer<'_>, String> {
    let count = scan
        .files
        .iter()
        .map(|file| file.def_declarations)
        .sum::<u64>();
    let unlabelled = scan.parse.unlabelled_files;
    if scan.parse.budget_hit {
        return Err(format!(
            "parse budget hit ({}, {})",
            plural(count, "definition"),
            plural(unlabelled, "unlabelled matched file")
        ));
    }
    if unlabelled > 0 {
        return Err(plural(unlabelled, "unlabelled matched file"));
    }
    if count != 1 {
        return Err(format!("{count} definitions (needs exactly 1)"));
    }
    scan.files
        .iter()
        .find_map(|file| {
            let [_] = file.defs.as_slice() else {
                return None;
            };
            file.def_body.as_ref().map(|body| DefinitionAnswer {
                path: &file.path,
                body,
            })
        })
        .ok_or_else(|| "no stored body for 1 definition".to_owned())
}

/// Only call records expose an assignment, under the shared output gate.
/// The scan keeps the evidence; a view with fewer than two definitions needs
/// no split, and the word view never shows one.
fn call_definition(record: &Record, assignments: bool) -> Option<u32> {
    if assignments && record.role == Role::Call {
        record.call_def
    } else {
        None
    }
}

/// `path:line: [holder] (def N) text`; omit `(def N)` without an assignment.
fn match_line(quoted_path: &str, record: &Record, assignments: bool) -> String {
    let definition = call_definition(record, assignments)
        .map(|line| format!("(def {line}) "))
        .unwrap_or_default();
    format!(
        "{quoted_path}:{}: {}{definition}{}",
        record.line,
        holder_prefix(record),
        shown_text(&record.text, record.truncated_bytes, true)
    )
}

/// `def path:first-last: text`, with `(name at LINE)` when the name is not on
/// the first line of the declaration.
fn def_line(file: &FileScan, record: &Record) -> String {
    let (first, last) = record.def_lines.unwrap_or((record.line, record.line));
    let at = if first == record.line {
        String::new()
    } else {
        format!(" (name at {})", record.line)
    };
    format!(
        "def {}:{first}-{last}{at}: {}",
        quote_path(&file.path),
        shown_text(&record.text, record.truncated_bytes, true)
    )
}

/// Write the range header, the scan's bounded body and its disclosure marker.
/// Only the marker uses a display line from the cap, not the site header.
fn write_definition_text(out: &mut Text, file: &FileScan, record: &Record, text: &DefText) {
    let (first, last) = record.def_lines.unwrap_or((record.line, record.line));
    out.line(&format!("def {}:{first}-{last}:", quote_path(&file.path)));
    out.text.push_str(&text.text);
    if let Some(marker) = elision_marker_with_remedy(
        text.lines_shown,
        text.lines_shown + text.lines_hidden,
        "lines",
        "use skim FILE --symbol NAME",
    ) {
        out.line(&marker);
    }
}

/// The stored lines of a file by number: definitions, records and context.
fn line_index(file: &FileScan) -> BTreeMap<u32, (&str, u32)> {
    let mut index = BTreeMap::new();
    for record in file.defs.iter().chain(&file.records) {
        index.insert(record.line, (record.text.as_str(), record.truncated_bytes));
    }
    for line in &file.context {
        index.insert(line.line, (line.text.as_str(), line.truncated_bytes));
    }
    index
}

// ============================================================================
// Labelled view
// ============================================================================

fn section_name(role: Role) -> &'static str {
    match role {
        Role::Def => "def",
        Role::Call => "calls",
        Role::Ref => "refs",
        Role::Unlabelled => "unlabelled",
        Role::Import => "imports",
        Role::StringLit => "strings",
        Role::Comment => "comments",
        Role::Text => "text",
        Role::Partial => "partial",
    }
}

/// Split assigned and other call lines without a repeated line number.
/// One file has at most one assignment target. Wholly unsplit groups keep the
/// existing `path:10,22,31` form; split groups use `path (def N): 10,22` and
/// `path: 31`, with either empty group omitted.
fn compact_line<'a>(
    file: &FileScan,
    records: impl Iterator<Item = &'a Record>,
    assignments: bool,
) -> Option<String> {
    let mut assigned = Vec::new();
    let mut other = Vec::new();
    let mut target = None;
    for record in records {
        if let Some(line) = call_definition(record, assignments) {
            target = Some(line);
            assigned.push(record.line.to_string());
        } else {
            other.push(record.line.to_string());
        }
    }
    let path = quote_path(&file.path);
    let mut lines = Vec::new();
    if let Some(line) = target {
        lines.push(format!("{path} (def {line}): {}", assigned.join(",")));
    }
    if !other.is_empty() {
        let space = if target.is_some() { " " } else { "" };
        lines.push(format!("{path}:{space}{}", other.join(",")));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The lines of one role in one file with `context` lines around each, as
/// blocks. A block that touches the one before it joins it; any other block
/// follows a `--` line.
fn context_blocks<'a>(
    out: &mut Text<'a>,
    file: &'a FileScan,
    role: Role,
    context: usize,
    first: &mut bool,
    assignments: bool,
) {
    let matches: BTreeMap<u32, &Record> = file
        .records
        .iter()
        .filter(|r| r.role == role)
        .map(|r| (r.line, r))
        .collect();
    if matches.is_empty() {
        return;
    }
    let lookup = line_index(file);
    let last_known = lookup.keys().next_back().copied().unwrap_or(0);
    let reach = u32::try_from(context).unwrap_or(u32::MAX);

    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for &line in matches.keys() {
        let from = line.saturating_sub(reach).max(1);
        let to = line.saturating_add(reach).min(last_known);
        match ranges.last_mut() {
            Some(range) if from <= range.1.saturating_add(1) => range.1 = range.1.max(to),
            _ => ranges.push((from, to)),
        }
    }

    let path = quote_path(&file.path);
    for (from, to) in ranges {
        if !*first {
            out.line("--");
        }
        *first = false;
        for number in from..=to {
            if let Some(record) = matches.get(&number) {
                out.record_cut(record.truncated_bytes);
                out.match_line(
                    file,
                    &match_line(&path, record, assignments),
                    std::iter::once(record.line..=record.line),
                );
            } else if let Some((text, truncated)) = lookup.get(&number) {
                out.record_cut(*truncated);
                out.line(&format!(
                    "{path}-{number}-{}",
                    shown_text(text, *truncated, false)
                ));
            }
        }
    }
}

/// One section of the labelled view.
fn section<'a>(
    out: &mut Text<'a>,
    report: &Report<'a>,
    ranked: &[Ranked],
    role: Role,
    assignments: bool,
    bodies: &[&DefinitionSite],
) {
    let files = &report.scan.files;
    let in_section: Vec<&Ranked> = ranked
        .iter()
        .filter(|r| files[r.index].roles.get(role) > 0)
        .collect();
    let lines: u64 = in_section
        .iter()
        .map(|r| u64::from(files[r.index].roles.get(role)))
        .sum();
    if lines == 0 {
        return;
    }

    let layout = &report.layout;
    let full = layout.full || layout.context > 0;
    let compact = !full && lines > COMPACT_GROUP_LINES as u64;
    let mut header = format!(
        "{}: {}",
        section_name(role),
        lines_in_files(lines, in_section.len() as u64)
    );
    if compact {
        header.push_str(" (line numbers only; --full adds the text)");
    }
    out.line(&header);

    let (page, hidden) = Page::of(layout, View::Labelled).take(&in_section);
    let mut first_block = true;
    for ranked_file in page {
        let file = &files[ranked_file.index];
        let records = || {
            file.records
                .iter()
                .filter(|r| r.role == role && !in_body(bodies, file, r.line))
        };
        if compact {
            if let Some(line) = compact_line(file, records(), assignments) {
                out.match_line(file, &line, records().map(|r| r.line..=r.line));
            }
        } else if layout.context > 0 {
            context_blocks(
                out,
                file,
                role,
                layout.context,
                &mut first_block,
                assignments,
            );
        } else {
            let path = quote_path(&file.path);
            for record in records() {
                out.record_cut(record.truncated_bytes);
                out.match_line(
                    file,
                    &match_line(&path, record, assignments),
                    std::iter::once(record.line..=record.line),
                );
            }
        }
    }
    if hidden > 0 {
        out.line(&not_listed(hidden, section_name(role)));
    }
}

fn not_listed(hidden: usize, what: &str) -> String {
    format!(
        "not listed: {} in {what} (--limit N lists more)",
        plural(hidden as u64, "more file")
    )
}

/// The `other:` line: the roles the default view counts and does not list.
fn other_line(scan: &ScanOutput) -> Option<String> {
    let parts: Vec<String> = Role::ALL
        .into_iter()
        .filter(|r| *r != Role::Def && !DEFAULT_SECTIONS.contains(r))
        .filter_map(|role| {
            let count: u64 = scan
                .files
                .iter()
                .map(|f| u64::from(f.roles.get(role)))
                .sum();
            (count > 0).then(|| format!("{count} {}", role.key()))
        })
        .collect();
    (!parts.is_empty()).then(|| format!("other: {} lines (--all lists them)", parts.join(", ")))
}

/// The note about a name with several definitions. Counts measure call lines,
/// not calls or stored records, so a stored-line cap cannot change the split.
fn clash_note(
    query: &QueryInfo,
    count: u64,
    unlabelled_files: u64,
    assigned: u64,
    calls: u64,
) -> String {
    let name = escape_text(&query.text);
    let mut note = if unlabelled_files > 0 {
        format!(
            "note: at least {count} definitions of {name} ({} no labels)",
            if unlabelled_files == 1 {
                "1 matched file has".to_owned()
            } else {
                format!("{unlabelled_files} matched files have")
            }
        )
    } else {
        format!("note: {count} definitions of {name}")
    };
    if assigned == 0 {
        note.push_str("; calls are not split by definition");
    } else {
        note.push_str(&format!(
            "; call lines assigned to the one definition in their file: {assigned}; \
             call lines not split by definition: {}",
            calls.saturating_sub(assigned)
        ));
    }
    note
}

fn render_text(report: &Report<'_>, answer: Option<&DefinitionAnswer<'_>>) -> Rendered {
    let mut out = Text::default();
    let stderr = match report.query.view() {
        View::Labelled => labelled_text(&mut out, report, answer, &[]),
        View::Words => words_text(&mut out, report),
    };
    out.line(&total_line(report, None));
    let mut rendered = Rendered {
        stdout: out.text,
        stderr,
    };
    rendered.prepend_markdown_sections_notice(out.markdown.notice(1));
    rendered.prepend_cut_line_notice(out.first_cut_group.is_some());
    rendered
}

pub(super) fn usual_view<'a>(report: &Report<'a>, bodies: &[&DefinitionSite]) -> UsualView<'a> {
    let mut out = Text {
        groups: Some(Groups::default()),
        ..Text::default()
    };
    let stderr = match report.query.view() {
        View::Labelled => labelled_text(&mut out, report, None, bodies),
        View::Words => words_text(&mut out, report),
    };
    UsualView {
        text: out.text,
        groups: out.groups.unwrap_or_default(),
        markdown: out.markdown,
        first_cut_group: out.first_cut_group,
        stderr,
    }
}

pub(super) fn word_view(report: &Report<'_>) -> bool {
    report.query.view() == View::Words
}

/// The last line of a text answer. `cut` is the [`UsualView::summary_lines_cut`]
/// of the usual view. The word view does not say that it lists every line, so a
/// cut does not change its text.
pub(super) fn total_line(report: &Report<'_>, cut: Option<usize>) -> String {
    let scan = report.scan;
    let matches = lines_in_files(scan.total_lines(), scan.files.len() as u64);
    let detail = match report.query.view() {
        View::Labelled => match cut {
            None => ", all listed or counted".to_owned(),
            Some(0) => ", not all listed or counted".to_owned(),
            Some(count) => format!(
                ", not all listed or counted ({} cut)",
                plural(count as u64, "summary line")
            ),
        },
        View::Words if scan.files.len() == 1 => " holds a word".to_owned(),
        View::Words => " hold a word".to_owned(),
    };
    format!("total: {matches}{detail}; {}", searched_clause(scan))
}

fn labelled_text<'a>(
    out: &mut Text<'a>,
    report: &Report<'a>,
    answer: Option<&DefinitionAnswer<'_>>,
    bodies: &[&DefinitionSite],
) -> Vec<String> {
    let scan = report.scan;
    let layout = &report.layout;
    let ranked = ranked_files(report).0.files;

    // The definitions.
    let def_files: Vec<&Ranked> = ranked
        .iter()
        .filter(|r| scan.files[r.index].roles.get(Role::Def) > 0)
        .collect();
    let (page, hidden) = Page::of(layout, View::Labelled).take(&def_files);
    let mut macros = BTreeSet::new();
    for ranked_file in page {
        let file = &scan.files[ranked_file.index];
        for record in &file.defs {
            if let Some(name) = record.def_macro.as_deref() {
                macros.insert(name);
            }
            if in_body(bodies, file, record.line) {
                continue;
            }
            if let Some(body) = answer.and_then(|answer| answer.body_at(file)) {
                write_definition_text(out, file, record, &body.text_view);
            } else {
                let (first, last) = record.def_lines.unwrap_or((record.line, record.line));
                out.record_cut(record.truncated_bytes);
                out.match_line(file, &def_line(file, record), std::iter::once(first..=last));
            }
        }
    }
    if hidden > 0 {
        out.line(&not_listed(hidden, "def"));
    }

    let def_count = definition_count(scan);
    let unread = UnreadMacroBlocks::count(scan).note();
    if def_count == 0 {
        if let Some(note) = &unread {
            out.line(&format!("def: none found; {note}"));
        } else {
            out.line("def: none in labelled files");
        }
    } else if def_count >= 2 {
        let (assigned, calls) = scan.files.iter().fold((0, 0), |(assigned, calls), file| {
            (
                assigned + u64::from(file.assigned_calls),
                calls + u64::from(file.roles.get(Role::Call)),
            )
        });
        out.line(&clash_note(
            report.query,
            def_count,
            scan.parse.unlabelled_files,
            assigned,
            calls,
        ));
    }

    // The sections.
    let sections: &[Role] = if layout.all {
        &ALL_SECTIONS
    } else {
        &DEFAULT_SECTIONS
    };
    for role in sections {
        section(out, report, &ranked, *role, def_count >= 2, bodies);
    }
    if !layout.all
        && let Some(line) = other_line(scan)
    {
        out.line(&line);
    }

    // The scan notes.
    let mut shown_roles = vec![Role::Def];
    shown_roles.extend_from_slice(sections);
    let shortfall = labelled_shortfall(&scan.files, &shown_roles);
    for note in notices(report, shortfall, None) {
        out.line(&format!("note: {note}"));
    }
    let mut stderr = markers(report, shortfall);
    if def_count > 0
        && let Some(note) = unread
    {
        stderr.push(format!("skim search: {note}"));
    }
    if !macros.is_empty() {
        let more = macros.len().saturating_sub(MAX_MACROS_SHOWN);
        let mut names = macros
            .into_iter()
            .take(MAX_MACROS_SHOWN)
            .map(|name| format!("{}!", escape_text(name)))
            .collect::<Vec<_>>()
            .join(", ");
        if more > 0 {
            names.push_str(&format!(" and {more} more"));
        }
        stderr.push(format!(
            "skim search: definitions from macro blocks: {names}"
        ));
    }
    stderr
}

// ============================================================================
// Word view
// ============================================================================

/// `temporal=12 staleness=30`: the words the file holds, with their line counts.
fn word_counts(words: &[String], file: &FileScan) -> String {
    words
        .iter()
        .zip(&file.word_lines)
        .filter(|(_, count)| **count > 0)
        .map(|(word, count)| format!("{}={count}", escape_text(word)))
        .collect::<Vec<_>>()
        .join(" ")
}

struct WordHeading {
    all: usize,
    some: Option<usize>,
    words: usize,
    /// The words that do not count, from [`QueryInfo::ignored_list`].
    ignored: Option<String>,
    /// A note about more listed files than this says that weaker ones are listed.
    /// The uncut note always says so.
    first_weaker: usize,
    /// With more listed files than this, their order is not "most words first".
    first_rise: usize,
}

impl WordHeading {
    fn fallback_note(&self, listed: usize) -> String {
        let holds = match self.all {
            0 => "no file holds".to_owned(),
            1 => "only 1 file holds".to_owned(),
            n if n < FALLBACK_MIN_FILES => format!("only {n} files hold"),
            n => format!("{n} files hold"),
        };
        let suffix = if listed <= self.first_weaker {
            ""
        } else if listed <= self.first_rise {
            "; files with fewer words follow (most words first)"
        } else {
            "; files with fewer words are listed too"
        };
        format!("note: {holds} all {} words{suffix}", self.words)
    }

    fn line(&self, listed: usize) -> String {
        let Self {
            all, some, words, ..
        } = self;
        let ignored = self
            .ignored
            .as_ref()
            .map_or_else(String::new, |list| format!(" (ignored: {list})"));
        if let Some(some) = some {
            let verb = if *all == 1 { "holds" } else { "hold" };
            format!(
                "files: {all} {verb} all {words} words{ignored}, {some} hold some; {listed} listed"
            )
        } else {
            format!("files: {all} hold all {words} words{ignored}; {listed} listed")
        }
    }
}

/// The heading of a page. Under the counted word rule the list mixes two orders,
/// so a page can hold a weaker file also when many files hold all the words, and
/// its order can differ from "most words first".
fn word_heading(report: &Report<'_>, page: &[Ranked]) -> (WordHeading, bool) {
    let all = all_words_count(report);
    let few = all < FALLBACK_MIN_FILES;
    let mut heading = WordHeading {
        all,
        some: few.then_some(report.scan.files.len() - all),
        words: report.query.words.len(),
        ignored: report.query.ignored_list(),
        first_weaker: all,
        first_rise: usize::MAX,
    };
    if !report.scan.counted_words {
        return (heading, few);
    }
    let matched: Vec<usize> = page
        .iter()
        .map(|r| report.scan.files[r.index].word_input().words_matched())
        .collect();
    let weaker = matched.iter().position(|&m| m < heading.words);
    heading.first_weaker = weaker.unwrap_or(all);
    heading.first_rise = matched
        .windows(2)
        .position(|pair| pair[1] > pair[0])
        .map_or(usize::MAX, |at| at + 1);
    (heading, few || weaker.is_some())
}

/// Append the reason only when a comment adds evidence. The caller supplies
/// the separator between the existing text and the reason.
pub(super) fn append_doc_words(out: &mut String, separator: &str, doc_words: &[String]) {
    let Some((first, rest)) = doc_words.split_first() else {
        return;
    };
    out.push_str(separator);
    out.push_str("doc: ");
    out.push_str(&escape_text(first));
    for word in rest {
        out.push_str(", ");
        out.push_str(&escape_text(word));
    }
}

pub(super) fn append_doc_limit(out: &mut String, limited: bool) {
    if limited {
        out.push(' ');
        out.push_str(DOC_LIMIT_MARK);
    }
}

fn word_pointer(path: &str, definition: &BestDeclaration) -> String {
    let site = &definition.site;
    let name = if definition.is_heading {
        heading_label(&site.name)
    } else {
        escape_text(&site.name)
    };
    let mut line = format!("def {path}:{}-{}: {name}", site.first_line, site.end_line);
    append_doc_words(&mut line, ", ", &definition.doc_words);
    append_doc_limit(&mut line, definition.doc_limited);
    line
}

fn words_text<'a>(out: &mut Text<'a>, report: &Report<'a>) -> Vec<String> {
    let scan = report.scan;
    let (ranked, exact_places) = ranked_files(report);
    let list = candidates(report, &ranked.files);
    let (page, hidden) = Page::of(&report.layout, View::Words).take(list);
    let offset = report.layout.offset.min(list.len());

    let (heading, noted) = word_heading(report, page);
    if noted {
        out.word_fallback(&heading);
    }
    out.word_head(heading, page.len());
    let unlisted = UnlistedFull::of(report, list, page, offset + page.len());
    let full_after = unlisted.as_ref().map_or(0, UnlistedFull::after_page);
    if let Some(unlisted) = unlisted {
        out.word_unlisted(unlisted);
    }

    let mut shortfall = Shortfall::default();
    for ranked_file in page {
        let file = &scan.files[ranked_file.index];
        let path = quote_path(&file.path);
        out.push_line(&format!(
            "{path}  {}",
            word_counts(&report.query.words, file)
        ));
        let best = best_word_lines(file);
        if let Some(name) = &file.best_name {
            if !best.iter().any(|r| word_definition_is_shown(name, r))
                && file
                    .best_declaration
                    .as_ref()
                    .is_none_or(|best| best.site != name.site)
            {
                out.push_line(&word_pointer(&path, name));
            }
            if let Some((text, cut)) = &file.unmatched_name_line {
                out.record_cut(*cut);
                out.push_line(&format!(
                    "{path}:{}: {}",
                    name.site.line,
                    shown_text(text, *cut, true)
                ));
            }
        }
        let definitions = file
            .best_declaration
            .iter()
            .chain(&file.added_place)
            .chain(&file.extra_place);
        for definition in definitions.filter(|d| pointer_adds(d, &best)) {
            out.push_line(&word_pointer(&path, definition));
        }
        shortfall.add(
            u64::from(file.lines).min(WORD_VIEW_BEST_LINES as u64),
            best.len() as u64,
        );
        if !best.is_empty() {
            out.record_match(file);
        }
        for record in &best {
            out.record_cut(record.truncated_bytes);
            out.push_line(&match_line(&path, record, false));
        }
        out.end_group(true, best.iter().map(|r| r.line..=r.line));
    }
    let rest = hidden.saturating_sub(full_after);
    if rest > 0 {
        let verb = if rest == 1 { "holds" } else { "hold" };
        // Under the counted word rule the full files after the page are
        // counted apart, so each file of this line holds only some words.
        let some = if scan.counted_words { "some of " } else { "" };
        out.line(&format!(
            "not listed: {} {verb} {some}the words (--limit N lists more)",
            plural(rest as u64, "more file")
        ));
    }

    let called = called_definitions(report, page, &ranked.today_places, exact_places);
    if !called.sites.is_empty() {
        out.push_line(&format!(
            "called: {} definitions that the listed files call hold a query word (by name)",
            called.sites.len()
        ));
        for pointer in &called.sites {
            let site = pointer.site;
            out.push_line(&format!(
                "def {}:{}-{}: {}, called from {}:{}",
                quote_path(pointer.path),
                site.first_line,
                site.end_line,
                escape_text(&site.name),
                quote_path(pointer.caller),
                pointer.caller_line
            ));
        }
        out.end_group(false, std::iter::empty());
    }
    // Keep page counts after every file group so a prefix cannot overstate them.
    for note in notices(report, shortfall, Some((page, &called))) {
        // Display cuts keep the `not listed:` grammar in text and in JSON notes.
        if note.starts_with("not listed:") {
            out.line(&note);
        } else {
            out.line(&format!("note: {note}"));
        }
    }
    markers(report, shortfall)
}

// ============================================================================
// -l and -c
// ============================================================================

/// The summary on stderr of `-l` and `-c`, after its `total`.
fn summary_stderr(report: &Report<'_>, total: &str) -> String {
    let scan = report.scan;
    let ignored = report
        .query
        .ignored_list()
        .map_or_else(String::new, |list| format!("; ignored: {list}"));
    format!(
        "skim search: total: {total}; {}{ignored}",
        searched_clause(scan)
    )
}

/// The total of every matching line.
fn lines_total(scan: &ScanOutput) -> String {
    lines_in_files(scan.total_lines(), scan.files.len() as u64)
}

/// The total of `-l` for a list of words. It names the files with only some of
/// the words, because the list leaves them out.
fn full_files_total(full: usize, matched: usize, words: usize) -> String {
    let verb = if full == 1 { "holds" } else { "hold" };
    let mut total = format!(
        "{} {verb} all {}",
        plural(full as u64, "file"),
        plural(words as u64, "word")
    );
    let some = matched - full;
    if some > 0 {
        let verb = if some == 1 { "holds" } else { "hold" };
        total.push_str(&format!(
            "; not listed: {} {verb} only some (without -l, skim can list them too)",
            plural(some as u64, "file")
        ));
    }
    total
}

/// The paths of the matched files. For a list of words, only the files that
/// hold all the words.
fn files_with_matches(report: &Report<'_>) -> Rendered {
    let scan = report.scan;
    let words = report.query.words.len();
    let by_words = report.query.view() == View::Words;
    let mut out = Text::default();
    let mut listed = 0;
    for file in &scan.files {
        if !by_words || file.word_input().words_matched() == words {
            out.line(&quote_path(&file.path));
            listed += 1;
        }
    }
    let total = if by_words {
        full_files_total(listed, scan.files.len(), words)
    } else {
        lines_total(scan)
    };
    Rendered {
        stdout: out.text,
        stderr: vec![summary_stderr(report, &total)],
    }
}

fn counts(report: &Report<'_>) -> Rendered {
    let mut out = Text::default();
    for file in &report.scan.files {
        out.line(&format!("{}:{}", quote_path(&file.path), file.lines));
    }
    Rendered {
        stdout: out.text,
        stderr: vec![summary_stderr(report, &lines_total(report.scan))],
    }
}

// ============================================================================
// JSON
// ============================================================================

/// `path`, and `path_lossy` when the path is not UTF-8.
fn insert_path(map: &mut Map<String, Value>, path: &Path) {
    map.insert("path".to_owned(), json!(path.to_string_lossy()));
    if path.to_str().is_none() {
        map.insert("path_lossy".to_owned(), json!(true));
    }
}

fn occurrence_json(record: &Record, assignments: bool) -> Value {
    let mut occurrence = json!({
        "line": record.line,
        "column": record.column,
        "role": record.role.key(),
        "holder": record.holder.as_ref().map(|h| h.name.as_str()),
        "holder_range": record.holder.as_ref().map(|h| [h.first_line, h.last_line]),
        "text": record.text,
        "text_truncated_bytes": record.truncated_bytes,
    });
    if let Some(line) = call_definition(record, assignments) {
        occurrence["def_line"] = json!(line);
    }
    occurrence
}

fn roles_json(file: &FileScan) -> Value {
    let mut roles = Map::new();
    for role in Role::ALL {
        roles.insert(role.key().to_owned(), json!(file.roles.get(role)));
    }
    Value::Object(roles)
}

/// The score as the output prints it: one decimal. Rounding keeps the order.
fn rounded(score: f64) -> f64 {
    (score * 10.0).round() / 10.0
}

fn word_site_json(site: &WordDeclaration) -> Value {
    json!({ "name": site.name, "line": site.line, "first_line": site.first_line, "end_line": site.end_line })
}

/// A site with the comment evidence of its definition.
fn declaration_json(definition: &BestDeclaration) -> Value {
    let mut site = word_site_json(&definition.site);
    if !definition.doc_words.is_empty() {
        site["doc_words"] = json!(definition.doc_words);
    }
    if definition.doc_limited {
        site["doc_limited"] = json!(true);
    }
    site
}

fn file_json<'a>(
    report: &Report<'_>,
    file: &'a FileScan,
    rank: usize,
    score: f64,
    assignments: bool,
    markdown: &mut PrintedMarkdown<'a>,
) -> Value {
    let view = report.query.view();
    let mut map = Map::new();
    insert_path(&mut map, &file.path);
    map.insert("rank".to_owned(), json!(rank));
    map.insert("score".to_owned(), json!(rounded(score)));
    map.insert("prior".to_owned(), json!(file.prior.key()));
    map.insert("labelled".to_owned(), json!(file.unlabelled.is_none()));
    let (matched, total) = match view {
        View::Labelled => (1, 1),
        View::Words => (
            file.word_lines.iter().filter(|c| **c > 0).count(),
            report.query.words.len(),
        ),
    };
    map.insert("words_matched".to_owned(), json!(matched));
    map.insert("words_total".to_owned(), json!(total));
    if view == View::Words {
        map.insert("word_counts".to_owned(), json!(file.word_lines));
        if let Some(best) = &file.best_declaration {
            map.insert("definition".to_owned(), declaration_json(best));
        }
        if let Some(place) = &file.added_place {
            map.insert("added_definition".to_owned(), declaration_json(place));
        }
        if let Some(place) = &file.extra_place {
            map.insert("extra_definition".to_owned(), declaration_json(place));
        }
    }
    if view == View::Words
        && let Some(name) = &file.best_name
        && (file.unmatched_name_line.is_some()
            || file
                .best_declaration
                .as_ref()
                .is_none_or(|best| best.site != name.site))
    {
        let mut site = word_site_json(&name.site);
        if let Some((text, cut)) = &file.unmatched_name_line {
            site["text"] = json!(text);
            if *cut > 0 {
                site["truncated_bytes"] = json!(cut);
            }
        }
        map.insert("name_match".to_owned(), site);
    }
    map.insert("line_count".to_owned(), json!(file.lines));
    map.insert("roles".to_owned(), roles_json(file));
    if let Some(reason) = file.unlabelled {
        map.insert("unlabelled_reason".to_owned(), json!(reason.key()));
    }

    let listed: Vec<&Record> = match view {
        View::Labelled => {
            let mut all: Vec<&Record> = file.defs.iter().chain(&file.records).collect();
            all.sort_by_key(|r| r.line);
            all
        }
        View::Words => best_word_lines(file),
    };
    if !listed.is_empty() {
        markdown.record(file, 0);
    }
    // A listed line with only ignored words is in no count, so it says so and
    // does not take the place of a counted line.
    let counted = |r: &Record| !file.ignored_only.contains(&r.line);
    let listed_counted = listed.iter().filter(|r| counted(r)).count();
    let elided = u64::from(file.lines).saturating_sub(listed_counted as u64);
    map.insert(
        "occurrences".to_owned(),
        Value::Array(
            listed
                .iter()
                .map(|r| {
                    let mut occurrence = occurrence_json(r, assignments);
                    if !counted(r) {
                        occurrence["counted"] = json!(false);
                    }
                    occurrence
                })
                .collect(),
        ),
    );
    map.insert("occurrences_elided".to_owned(), json!(elided));
    Value::Object(map)
}

/// Only the selected site gains body fields. Keep the envelope and all site
/// metadata identical when the flag is absent or the body cannot be selected.
fn definitions_json(
    report: &Report<'_>,
    ranked: &[Ranked],
    answer: Option<&DefinitionAnswer<'_>>,
) -> Value {
    let scan = report.scan;
    let count = definition_count(scan);
    let mut sites = Vec::new();
    // The list of a word query can be shorter than the files the count covers:
    // the listed files come first, in rank order, then the others by path. The
    // definition caps of the scan bound the sites of all files together.
    let listed: BTreeSet<usize> = ranked.iter().map(|r| r.index).collect();
    let others = (0..scan.files.len()).filter(|index| !listed.contains(index));
    for index in ranked.iter().map(|r| r.index).chain(others) {
        let file = &scan.files[index];
        let counted_defs = file
            .defs
            .iter()
            .filter(|r| !file.uncounted_defs.contains(&r.line));
        for record in counted_defs {
            let (first, last) = record.def_lines.unwrap_or((record.line, record.line));
            let mut site = Map::new();
            insert_path(&mut site, &file.path);
            site.insert("line".to_owned(), json!(record.line));
            site.insert("first_line".to_owned(), json!(first));
            site.insert("end_line".to_owned(), json!(last));
            site.insert(
                "holder".to_owned(),
                json!(record.holder.as_ref().map(|h| h.name.as_str())),
            );
            if let Some(name) = record.def_macro.as_deref() {
                site.insert("macro".to_owned(), json!(name));
            }
            if let Some(body) = answer.and_then(|answer| answer.body_at(file)) {
                site.insert("text".to_owned(), json!(body.text));
                if body.lines_hidden > 0 {
                    site.insert("text_lines_hidden".to_owned(), json!(body.lines_hidden));
                }
            }
            sites.push(Value::Object(site));
        }
    }
    let mut definitions = Map::new();
    definitions.insert("count".to_owned(), json!(count));
    definitions.insert(
        "at_least".to_owned(),
        json!(scan.parse.unlabelled_files > 0),
    );
    if scan.counted_unread_blocks {
        let blocks = UnreadMacroBlocks::count(scan).blocks;
        definitions.insert("macro_blocks_not_read".to_owned(), json!(blocks));
    }
    debug_assert!(sites.len() as u64 <= count, "each site is a counted line");
    let not_listed = count.saturating_sub(sites.len() as u64);
    definitions.insert("sites_not_listed".to_owned(), json!(not_listed));
    definitions.insert("sites".to_owned(), Value::Array(sites));
    Value::Object(definitions)
}

/// Paths use the same lossy-path marker on both ends of a pointer. Names
/// retain serde's escapes, like occurrence text; text-view escapes are separate.
fn called_definition_json(pointer: &CalledDefinition<'_>) -> Value {
    let mut caller = Map::new();
    insert_path(&mut caller, pointer.caller);
    caller.insert("line".to_owned(), json!(pointer.caller_line));
    let site = pointer.site;
    let mut map = Map::new();
    map.insert("name".to_owned(), json!(site.name));
    insert_path(&mut map, pointer.path);
    map.insert("line".to_owned(), json!(site.line));
    map.insert("first_line".to_owned(), json!(site.first_line));
    map.insert("end_line".to_owned(), json!(site.end_line));
    map.insert("caller".to_owned(), Value::Object(caller));
    Value::Object(map)
}

fn json_line(report: &Report<'_>, answer: Option<&DefinitionAnswer<'_>>) -> String {
    let scan = report.scan;
    let query = report.query;
    let view = query.view();
    let (ranked, exact_places) = ranked_files(report);
    let list = candidates(report, &ranked.files);
    let (page, _) = Page::of(&report.layout, view).take(list);
    let offset = report.layout.offset.min(list.len());
    let assignments = view == View::Labelled && definition_count(scan) >= 2;

    let mut markdown = PrintedMarkdown::default();
    let files: Vec<Value> = page
        .iter()
        .enumerate()
        .map(|(position, r)| {
            file_json(
                report,
                &scan.files[r.index],
                offset + position + 1,
                r.score,
                assignments,
                &mut markdown,
            )
        })
        .collect();
    let has_more = offset + page.len() < list.len();

    let shortfall = match view {
        View::Labelled => labelled_shortfall(&scan.files, &Role::ALL),
        View::Words => {
            let mut shortfall = Shortfall::default();
            for r in page {
                let file = &scan.files[r.index];
                shortfall.add(
                    u64::from(file.lines).min(WORD_VIEW_BEST_LINES as u64),
                    best_word_lines(file).len() as u64,
                );
            }
            shortfall
        }
    };

    let mut left_out = Map::new();
    for reason in LeftOut::ALL {
        left_out.insert(reason.key().to_owned(), json!(scan.left_out.get(reason)));
    }

    let mut envelope = Map::new();
    envelope.insert("query".to_owned(), json!(query.text));
    envelope.insert("match_mode".to_owned(), json!(query.mode.key()));
    envelope.insert(
        "case".to_owned(),
        json!(if query.ignore_case {
            "insensitive"
        } else {
            "sensitive"
        }),
    );
    envelope.insert("view".to_owned(), json!(view.key()));
    if view == View::Words {
        envelope.insert("words".to_owned(), json!(query.words));
        if scan.counted_words {
            envelope.insert("ignored_words".to_owned(), json!(query.ignored_words()));
        }
        envelope.insert(
            "files_with_all_words".to_owned(),
            json!(all_words_count(report)),
        );
    }
    envelope.insert("total_lines".to_owned(), json!(scan.total_lines()));
    envelope.insert("total_files".to_owned(), json!(list.len()));
    envelope.insert("has_more".to_owned(), json!(has_more));
    envelope.insert(
        "definitions".to_owned(),
        definitions_json(report, &ranked.files, answer),
    );
    let called = called_definitions(report, page, &ranked.today_places, exact_places);
    envelope.insert(
        "called_definitions".to_owned(),
        Value::Array(called.sites.iter().map(called_definition_json).collect()),
    );
    envelope.insert("files".to_owned(), Value::Array(files));
    envelope.insert("searched_files".to_owned(), json!(scan.searched_files));
    envelope.insert("left_out".to_owned(), Value::Object(left_out));
    envelope.insert(
        "parse".to_owned(),
        json!({
            "files": scan.cost.files_parsed,
            "bytes": scan.cost.bytes_parsed,
            "budget_hit": scan.parse.budget_hit,
            "unlabelled_files": scan.parse.unlabelled_files,
        }),
    );
    envelope.insert(
        "cost".to_owned(),
        json!({
            "files_read": scan.cost.files_read,
            "bytes_read": scan.cost.bytes_read,
            "files_parsed": scan.cost.files_parsed,
            "bytes_parsed": scan.cost.bytes_parsed,
        }),
    );
    let mut notes = notices(
        report,
        shortfall,
        (view == View::Words).then_some((page, &called)),
    );
    if view == View::Words
        && let Some(unlisted) = UnlistedFull::of(report, list, page, offset + page.len())
        && let Some(note) = unlisted.note(page.len())
    {
        notes.insert(0, note);
    }
    if let Some(note) = markdown.notice(1) {
        notes.insert(0, note);
    }
    envelope.insert("notices".to_owned(), json!(notes));
    envelope.insert("duration_ms".to_owned(), json!(report.duration_ms));

    let mut line = Value::Object(envelope).to_string();
    line.push('\n');
    line
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;
