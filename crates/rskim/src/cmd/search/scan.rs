//! The scan engine of `skim search`: read the universe, find every matching
//! line, label the lines, and keep what the output needs.
//!
//! # Two phases
//!
//! Both run on one rayon pool of at most [`MAX_SCAN_THREADS`] threads, one phase
//! after the other.
//!
//! **Phase A** reads every admitted file once. It counts the matching lines
//! exactly (per word for a word query), notes whether a matching line holds a
//! declaration keyword before the match, takes the file prior, the file-stem
//! name hit and a digest of the content. No line text is kept, so memory is
//! O(files).
//!
//! **Phase B** visits the matched files in parse order. It re-reads each file
//! and compares the digest (a file that changed is counted and not listed), then
//! labels the file with one bounded parse, decides the role of every matching
//! line, and stores line records up to a fixed cap. Role counts are exact for
//! every matching line, stored or not. With `--def`, a parsed file can keep
//! one bounded definition body from the verified text. With `-C`, phase B
//! also keeps the context lines of the stored records.
//!
//! # Bounds
//!
//! Every bound is a named constant of [`Limits`]: stored lines, context lines,
//! definition lines (per file and over all files), the parse budget (files and
//! bytes), the per-file parse cap, the line width, the pool size. A file the
//! budget leaves unparsed keeps its lines under `unlabelled`; nothing is
//! dropped.
//!
//! The record quota of each file is assigned from the exact line counts of
//! phase A, in parse order, before phase B starts. The context budget is spent
//! in parse order too, on the lines that each file needs once it has its
//! records. The result does not depend on thread scheduling.
//!
//! Each cap that cuts lines is recorded where it cuts, in [`CapsHit`]. The
//! output names the caps from that record and does not infer them from sums.

use std::cmp::Reverse;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::Hasher as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use rskim_core::{Declaration, Language};

use super::matcher::{Matcher, WordHit, name_holds_word};
use super::rank::{
    FilePrior, LabelledInput, NEW_ORDER_PLACES, PartStartInput, WORD_VIEW_BEST_LINES,
    WORD_VIEW_DEFAULT_LIMIT, WordInput, file_name_hit, file_prior, rank_labelled, rank_part_starts,
    rank_word_view, rank_words,
};
use super::roles::{
    AddedSearch, BestDeclaration, CallShape, CalledName, Holder, Labelling, Labels, LineHit,
    NameCap, Role, RoleCounts, SingleDef, Unlabelled, WordDeclaration, WordDefinition,
    WordDefinitions, declaration_keywords, has_declaration_keyword, is_partial, scope_holds,
};
use super::universe::{Candidate, Containment, LeftOut, LeftOutCounts, Listing, Read};
use crate::output::escape_text;

/// Most threads of the scan pool, also for a larger limit of the user.
pub(in crate::cmd) const MAX_SCAN_THREADS: usize = 8;

/// Threads of the scan pool without a limit of the user.
const DEFAULT_SCAN_THREADS: usize = 4;

/// Threads of the scan pool without a limit of the user on a busy machine. Many
/// agents can search at the same time, and each search then takes a smaller part.
const BUSY_SCAN_THREADS: usize = 2;

/// Most line records kept over the whole result.
pub(super) const MAX_STORED_LINES: usize = 10_000;

/// Most context lines kept over the whole result.
pub(super) const MAX_CONTEXT_LINES: usize = 100_000;

/// Bytes of a stored line; a longer line is clipped at a character boundary.
pub(in crate::cmd) const LINE_WIDTH_CAP: usize = 300;

/// Most files parsed for labels.
pub(super) const PARSE_BUDGET_FILES: usize = 500;

/// Most bytes parsed for labels.
pub(super) const PARSE_BUDGET_BYTES: usize = 32 * 1024 * 1024;

/// A file above this size is not parsed.
pub(in crate::cmd) const PER_FILE_PARSE_CAP: usize = 1024 * 1024;

/// Most definition lines kept per file. The definitions past it are counted in
/// the role counts and not listed.
pub(super) const MAX_DEF_SITES_PER_FILE: usize = 100;

/// Most definition lines kept over all files, in parse order. The definitions
/// past it are counted in the role counts and not listed.
pub(super) const MAX_DEF_SITES: usize = 10_000;

/// Most distinct matching callee names kept per source file.
pub(super) const MAX_CALLED_NAMES_PER_FILE: usize = 32;
/// Most callable word declarations kept per file.
pub(super) const MAX_WORD_DEFS_PER_FILE: usize = 64;
/// Most callable word declarations kept over all files, in parse order.
pub(super) const MAX_WORD_DEFS: usize = 5_000;
/// Most bytes in a stored name. Longer names are counted, not copied.
pub(in crate::cmd) const MAX_NAME_BYTES: usize = 256;
/// Most called declarations listed in the word view.
pub(super) const MAX_CALLED_SHOWN: usize = 10;

/// Most lines for the body of one definition, with room for a marker if cut.
pub(super) const DEF_TEXT_MAX_LINES: usize = 200;
/// Most body bytes kept for one definition, including the line endings of the view.
pub(super) const DEF_TEXT_MAX_BYTES: usize = 24_000;

/// The bounds of one scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Limits {
    pub(super) max_stored_lines: usize,
    pub(super) max_def_sites: usize,
    pub(super) max_def_sites_per_file: usize,
    pub(super) def_text_max_lines: usize,
    pub(super) def_text_max_bytes: usize,
    pub(super) max_context_lines: usize,
    pub(super) max_called_names_per_file: usize,
    pub(super) max_word_defs_per_file: usize,
    pub(super) max_word_defs: usize,
    pub(super) max_name_bytes: usize,
    pub(super) max_called_shown: usize,
    pub(super) parse_files: usize,
    pub(super) parse_bytes: usize,
    pub(super) per_file_parse_cap: usize,
    /// Files of the new order that get the reserve.
    pub(super) new_places: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_stored_lines: MAX_STORED_LINES,
            max_def_sites: MAX_DEF_SITES,
            max_def_sites_per_file: MAX_DEF_SITES_PER_FILE,
            def_text_max_lines: DEF_TEXT_MAX_LINES,
            def_text_max_bytes: DEF_TEXT_MAX_BYTES,
            max_context_lines: MAX_CONTEXT_LINES,
            max_called_names_per_file: MAX_CALLED_NAMES_PER_FILE,
            max_word_defs_per_file: MAX_WORD_DEFS_PER_FILE,
            max_word_defs: MAX_WORD_DEFS,
            max_name_bytes: MAX_NAME_BYTES,
            max_called_shown: MAX_CALLED_SHOWN,
            parse_files: PARSE_BUDGET_FILES,
            parse_bytes: PARSE_BUDGET_BYTES,
            per_file_parse_cap: PER_FILE_PARSE_CAP,
            new_places: NEW_ORDER_PLACES,
        }
    }
}

/// The number of threads of the scan pool: the smallest of
/// [`MAX_SCAN_THREADS`], the hardware threads and the user's
/// `RAYON_NUM_THREADS`. If the user sets none, the load of the machine selects
/// [`DEFAULT_SCAN_THREADS`] or [`BUSY_SCAN_THREADS`].
/// The answer of a query does not depend on it.
pub(in crate::cmd) fn pool_threads() -> usize {
    let available = std::thread::available_parallelism().map_or(1, usize::from);
    let limit = std::env::var("RAYON_NUM_THREADS").ok();
    bounded_threads(available, load_average(), limit.as_deref())
}

/// At least one thread. A `limit` that is zero or not a number counts as not
/// set, as in rayon itself. The machine is busy if `load` is at or above the
/// hardware threads. No `load` means not busy.
fn bounded_threads(available: usize, load: Option<f64>, limit: Option<&str>) -> usize {
    let limit = limit
        .and_then(|value| value.parse().ok())
        .filter(|&threads| threads > 0)
        .unwrap_or(match load {
            Some(load) if load >= available as f64 => BUSY_SCAN_THREADS,
            _ => DEFAULT_SCAN_THREADS,
        });
    available.min(limit).clamp(1, MAX_SCAN_THREADS)
}

/// The load average of the last minute, if the system gives one.
#[cfg(unix)]
fn load_average() -> Option<f64> {
    let mut load = [0.0];
    // SAFETY: `load` has room for the one value that the call can write.
    let written = unsafe { libc::getloadavg(load.as_mut_ptr(), 1) };
    (written == 1).then_some(load[0])
}

#[cfg(not(unix))]
fn load_average() -> Option<f64> {
    None
}

// ============================================================================
// The query and the result
// ============================================================================

/// What the scan looks for.
pub(super) enum QueryPlan {
    /// One pattern: the labelled view. The matcher is boxed, because it is
    /// much larger than the word list.
    Pattern(Box<Matcher>),
    /// Several plain words: the word view. A line matches when it holds any
    /// word.
    Words(Vec<Matcher>),
    Counted(Box<CountedWords>),
}

pub(super) struct ExactWords {
    pub(super) words: Vec<String>,
    pub(super) matchers: Vec<Matcher>,
}

pub(super) struct CountedWords {
    pub(super) matchers: Vec<Matcher>,
    pub(super) exact: Option<ExactWords>,
    /// A common prefilter for both lists. Fall back to single matchers if
    /// the union would exceed the regex size limit.
    pub(super) prefilter: Option<regex::Regex>,
}

impl CountedWords {
    fn may_match(&self, text: &str) -> bool {
        self.prefilter.as_ref().is_none_or(|re| re.is_match(text))
    }
}

/// The query and how to read hits.
pub(super) struct ScanQuery {
    pub(super) plan: QueryPlan,
    /// Original query words for the name tier; empty for a pattern.
    pub(super) words: Vec<String>,
    /// The pattern is a bare identifier: a hit inside a longer identifier is
    /// `partial`.
    pub(super) identifier: bool,
}

impl ScanQuery {
    /// Only a bare name has a whole-name test for the text of a macro block
    /// that skim did not read.
    fn counts_unread_blocks(&self) -> bool {
        matches!(self.plan, QueryPlan::Pattern(_)) && self.identifier
    }
}

/// New matches cannot spend the parse budget for exact files.
pub(super) const COUNTED_PARSE_FILES: usize = 10;
/// Bound the cost of labelling new matches independently of the exact files.
pub(super) const COUNTED_PARSE_BYTES: usize = 10 * 1024 * 1024;

/// Which definition bodies a scan keeps.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DefinitionMode {
    Ordinary,
    Unique,
    Budgeted,
}

/// What a scan needs besides the universe.
pub(super) struct ScanConfig<'a> {
    pub(super) root: &'a Path,
    pub(super) query: &'a ScanQuery,
    pub(super) limits: Limits,
    /// Context lines kept above and below each stored record (`-C`).
    pub(super) context: usize,
    /// Select the body store for this query.
    pub(super) definition_mode: DefinitionMode,
}

/// Why a scan cannot run.
#[derive(Debug)]
pub(super) enum ScanError {
    /// The root cannot be canonicalized.
    Root(std::io::Error),
    /// The thread pool cannot be built.
    Pool(String),
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScanError::Root(e) => write!(f, "cannot resolve the search root: {e}"),
            ScanError::Pool(e) => write!(f, "cannot start the scan threads: {e}"),
        }
    }
}

impl std::error::Error for ScanError {}

/// The distinct call shapes on one line. Zero means no assignment candidate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct CallShapeMask(u8);

impl CallShapeMask {
    const COUNT: usize = 1 << CallShape::ALL.len();

    fn insert(&mut self, shape: CallShape) {
        self.0 |= shape.bit();
    }

    fn fits(self, allowed: Self) -> bool {
        self.0 != 0 && self.0 & !allowed.0 == 0
    }
}

/// One stored line of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Record {
    /// 1-based line number.
    pub(super) line: u32,
    /// 1-based byte column of the match that gave the role.
    pub(super) column: u32,
    pub(super) role: Role,
    /// The enclosing declaration, `None` at the top level.
    pub(super) holder: Option<Holder>,
    /// For a `def`: the 1-based first and last line of the declaration.
    pub(super) def_lines: Option<(u32, u32)>,
    /// Name of the innermost macro invocation that exposed this definition.
    pub(super) def_macro: Option<Arc<str>>,
    /// The name line of the assigned same-file definition, if any.
    pub(super) call_def: Option<u32>,
    /// Shapes of the exact-name calls on this line.
    pub(super) call_shapes: CallShapeMask,
    /// The line, clipped to [`LINE_WIDTH_CAP`] bytes, without a trailing `\r`.
    pub(super) text: String,
    /// Bytes clipped from the end of the line.
    pub(super) truncated_bytes: u32,
    /// How many of the query words the line holds (`1` for a pattern).
    pub(super) distinct_words: u32,
}

/// A line next to a stored record, kept for `-C`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ContextLine {
    pub(super) line: u32,
    pub(super) text: String,
    pub(super) truncated_bytes: u32,
}

/// Name evidence from the existing phase-B parse, independent of line records.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct NameLinks {
    pub(super) called: Vec<CalledName>,
    pub(super) defs: Vec<WordDeclaration>,
    /// Distinct byte-bounded callee names beyond the per-file cap.
    pub(super) called_dropped: u64,
    /// Callable sites beyond the per-file or all-files cap, counted once.
    pub(super) defs_dropped: u64,
    /// Eligible callee occurrences, declaration sites and headings above the byte cap.
    pub(super) long_names: u64,
}

/// A prefix of the source lines of one definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DefBody {
    /// Exact whole source lines, with line endings intact; may be empty.
    pub(super) text: String,
    /// Source lines absent from `text`, due to either cap.
    pub(super) lines_hidden: usize,
    pub(super) text_view: DefText,
}

/// The independently bounded plain-text body. Escaping can expand a line,
/// and replacing CRLF with LF can shrink it, so the JSON cut cannot serve
/// both views. Both prefixes come from the same verified source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DefText {
    /// Escaped whole lines with LF endings.
    pub(super) text: String,
    pub(super) lines_shown: usize,
    pub(super) lines_hidden: usize,
    /// Only count escaped lines actually in `text`.
    pub(super) lines_escaped: usize,
}

/// One matched file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileScan {
    pub(super) path: PathBuf,
    pub(super) prior: FilePrior,
    /// Matching lines in the file, exact.
    pub(super) lines: u32,
    /// Matching lines of each word (word view only; empty otherwise).
    pub(super) word_lines: Vec<u32>,
    pub(super) exact: Option<ExactWordFile>,
    /// The place of the file in the new order, from 0, if it is one of the
    /// first [`NEW_ORDER_PLACES`](super::rank::NEW_ORDER_PLACES).
    pub(super) new_place: Option<usize>,
    /// The reserve of the new order paid for the parse. Today's order does not
    /// read what that parse found, and its links come after those of today.
    pub(super) reserved_parse: bool,
    /// Exact definitions already shown by the base view.
    pub(super) protected_defs: Vec<u32>,
    pub(super) counted_view: bool,
    /// Lines of `defs` that `roles` does not count as a definition. Only the
    /// exact rule can list such a line.
    pub(super) uncounted_defs: Vec<u32>,
    /// Lines of `defs` that hold no counted word, so no count has them.
    pub(super) ignored_only: Vec<u32>,
    /// The file stem holds a query word, computed once in phase A.
    pub(super) name_hit: bool,
    /// `None` when the file has labels; the reason when it has none.
    pub(super) unlabelled: Option<Unlabelled>,
    /// The Markdown parse discarded its section ranges, but kept its labels.
    pub(super) markdown_sections_not_shown: bool,
    /// Exact role counts over all matching lines. Empty after a counts-only
    /// scan.
    pub(super) roles: RoleCounts,
    /// Exact assigned call-line count, including lines without a stored record.
    pub(super) assigned_calls: u32,
    /// Call lines per shape mask, including lines outside the stored quota.
    pub(super) call_shape_counts: [u32; CallShapeMask::COUNT],
    pub(super) links: NameLinks,
    /// Word-view declaration or heading from the verified parse, with at least two words.
    pub(super) best_declaration: Option<BestDeclaration>,
    /// Name evidence is independent of the definition or heading pointer.
    pub(super) best_name: Option<BestDeclaration>,
    /// One more definition for the word view to point to, chosen with body words.
    pub(super) added_place: Option<BestDeclaration>,
    /// Another definition with at least two counted words, which needs none in
    /// its name. It is clear of the winners and of the added place.
    pub(super) extra_place: Option<BestDeclaration>,
    /// A declaration line without a literal hit is not an occurrence.
    pub(super) unmatched_name_line: Option<(String, u32)>,
    /// Unfiltered definition-name evidence for rank, even without a selected definition.
    pub(super) rank_name_words: usize,
    /// Definition lines, up to [`Limits::max_def_sites_per_file`].
    pub(super) defs: Vec<Record>,
    /// Matching declarations in the verified parse, only counted for `--def`.
    pub(super) def_declarations: u64,
    /// Unread brace invocations with a whole-name match in the verified source.
    pub(super) macro_blocks_not_read: usize,
    pub(super) def_body: Option<DefBody>,
    /// Other stored lines, in line order.
    pub(super) records: Vec<Record>,
    /// Context lines of the stored records, in line order, no line a record.
    pub(super) context: Vec<ContextLine>,
}

impl FileScan {
    /// A file with no line and no count. A test sets the fields that it needs.
    #[cfg(test)]
    pub(super) fn fixture(path: impl Into<PathBuf>, prior: FilePrior) -> Self {
        Self {
            path: path.into(),
            prior,
            lines: 0,
            word_lines: Vec::new(),
            exact: None,
            new_place: None,
            reserved_parse: false,
            protected_defs: Vec::new(),
            counted_view: false,
            uncounted_defs: Vec::new(),
            ignored_only: Vec::new(),
            name_hit: false,
            unlabelled: None,
            markdown_sections_not_shown: false,
            roles: RoleCounts::default(),
            assigned_calls: 0,
            call_shape_counts: Default::default(),
            links: NameLinks::default(),
            best_declaration: None,
            best_name: None,
            added_place: None,
            extra_place: None,
            unmatched_name_line: None,
            rank_name_words: 0,
            defs: Vec::new(),
            def_declarations: 0,
            macro_blocks_not_read: 0,
            def_body: None,
            records: Vec::new(),
            context: Vec::new(),
        }
    }

    /// A cut that removes the only definition must also remove its assignments,
    /// including the exact count of call lines beyond the stored-line quota.
    fn clear_call_assignments(&mut self) {
        for record in &mut self.records {
            record.call_def = None;
            record.call_shapes = CallShapeMask::default();
        }
        self.assigned_calls = 0;
        self.call_shape_counts.fill(0);
    }

    /// The text of `line` if the file stored it as a record, a definition or a
    /// context line.
    #[cfg(test)]
    pub(super) fn text_of(&self, line: u32) -> Option<(&str, u32)> {
        let record = self
            .defs
            .iter()
            .chain(&self.records)
            .find(|r| r.line == line)
            .map(|r| (r.text.as_str(), r.truncated_bytes));
        record.or_else(|| {
            self.context
                .iter()
                .find(|c| c.line == line)
                .map(|c| (c.text.as_str(), c.truncated_bytes))
        })
    }
}

/// What the scan read and parsed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Cost {
    /// Files read in phase A: the searched files.
    pub(super) files_read: u64,
    pub(super) bytes_read: u64,
    /// Files a parse was started on in phase B.
    pub(super) files_parsed: u64,
    pub(super) bytes_parsed: u64,
}

/// What the scan could label.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ParseStats {
    /// A matched file was left unparsed because the files or bytes of the parse
    /// budget, or of the reserve for counted word matches, were spent.
    pub(super) budget_hit: bool,
    /// Matched files with no labels, for any reason.
    pub(super) unlabelled_files: u64,
    pub(super) by_reason: BTreeMap<Unlabelled, u64>,
}

/// The caps that cut lines from a result. The scan sets each flag where the cut
/// happens, so the output does not need to guess the cause from the totals.
/// Context lines have no flag: [`ScanOutput::context_hidden`] counts the lines
/// the context cap cut.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct CapsHit {
    /// The stored-line quota left a matching line without a record.
    pub(super) stored_lines: bool,
    /// The per-file cap dropped a definition line.
    pub(super) file_defs: bool,
    /// The cap over all files dropped a definition line.
    pub(super) all_defs: bool,
    /// Distinct callee names past the per-file cap.
    pub(super) called_names: bool,
    /// Word declaration sites past the per-file cap.
    pub(super) file_word_defs: bool,
    /// Word declaration sites past the all-files cap.
    pub(super) all_word_defs: bool,
    /// Eligible names past the byte cap.
    pub(super) name_bytes: bool,
}

impl CapsHit {
    fn merge(&mut self, other: CapsHit) {
        self.stored_lines |= other.stored_lines;
        self.file_defs |= other.file_defs;
        self.all_defs |= other.all_defs;
        self.called_names |= other.called_names;
        self.file_word_defs |= other.file_word_defs;
        self.all_word_defs |= other.all_word_defs;
        self.name_bytes |= other.name_bytes;
    }
}

/// Why a retained site has no whole body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BodyOmission {
    TooManyLines,
    TooManyBytes,
    FileCap,
}

/// A whole escaped view. Sites that start on the same line can share its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WholeDefText {
    text: Arc<str>,
    end: usize,
    pub(super) lines_escaped: usize,
}

impl WholeDefText {
    #[cfg(test)]
    pub(super) fn fixture(text: &str) -> Self {
        Self {
            text: Arc::from(text),
            end: text.len(),
            lines_escaped: 0,
        }
    }

    pub(super) fn as_str(&self) -> &str {
        &self.text[..self.end]
    }
}

/// One retained definition and its body or omission reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DefinitionSite {
    pub(super) path: PathBuf,
    pub(super) name: String,
    pub(super) first_line: u32,
    pub(super) last_line: u32,
    pub(super) word_count: usize,
    pub(super) name_words: usize,
    pub(super) name_count: usize,
    pub(super) comment_answer: bool,
    /// Query words supplied only by the comment, in query order.
    pub(super) doc_words: Vec<String>,
    pub(super) doc_limited: bool,
    pub(super) body: Result<WholeDefText, BodyOmission>,
    /// The 1-based matching lines in the range of a stored body, in order. Empty
    /// for a query that is not a list of words.
    pub(super) match_lines: Vec<u32>,
}

/// Budget sites in final order. `ScanOutput::parse` counts files without labels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct BudgetDefinitions {
    pub(super) sites: Vec<DefinitionSite>,
    pub(super) weaker_sites: usize,
    pub(super) file_site_cap: usize,
    pub(super) global_site_cap: usize,
}

/// The result of a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScanOutput {
    pub(super) budget_definitions: BudgetDefinitions,
    /// The matched files, in path order.
    pub(super) files: Vec<FileScan>,
    /// Exact matches with no counted hit. They are not rows and give no name
    /// links. The exact rank reads them.
    pub(super) link_only: Vec<FileScan>,
    pub(super) counted_words: bool,
    /// The scan counted unread macro blocks, so a count of 0 is a fact.
    pub(super) counted_unread_blocks: bool,
    /// Files read and admitted.
    pub(super) searched_files: u64,
    pub(super) left_out: LeftOutCounts,
    pub(super) cost: Cost,
    pub(super) parse: ParseStats,
    /// The caps that cut lines. None after a counts-only scan.
    pub(super) caps: CapsHit,
    /// Context lines that were wanted and not kept because of the cap.
    pub(super) context_hidden: u64,
}

impl ScanOutput {
    /// Matching lines over all files.
    pub(super) fn total_lines(&self) -> u64 {
        self.files.iter().map(|f| u64::from(f.lines)).sum()
    }

    /// Lines kept as records or definitions.
    #[cfg(test)]
    pub(super) fn listed_lines(&self) -> u64 {
        self.files
            .iter()
            .map(|f| (f.defs.len() + f.records.len()) as u64)
            .sum()
    }
}

// ============================================================================
// Lines
// ============================================================================

/// The lines of `text`: `(1-based number, byte offset, line)`. Lines split on
/// `\n` only, a `\r` stays in the line, a final `\n` ends the last line and
/// does not start another, and an empty text has no line.
pub(super) fn numbered_lines(text: &str) -> impl Iterator<Item = (u32, usize, &str)> {
    matching_lines(text, None)
}

/// The [`numbered_lines`] of `text` that `pattern` matches; all of them with no
/// pattern. One search goes over all lines between two matches, so they cost
/// little. No match of `pattern` can hold a line end.
fn matching_lines<'a>(
    text: &'a str,
    pattern: Option<&'a regex::Regex>,
) -> impl Iterator<Item = (u32, usize, &'a str)> {
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let mut number = 0u32;
    std::iter::from_fn(move || {
        if pos >= bytes.len() {
            return None;
        }
        let start = match pattern {
            Some(pattern) => {
                let hit = pattern.find_at(text, pos)?.start();
                let start = memchr::memrchr(b'\n', &bytes[pos..hit]).map_or(pos, |i| pos + i + 1);
                let passed = memchr::memchr_iter(b'\n', &bytes[pos..start]).count();
                number = number.saturating_add(u32_or_max(passed));
                start
            }
            None => pos,
        };
        let end = memchr::memchr(b'\n', &bytes[start..]).map_or(bytes.len(), |i| start + i);
        pos = end + 1;
        number = number.saturating_add(1);
        Some((number, start, &text[start..end]))
    })
}

/// Clip `line` for storage: drop one trailing `\r`, then cut at `width` bytes
/// on a character boundary. Returns the text and the bytes cut.
pub(in crate::cmd) fn clip_line(line: &str, width: usize) -> (String, u32) {
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.len() <= width {
        return (line.to_owned(), 0);
    }
    let mut end = width;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let hidden = u32::try_from(line.len() - end).unwrap_or(u32::MAX);
    (line[..end].to_owned(), hidden)
}

fn u32_or_max(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

// ============================================================================
// Phase A
// ============================================================================

/// What phase A keeps of one matched file.
#[derive(Debug, Clone)]
struct Matched {
    /// Index into the candidate list.
    candidate: usize,
    len: usize,
    digest: u64,
    lines: u32,
    word_lines: Vec<u32>,
    /// Lines of each counted word with a hit at the start of a word part.
    /// Empty for the other plans.
    part_lines: Vec<u32>,
    /// The place in the new order, from 0.
    new_place: Option<usize>,
    name_hit: bool,
    keyword_line: bool,
    exact: Option<ExactWordFile>,
    prior: FilePrior,
}

enum Outcome {
    Searched {
        bytes: usize,
        matched: Option<Matched>,
    },
    LeftOut(LeftOut),
}

/// The result of phase A: the counts, and what phase B needs to label.
pub(super) struct Counted<'a> {
    config: &'a ScanConfig<'a>,
    candidates: Vec<Candidate>,
    containment: Containment,
    pool: rayon::ThreadPool,
    matched: Vec<Matched>,
    searched_files: u64,
    bytes_read: u64,
    left_out: LeftOutCounts,
}

/// Run phase A over `listing`.
///
/// # Errors
///
/// [`ScanError`] when the root cannot be resolved or the pool cannot start.
pub(super) fn count<'a>(
    config: &'a ScanConfig<'a>,
    listing: Listing,
) -> Result<Counted<'a>, ScanError> {
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(pool_threads())
        .build()
        .map_err(|e| ScanError::Pool(e.to_string()))?;
    let Listing {
        candidates,
        left_out: listed_out,
    } = listing;
    let containment = Containment::new(config.root, &candidates, &pool).map_err(ScanError::Root)?;

    let outcomes: Vec<Outcome> = pool.install(|| {
        candidates
            .par_iter()
            .enumerate()
            .map(|(index, candidate)| phase_a_file(index, candidate, &containment, config.query))
            .collect()
    });

    let mut left_out = listed_out;
    let mut matched = Vec::new();
    let (mut searched_files, mut bytes_read) = (0u64, 0u64);
    for outcome in outcomes {
        match outcome {
            Outcome::Searched { bytes, matched: m } => {
                searched_files += 1;
                bytes_read += bytes as u64;
                matched.extend(m);
            }
            Outcome::LeftOut(reason) => left_out.add(reason),
        }
    }
    if matches!(config.query.plan, QueryPlan::Counted(_)) {
        mark_new_order(
            &mut matched,
            &candidates,
            searched_files,
            config.limits.new_places,
        );
    }
    Ok(Counted {
        config,
        candidates,
        containment,
        pool,
        matched,
        searched_files,
        bytes_read,
        left_out,
    })
}

/// Give the first `places` files of the new order their place.
fn mark_new_order(
    matched: &mut [Matched],
    candidates: &[Candidate],
    searched_files: u64,
    places: usize,
) {
    let inputs: Vec<_> = matched
        .iter()
        .map(|m| PartStartInput {
            path: &candidates[m.candidate].rel,
            prior: m.prior,
            counts: &m.part_lines,
        })
        .collect();
    let order = rank_part_starts(&inputs, searched_files);
    for (place, index) in order.into_iter().take(places).enumerate() {
        matched[index].new_place = Some(place);
    }
}

fn phase_a_file(
    index: usize,
    candidate: &Candidate,
    containment: &Containment,
    query: &ScanQuery,
) -> Outcome {
    let text = match containment.read(candidate) {
        Read::Text(text) => text,
        Read::LeftOut(reason) => return Outcome::LeftOut(reason),
    };
    let lang = Language::from_path(&candidate.rel);
    let found = match_file(&text, query, lang);
    let matched = (found.lines > 0 || found.exact.is_some()).then(|| Matched {
        candidate: index,
        len: text.len(),
        digest: digest(&text),
        lines: found.lines,
        word_lines: found.word_lines,
        part_lines: found.part_lines,
        new_place: None,
        name_hit: file_name_hit(&candidate.rel, &query.words),
        keyword_line: found.keyword_line,
        exact: found.exact.map(|mut exact| {
            if let QueryPlan::Counted(words) = &query.plan
                && let Some(typed) = &words.exact
            {
                exact.name_hit = file_name_hit(&candidate.rel, &typed.words);
            }
            exact
        }),
        prior: file_prior(&candidate.rel, &text),
    });
    Outcome::Searched {
        bytes: text.len(),
        matched,
    }
}

/// Compare two reads of the same file in one scan. The digest is not a stable file ID.
/// It does not resist deliberate collisions. Do not use it to prove that two texts
/// are equal if another party controls the text.
pub(in crate::cmd) fn digest(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(text.as_bytes());
    hasher.finish()
}

/// Phase-A counts and phase-B rank evidence under the exact rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ExactWordFile {
    lines: u32,
    counts: Vec<u32>,
    name_hit: bool,
    def_words: usize,
    /// The link prefixes that belong to the exact scan.
    pub(super) called: usize,
    pub(super) defs: usize,
}

impl ExactWordFile {
    pub(super) fn input<'a>(&'a self, path: &'a Path, prior: FilePrior) -> WordInput<'a> {
        WordInput {
            path,
            prior,
            counts: &self.counts,
            def_words: self.def_words,
            name_hit: self.name_hit,
        }
    }
}

struct FileMatch {
    lines: u32,
    word_lines: Vec<u32>,
    part_lines: Vec<u32>,
    keyword_line: bool,
    exact: Option<ExactWordFile>,
}

/// Count the matching lines of `text`.
fn match_file(text: &str, query: &ScanQuery, lang: Option<Language>) -> FileMatch {
    let keywords = lang.map_or(&[][..], declaration_keywords);
    let mut found = FileMatch {
        lines: 0,
        word_lines: Vec::new(),
        part_lines: Vec::new(),
        keyword_line: false,
        exact: None,
    };
    let note_keyword = |matcher: &Matcher, line: &str, found: &mut FileMatch| {
        if !found.keyword_line
            && let Some(first) = matcher.matches(line).next()
        {
            found.keyword_line = has_declaration_keyword(&line[..first.start], keywords);
        }
    };
    match &query.plan {
        QueryPlan::Pattern(matcher) => {
            if !matcher.text_may_match(text) {
                return found;
            }
            for (_, _, line) in numbered_lines(text) {
                if matcher.is_match(line) {
                    found.lines = found.lines.saturating_add(1);
                    note_keyword(matcher, line, &mut found);
                }
            }
        }
        QueryPlan::Words(words) => {
            let active: Vec<(usize, &Matcher)> = words
                .iter()
                .enumerate()
                .filter(|(_, m)| m.text_may_match(text))
                .collect();
            found.word_lines = vec![0; words.len()];
            if active.is_empty() {
                return found;
            }
            for (_, _, line) in numbered_lines(text) {
                let mut hit: Option<&Matcher> = None;
                for &(w, matcher) in &active {
                    if matcher.is_match(line) {
                        found.word_lines[w] = found.word_lines[w].saturating_add(1);
                        hit.get_or_insert(matcher);
                    }
                }
                if let Some(matcher) = hit {
                    found.lines = found.lines.saturating_add(1);
                    note_keyword(matcher, line, &mut found);
                }
            }
        }
        QueryPlan::Counted(words) => {
            found.word_lines = vec![0; words.matchers.len()];
            if !words.may_match(text) {
                return found;
            }
            found.part_lines = vec![0; words.matchers.len()];
            let exact = words.exact.as_ref().map(|group| {
                let active: Vec<_> = group
                    .matchers
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.text_may_match(text))
                    .collect();
                (
                    active,
                    ExactWordFile {
                        lines: 0,
                        counts: vec![0; group.matchers.len()],
                        name_hit: false,
                        def_words: 0,
                        called: 0,
                        defs: 0,
                    },
                )
            });
            let mut exact = exact.filter(|(active, _)| !active.is_empty());
            for (_, _, line) in matching_lines(text, words.prefilter.as_ref()) {
                let mut hit = false;
                let counts = found.word_lines.iter_mut().zip(&mut found.part_lines);
                for ((count, parts), matcher) in counts.zip(&words.matchers) {
                    let word = matcher.word_hit(line);
                    if word != WordHit::None {
                        *count = count.saturating_add(1);
                        hit = true;
                    }
                    if word == WordHit::PartStart {
                        *parts = parts.saturating_add(1);
                    }
                }
                found.lines = found.lines.saturating_add(u32::from(hit));
                if let Some((active, exact)) = &mut exact {
                    let mut hit = false;
                    for &(index, matcher) in active.iter() {
                        // Exact matchers have a byte finder and no boundary rule.
                        if matcher.text_may_match(line) {
                            exact.counts[index] = exact.counts[index].saturating_add(1);
                            hit = true;
                        }
                    }
                    exact.lines = exact.lines.saturating_add(u32::from(hit));
                }
            }
            found.exact = exact
                .map(|(_, counts)| counts)
                .filter(|exact| exact.lines != 0);
        }
    }
    found
}

// ============================================================================
// Between the phases: parse order, budget, quotas
// ============================================================================

/// What phase B does with one matched file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plan {
    /// Parse it for labels.
    Parse,
    /// No grammar: every hit is `text`, no parse.
    Text,
    /// No labels, for this reason.
    Skip(Unlabelled),
}

/// How phase B picks the line records of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Select {
    /// The first lines of the file.
    First,
    /// The lines with the most distinct words, earliest first.
    BestWords,
}

struct Job {
    /// Index into `Counted::matched`.
    matched: usize,
    plan: Plan,
    record_quota: usize,
    extra_records: usize,
    /// The reserve of the new order pays for the parse.
    reserved_parse: bool,
    /// Today's quotas give the file no line, so its context lines take what
    /// the other files leave.
    context_last: bool,
}

/// The matched files in parse order, with the plan and the record quota of
/// each. The quota counts every matching line of a file, definitions included:
/// phase A cannot tell them apart, and the definitions have caps of their own.
fn plan_jobs(counted: &Counted<'_>) -> (Vec<Job>, bool) {
    let limits = &counted.config.limits;
    let matched = &counted.matched;
    let path = |m: &Matched| counted.candidates[m.candidate].rel.as_path();

    let word_group = |exact: bool| -> Vec<_> {
        matched
            .iter()
            .enumerate()
            .filter_map(|(index, m)| {
                let input = if exact {
                    m.exact.as_ref()?.input(path(m), m.prior)
                } else {
                    WordInput {
                        path: path(m),
                        prior: m.prior,
                        counts: &m.word_lines,
                        def_words: 0,
                        name_hit: m.name_hit,
                    }
                };
                Some((index, input))
            })
            .collect()
    };
    let mut jobs = Vec::with_capacity(matched.len());
    let mut stored_left = limits.max_stored_lines;
    let mut quota = ParseQuota {
        files: limits.parse_files,
        bytes: limits.parse_bytes,
        file_cap: limits.per_file_parse_cap,
        spent: Unlabelled::Budget,
    };
    match &counted.config.query.plan {
        QueryPlan::Pattern(_) => {
            let mut order: Vec<_> = (0..matched.len()).collect();
            order.sort_by_key(|&index| {
                let m = &matched[index];
                (m.prior, !m.keyword_line, Reverse(m.lines), path(m))
            });
            for index in order {
                let m = &matched[index];
                let wanted = m.lines as usize;
                jobs.push(make_job(
                    index,
                    m,
                    path(m),
                    wanted,
                    &mut quota,
                    &mut stored_left,
                ));
            }
        }
        QueryPlan::Counted(words) if words.exact.is_some() => {
            jobs = plan_word_group(
                &word_group(true),
                counted,
                &mut quota,
                &mut stored_left,
                true,
            );
            for job in &mut jobs {
                let wanted = word_record_count(matched[job.matched].lines);
                job.extra_records = wanted.saturating_sub(job.record_quota).min(stored_left);
                stored_left -= job.extra_records;
            }
            let mut reserve = ParseQuota {
                files: COUNTED_PARSE_FILES,
                bytes: COUNTED_PARSE_BYTES,
                spent: Unlabelled::CountedBudget,
                ..quota
            };
            let mut new = word_group(false);
            new.retain(|(i, _)| matched[*i].exact.is_none());
            jobs.extend(plan_word_group(
                &new,
                counted,
                &mut reserve,
                &mut stored_left,
                false,
            ));
        }
        QueryPlan::Words(_) | QueryPlan::Counted(_) => {
            jobs = plan_word_group(
                &word_group(false),
                counted,
                &mut quota,
                &mut stored_left,
                false,
            );
        }
    }
    reserve_new_order(&mut jobs, matched);
    let budget_hit = jobs.iter().any(|job| spent_budget(job.plan));
    (jobs, budget_hit)
}

fn spent_budget(plan: Plan) -> bool {
    matches!(
        plan,
        Plan::Skip(Unlabelled::Budget | Unlabelled::CountedBudget)
    )
}

/// Give each file of the new order a parse and two lines, after all the
/// allocations of today and with nothing taken from them. A parsed file is at
/// most [`PER_FILE_PARSE_CAP`], so ten places cost at most 10 files, 10 MiB
/// and 20 lines.
fn reserve_new_order(jobs: &mut [Job], matched: &[Matched]) {
    for job in jobs {
        let m = &matched[job.matched];
        if m.new_place.is_none() {
            continue;
        }
        if spent_budget(job.plan) {
            job.plan = Plan::Parse;
            job.reserved_parse = true;
        }
        let today = job.record_quota + job.extra_records;
        let missing = word_record_count(m.lines).saturating_sub(today);
        job.context_last = today == 0;
        // The first pass of an exact file keeps the lines of today's view, so
        // its new lines go to the counted pass.
        if m.exact.is_some() {
            job.extra_records += missing;
        } else {
            job.record_quota += missing;
        }
    }
}

struct ParseQuota {
    files: usize,
    bytes: usize,
    file_cap: usize,
    /// The reason of a file that this quota has no room for.
    spent: Unlabelled,
}

impl ParseQuota {
    fn take(&mut self, m: &Matched, rel: &Path) -> Plan {
        match Language::from_path(rel) {
            None => Plan::Text,
            Some(_) if m.len > self.file_cap => Plan::Skip(Unlabelled::ParseCap),
            Some(_) if self.files == 0 || m.len > self.bytes => Plan::Skip(self.spent),
            Some(_) => {
                self.files -= 1;
                self.bytes -= m.len;
                Plan::Parse
            }
        }
    }
}

fn make_job(
    index: usize,
    m: &Matched,
    path: &Path,
    wanted: usize,
    quota: &mut ParseQuota,
    stored_left: &mut usize,
) -> Job {
    let record_quota = wanted.min(*stored_left);
    *stored_left -= record_quota;
    Job {
        matched: index,
        plan: quota.take(m, path),
        record_quota,
        extra_records: 0,
        reserved_parse: false,
        context_last: false,
    }
}

fn word_record_count(lines: u32) -> usize {
    (lines as usize).min(WORD_VIEW_BEST_LINES)
}

fn plan_word_group(
    group: &[(usize, WordInput<'_>)],
    counted: &Counted<'_>,
    quota: &mut ParseQuota,
    stored_left: &mut usize,
    exact: bool,
) -> Vec<Job> {
    let (indices, inputs): (Vec<_>, Vec<_>) = group.iter().copied().unzip();
    let allowance = *stored_left;
    let wanted = |m: &Matched| {
        word_record_count(if exact {
            m.exact.as_ref().map_or(0, |e| e.lines)
        } else {
            m.lines
        })
    };
    let mut jobs: Vec<_> = rank_words(&inputs)
        .into_iter()
        .map(|r| {
            let index = indices[r.index];
            let m = &counted.matched[index];
            make_job(
                index,
                m,
                inputs[r.index].path,
                wanted(m),
                quota,
                stored_left,
            )
        })
        .collect();
    if *stored_left == 0 {
        reserve_word_page(
            &mut jobs,
            &inputs,
            &indices,
            &counted.matched,
            allowance,
            wanted,
        );
    }
    jobs
}

/// Reserve records before phase B. Only a parsed file can rise due to a
/// definition, and that promotion can displace an initial head file into the
/// tail. Hold both initial ranks' candidates before spending the rest.
fn reserve_word_page(
    jobs: &mut [Job],
    inputs: &[WordInput<'_>],
    indices: &[usize],
    matched: &[Matched],
    cap: usize,
    wanted: impl Fn(&Matched) -> usize,
) {
    if jobs
        .iter()
        .all(|job| job.record_quota == wanted(&matched[job.matched]))
    {
        return;
    }
    let mut priority = vec![None; matched.len()];
    for (rank, file) in rank_word_view(inputs)
        .into_iter()
        .take(WORD_VIEW_DEFAULT_LIMIT + super::rank::WORD_VIEW_HEAD)
        .enumerate()
    {
        priority[indices[file.index]] = Some(rank);
    }
    for (rank, job) in jobs.iter().take(WORD_VIEW_DEFAULT_LIMIT).enumerate() {
        priority[job.matched]
            .get_or_insert(rank + WORD_VIEW_DEFAULT_LIMIT + super::rank::WORD_VIEW_HEAD);
    }
    let mut by_priority: Vec<_> = jobs.iter_mut().collect();
    by_priority.sort_by_key(|job| {
        (
            priority[job.matched].unwrap_or(usize::MAX),
            job.plan != Plan::Parse,
        )
    });
    let mut remaining = cap;
    for job in by_priority {
        job.record_quota = wanted(&matched[job.matched]).min(remaining);
        remaining -= job.record_quota;
    }
}

// ============================================================================
// Phase B
// ============================================================================

/// Counts phase A made, as a scan result with no labels and no records.
impl Counted<'_> {
    /// Finish a counts-only scan: no phase B, no roles.
    pub(super) fn into_counts(self) -> ScanOutput {
        let mut files: Vec<FileScan> = self
            .matched
            .iter()
            .filter(|m| m.lines > 0)
            .map(|m| {
                file_scan(
                    &self.candidates[m.candidate],
                    m,
                    None,
                    RoleCounts::default(),
                )
            })
            .collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        ScanOutput {
            budget_definitions: BudgetDefinitions::default(),
            files,
            link_only: Vec::new(),
            counted_words: matches!(self.config.query.plan, QueryPlan::Counted(_)),
            counted_unread_blocks: false,
            searched_files: self.searched_files,
            left_out: self.left_out,
            cost: Cost {
                files_read: self.searched_files,
                bytes_read: self.bytes_read,
                ..Cost::default()
            },
            parse: ParseStats::default(),
            caps: CapsHit::default(),
            context_hidden: 0,
        }
    }

    /// Run phase B over `jobs`: the results are in parse order.
    ///
    /// Without `-C` every file runs at once. With `-C` the files run in waves
    /// of at most [`MAX_SCAN_THREADS`], and after each wave the context budget
    /// is spent on the files of the wave in parse order. The budget goes to the
    /// lines each file needs, which are known only once it has its records, so
    /// a file that needs few lines leaves the rest to the files after it. A
    /// wave holds the text of its files, so that memory is at most
    /// [`MAX_SCAN_THREADS`] files.
    fn run_jobs(
        &self,
        jobs: &[Job],
        read: &(impl Fn(&Containment, &Candidate) -> Read + Sync),
    ) -> Vec<Labelled> {
        let context = self.config.context;
        let wave = if context == 0 {
            jobs.len().max(1)
        } else {
            MAX_SCAN_THREADS
        };
        let mut context_left = self.config.limits.max_context_lines;
        let mut results = Vec::with_capacity(jobs.len());
        // At most one for each place of the new order, so at most ten texts
        // are held past their wave.
        let mut last = Vec::new();
        for jobs in jobs.chunks(wave) {
            let labelled: Vec<Labelled> = self.pool.install(|| {
                jobs.par_iter()
                    .map(|job| phase_b_file(job, self, read))
                    .collect()
            });
            for (job, mut result) in jobs.iter().zip(labelled) {
                if job.context_last {
                    last.push(results.len());
                } else {
                    result.keep_context(context, &mut context_left);
                }
                results.push(result);
            }
        }
        for index in last {
            results[index].keep_context(context, &mut context_left);
        }
        results
    }

    /// The number of threads that the pool started.
    pub(super) fn threads(&self) -> usize {
        self.pool.current_num_threads()
    }

    /// Run phase B: label the matched files and keep the line records.
    pub(super) fn label(self) -> ScanOutput {
        self.label_with_read(Containment::read)
    }

    /// Use the same reader for each phase-B job. The test reader can change
    /// its fixture just after a read without a race between threads.
    fn label_with_read(self, read: impl Fn(&Containment, &Candidate) -> Read + Sync) -> ScanOutput {
        let (jobs, budget_hit) = plan_jobs(&self);
        let mut results = self.run_jobs(&jobs, &read);

        let mut parse = ParseStats {
            budget_hit,
            ..ParseStats::default()
        };
        let mut cost = Cost {
            files_read: self.searched_files,
            bytes_read: self.bytes_read,
            ..Cost::default()
        };
        let mut context_hidden = 0u64;
        let mut caps = CapsHit::default();
        let mut defs_kept = 0usize;
        let mut word_defs_kept = 0usize;
        let mut files = Vec::with_capacity(results.len());
        let mut definitions = Vec::new();
        // The reserve's files spend the shared definition budgets after all
        // others. The sort is stable: the rest keeps the parse order.
        results.sort_by_key(|r| r.file.reserved_parse);
        // Exact results spend the definition budget before any counted result.
        for result in results
            .iter_mut()
            .filter(|r| r.file.exact.is_some() && !r.file.reserved_parse)
        {
            caps.all_defs |= limit_definitions(
                &mut result.file,
                self.config.limits.max_def_sites,
                &mut defs_kept,
            );
        }
        let mut link_only = Vec::new();
        for mut result in results {
            if let Some(sites) = result.budget_definitions.take() {
                definitions.push((files.len(), sites));
            }
            // Today's order and the links of the exact group do not read what the
            // reserve parsed: that keeps the list of today as it was.
            let reserved = result.file.reserved_parse;
            if !reserved && let Some(exact) = &mut result.file.exact {
                exact.def_words = result.file.rank_name_words;
            }
            if reserved || result.file.exact.is_none() {
                caps.all_defs |= limit_definitions(
                    &mut result.file,
                    self.config.limits.max_def_sites,
                    &mut defs_kept,
                );
            }
            if let Some(counted) = result.counted.take() {
                caps.merge(merge_counted_file(
                    &mut result.file,
                    counted,
                    self.config.limits,
                    &mut defs_kept,
                ));
            }
            // Count each site at its cut, after the per-file cap, in parse order.
            let links = &mut result.file.links;
            let room = self
                .config
                .limits
                .max_word_defs
                .saturating_sub(word_defs_kept);
            if links.defs.len() > room {
                caps.all_word_defs = true;
                links.defs_dropped += (links.defs.len() - room) as u64;
                links.defs.truncate(room);
            }
            word_defs_kept += links.defs.len();
            if !reserved && let Some(exact) = &mut result.file.exact {
                exact.called = links.called.len();
                exact.defs = links.defs.len();
            }
            if reserved {
                result.file.rank_name_words = 0;
            }
            caps.merge(result.caps);
            if let Some(bytes) = result.parsed_bytes {
                cost.files_parsed += 1;
                cost.bytes_parsed += bytes as u64;
            }
            if result.file.lines == 0 {
                // A name that holds a counted word puts that word on its line.
                debug_assert!(links_are_empty(&result.file.links));
                link_only.push(result.file);
                continue;
            }
            if let Some(reason) = result.file.unlabelled {
                parse.unlabelled_files += 1;
                *parse.by_reason.entry(reason).or_insert(0) += 1;
            }
            context_hidden += result.context_hidden;
            files.push(result.file);
        }
        let budget_definitions = merge_budget_definitions(&files, definitions, self.config);
        files.sort_by(|a, b| a.path.cmp(&b.path));
        ScanOutput {
            budget_definitions,
            files,
            link_only,
            counted_words: matches!(self.config.query.plan, QueryPlan::Counted(_)),
            counted_unread_blocks: self.config.query.counts_unread_blocks(),
            searched_files: self.searched_files,
            left_out: self.left_out,
            cost,
            parse,
            caps,
            context_hidden,
        }
    }
}

/// Preserve the same definition line as the base cap when a file straddles it.
fn limit_definitions(file: &mut FileScan, cap: usize, used: &mut usize) -> bool {
    let room = cap.saturating_sub(*used);
    let cut = file.defs.len() > room;
    if cut {
        if room > 0
            && let Some(best) = &file.best_declaration
            && let Some(index) = file.defs[room..]
                .iter()
                .position(|r| r.line == best.site.line)
        {
            file.defs.swap(room - 1, room + index);
        }
        file.defs.truncate(room);
        file.def_body = None;
        file.clear_call_assignments();
    }
    *used += file.defs.len();
    cut
}

/// Whether the name winner of the counted scan replaces the one of the exact scan.
fn takes_counted_name(exact: Option<&BestDeclaration>, counted: Option<&BestDeclaration>) -> bool {
    exact.is_none_or(|old| counted.is_some_and(|new| old.site == new.site))
}

/// The winners that a file shows after its two scans are merged: the best
/// declaration and the best name.
fn merged_winners<'a>(
    exact: &'a FileScan,
    counted: &'a FileScan,
) -> (Option<&'a BestDeclaration>, Option<&'a BestDeclaration>) {
    let (old, new) = (exact.best_name.as_ref(), counted.best_name.as_ref());
    (
        exact
            .best_declaration
            .as_ref()
            .or(counted.best_declaration.as_ref()),
        if takes_counted_name(old, new) {
            new
        } else {
            old
        },
    )
}

fn merge_counted_file(
    file: &mut FileScan,
    mut counted: FileScan,
    limits: Limits,
    used_defs: &mut usize,
) -> CapsHit {
    file.protected_defs = best_word_lines(file)
        .into_iter()
        .filter(|r| r.role == Role::Def)
        .map(|r| r.line)
        .collect();
    file.counted_view = true;
    file.rank_name_words = counted.rank_name_words;
    file.roles = counted.roles;
    for record in &mut counted.records {
        if let Some(exact) = file.records.iter_mut().find(|r| r.line == record.line) {
            exact.distinct_words = record.distinct_words;
            std::mem::swap(record, exact);
        }
    }
    file.records = counted.records;
    if file.best_declaration.is_none() {
        file.best_declaration = counted.best_declaration;
    }
    if takes_counted_name(file.best_name.as_ref(), counted.best_name.as_ref()) {
        file.best_name = counted.best_name;
        file.unmatched_name_line = counted.unmatched_name_line;
    }
    // Chosen beside the merged winners, so the counted scan holds both places.
    file.added_place = counted.added_place;
    file.extra_place = counted.extra_place;
    // Exact definitions already occupy their slots. Use their label on a
    // shared line and spend only the remaining slots on new definitions.
    for exact in &mut file.defs {
        exact.distinct_words = 0;
    }
    counted.defs.retain(|record| {
        if let Some(exact) = file.defs.iter_mut().find(|r| r.line == record.line) {
            exact.distinct_words = record.distinct_words;
            false
        } else {
            true
        }
    });
    file.records.retain(|record| {
        if let Some(exact) = file.defs.iter_mut().find(|r| r.line == record.line) {
            exact.distinct_words = record.distinct_words;
            false
        } else {
            true
        }
    });
    let file_room = limits
        .max_def_sites_per_file
        .saturating_sub(file.defs.len());
    let whole_room = limits.max_def_sites.saturating_sub(*used_defs);
    let caps = CapsHit {
        file_defs: counted.defs.len() > file_room,
        all_defs: counted.defs.len().min(file_room) > whole_room,
        ..CapsHit::default()
    };
    counted.defs.truncate(file_room.min(whole_room));
    *used_defs += counted.defs.len();
    file.defs.extend(counted.defs);
    caps
}

impl FileScan {
    /// Whether the second pass writes the role counts, so the first pass needs
    /// none. That is the first pass of an exact file. A file with no counted
    /// line has no second pass: it is `link_only`, and no output reads its role
    /// counts.
    fn roles_replaced(&self) -> bool {
        self.exact.is_some() && !self.counted_view
    }

    /// Set the added place and the extra place from one search.
    fn choose_places(&mut self, search: Option<AddedSearch<'_, '_>>) {
        let places = search.map(AddedSearch::choose).unwrap_or_default();
        self.added_place = places.added;
        self.extra_place = places.extra;
    }

    pub(super) fn word_input(&self) -> WordInput<'_> {
        WordInput {
            path: &self.path,
            prior: self.prior,
            counts: &self.word_lines,
            def_words: self.rank_name_words,
            name_hit: self.name_hit,
        }
    }
}

/// Page lines, before the final source-order sort. Phase B uses this same rule
/// to find the exact definition lines that must survive counted line choice.
pub(super) fn best_word_lines(file: &FileScan) -> Vec<&Record> {
    let pinned = file.best_name.as_ref().map(|best| best.site.line);
    let protected = |line| file.protected_defs.contains(&line);
    let key = |line, words| word_line_key(line, words, pinned, file.counted_view, protected(line));
    let mut lines: Vec<_> = file
        .defs
        .iter()
        .chain(&file.records)
        .filter(|r| !file.counted_view || r.distinct_words > 0 || protected(r.line))
        .collect();
    lines.sort_by_key(|r| Reverse(key(r.line, r.distinct_words)));
    lines.truncate(WORD_VIEW_BEST_LINES);
    lines.sort_by_key(|r| (pinned != Some(r.line), r.line));
    lines
}

fn file_scan(
    candidate: &Candidate,
    m: &Matched,
    unlabelled: Option<Unlabelled>,
    roles: RoleCounts,
) -> FileScan {
    FileScan {
        path: candidate.rel.clone(),
        prior: m.prior,
        lines: m.lines,
        word_lines: m.word_lines.clone(),
        exact: m.exact.clone(),
        new_place: m.new_place,
        reserved_parse: false,
        protected_defs: Vec::new(),
        counted_view: false,
        uncounted_defs: Vec::new(),
        ignored_only: Vec::new(),
        name_hit: m.name_hit,
        unlabelled,
        markdown_sections_not_shown: false,
        roles,
        assigned_calls: 0,
        call_shape_counts: [0; CallShapeMask::COUNT],
        links: NameLinks::default(),
        best_declaration: None,
        best_name: None,
        added_place: None,
        extra_place: None,
        unmatched_name_line: None,
        rank_name_words: 0,
        defs: Vec::new(),
        def_declarations: 0,
        macro_blocks_not_read: 0,
        def_body: None,
        records: Vec::new(),
        context: Vec::new(),
    }
}

struct Labelled {
    file: FileScan,
    counted: Option<FileScan>,
    budget_definitions: Option<FileDefinitions>,
    parsed_bytes: Option<usize>,
    /// The caps that cut lines of this file.
    caps: CapsHit,
    /// The text of the file, held until its context lines are chosen. `None`
    /// without `-C`, with no stored record, or for a file that changed.
    text: Option<String>,
    context_hidden: u64,
}

impl Labelled {
    /// Keep the context lines of the stored records, up to `left` lines, and
    /// take what was kept off `left`. The text is released.
    fn keep_context(&mut self, context: usize, left: &mut usize) {
        let Some(text) = self.text.take() else {
            return;
        };
        self.context_hidden = collect_context(&text, context, *left, &mut self.file);
        *left = left.saturating_sub(self.file.context.len());
    }
}

fn phase_b_file(
    job: &Job,
    counted: &Counted<'_>,
    read: &impl Fn(&Containment, &Candidate) -> Read,
) -> Labelled {
    let m = &counted.matched[job.matched];
    let candidate = &counted.candidates[m.candidate];
    let config = counted.config;

    // The file must still be what phase A matched.
    let text = match read(&counted.containment, candidate) {
        Read::Text(text) if text.len() == m.len && digest(&text) == m.digest => text,
        _ => return changed(candidate, m),
    };

    let lang = Language::from_path(&candidate.rel);
    let ext = candidate
        .rel
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (labelling, parsed_bytes) = match (job.plan, lang) {
        (Plan::Text, _) | (Plan::Parse, None) => (Labelling::Labelled(Labels::text()), None),
        (Plan::Skip(reason), _) => (Labelling::Unlabelled(reason), None),
        (Plan::Parse, Some(lang)) => {
            let parsed = Labels::new(&text, lang, &ext);
            let extra = parsed.as_ref().map_or(0, Labels::extra_parse_bytes);
            let labelling = match parsed {
                Ok(labels) => Labelling::Labelled(labels),
                Err(reason) => Labelling::Unlabelled(reason),
            };
            (labelling, Some(text.len() + extra))
        }
    };
    let (unlabelled, markdown_sections_not_shown) = match &labelling {
        Labelling::Unlabelled(reason) => (Some(*reason), false),
        Labelling::Labelled(labels) => (None, labels.markdown_sections_not_shown()),
    };

    let mut file = file_scan(candidate, m, unlabelled, RoleCounts::default());
    file.reserved_parse = job.reserved_parse;
    file.markdown_sections_not_shown = markdown_sections_not_shown;
    if let (QueryPlan::Pattern(matcher), Labelling::Labelled(labels)) =
        (&config.query.plan, &labelling)
        && config.query.counts_unread_blocks()
    {
        file.macro_blocks_not_read = labels.macro_blocks_not_read(&text, |block| {
            block.lines().any(|line| {
                matcher
                    .matches(line)
                    .any(|hit| !super::roles::is_partial(line, &hit))
            })
        });
    }
    let exact = match &config.query.plan {
        QueryPlan::Counted(words) if m.exact.is_some() => words.exact.as_ref(),
        _ => None,
    };
    let names = exact.map_or(config.query.words.as_slice(), |exact| &exact.words);
    let word_definitions = if !matches!(config.query.plan, QueryPlan::Pattern(_))
        && let Labelling::Labelled(labels) = &labelling
    {
        let scored = labels.word_definitions(&text, names, config.limits.max_name_bytes);
        file.rank_name_words = scored.rank_name_words;
        file.best_declaration = scored.best_word_declaration();
        file.best_name = scored.best_name_declaration();
        // Links take the counted words, also in a file of the exact group: an
        // ignored word such as "is" would link each `is_` name.
        file.links = name_links(
            &text,
            labels,
            &config.query.words,
            file.prior,
            config.limits,
            scored.long_names,
        );
        Some(scored)
    } else {
        None
    };
    let (line_plan, prefilter) = match &config.query.plan {
        QueryPlan::Pattern(matcher) => (LinePlan::Pattern(matcher), None),
        QueryPlan::Words(words) => (LinePlan::Words(words), None),
        QueryPlan::Counted(words) => (
            LinePlan::Words(exact.map_or(&words.matchers, |e| &e.matchers)),
            Some(words.as_ref()),
        ),
    };
    file.counted_view = exact.is_none() && prefilter.is_some();
    // Without an exact group, the first pass is the counted one.
    let mut added = word_definitions
        .as_ref()
        .filter(|_| file.counted_view)
        .and_then(|scored| {
            scored.added_search(file.best_declaration.as_ref(), file.best_name.as_ref())
        });
    let quota = LineQuota {
        records: job.record_quota,
        defs: config.limits.max_def_sites_per_file,
    };
    let mut caps = collect_lines(
        &text,
        &labelling,
        line_plan,
        prefilter.map(|words| CountedPass {
            words,
            added: added.as_mut(),
        }),
        config.query.identifier,
        quota,
        &mut file,
    );
    file.choose_places(added);
    let counted = if file.roles_replaced()
        && let Some(words) = prefilter
        && m.lines > 0
    {
        mark_uncounted_defs(&text, &labelling, &words.matchers, &mut file);
        let mut supplemental = file_scan(candidate, m, unlabelled, RoleCounts::default());
        supplemental.counted_view = true;
        let rescored = match &labelling {
            Labelling::Labelled(labels) if names != config.query.words => Some(
                labels.word_definitions(&text, &config.query.words, config.limits.max_name_bytes),
            ),
            _ => None,
        };
        if names == config.query.words {
            supplemental.rank_name_words = file.rank_name_words;
            supplemental.best_declaration = file.best_declaration.clone();
            supplemental.best_name = file.best_name.clone();
        } else if let Some(scored) = &rescored {
            supplemental.rank_name_words = scored.rank_name_words;
            supplemental.best_declaration = scored.best_word_declaration();
            supplemental.best_name = scored.best_name_declaration();
        }
        // The page shows the merged winners, so both places keep clear of those.
        let (declaration, name) = merged_winners(&file, &supplemental);
        let mut added = rescored
            .as_ref()
            .or(word_definitions.as_ref())
            .and_then(|scored| scored.added_search(declaration, name));
        let quota = LineQuota {
            records: quota.records + job.extra_records,
            defs: quota.defs,
        };
        caps.merge(collect_lines(
            &text,
            &labelling,
            LinePlan::Words(&words.matchers),
            Some(CountedPass {
                words,
                added: added.as_mut(),
            }),
            false,
            quota,
            &mut supplemental,
        ));
        supplemental.choose_places(added);
        Some(supplemental)
    } else {
        None
    };
    if config.definition_mode == DefinitionMode::Unique
        && let (QueryPlan::Pattern(matcher), Labelling::Labelled(labels)) =
            (&config.query.plan, &labelling)
    {
        file.def_declarations = labels.declaration_count(|name| whole_name_match(matcher, name));
        file.def_body = definition_body(&text, &file, config.limits);
    }
    let budget_definitions = match (config.definition_mode, &labelling) {
        (DefinitionMode::Budgeted, Labelling::Labelled(labels)) => {
            file_budget_definitions(&text, labels, &file.path, config, word_definitions)
        }
        _ => None,
    };
    caps.called_names = file.links.called_dropped > 0;
    caps.file_word_defs = file.links.defs_dropped > 0;
    caps.name_bytes = file.links.long_names > 0;
    let text = (config.context > 0 && !file.records.is_empty()).then_some(text);
    Labelled {
        file,
        counted,
        budget_definitions,
        parsed_bytes,
        caps,
        text,
        context_hidden: 0,
    }
}

fn whole_name_match(matcher: &Matcher, name: &str) -> bool {
    matcher.matches(name).any(|range| range == (0..name.len()))
}

/// One file's retained sites and counts, even when the site cap is zero.
struct FileDefinitions {
    site_cap: usize,
    sites: Vec<DefinitionSite>,
}

fn file_budget_definitions(
    text: &str,
    labels: &Labels,
    path: &Path,
    config: &ScanConfig<'_>,
    word_definitions: Option<WordDefinitions<'_>>,
) -> Option<FileDefinitions> {
    let limits = config.limits;
    let (mut candidates, distinct_words, counted_words) = match &config.query.plan {
        QueryPlan::Counted(_) => return None,
        QueryPlan::Words(_) => {
            let scored = word_definitions?;
            (scored.matches, scored.distinct_words, scored.counted_words)
        }
        QueryPlan::Pattern(matcher) => (
            labels
                .matching_declarations(|name| whole_name_match(matcher, name))
                .map(WordDefinition::exact)
                .collect(),
            Vec::new(),
            1,
        ),
    };
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(|site| {
        let decl = &site.declaration;
        (
            Reverse(budget_name_words(site, counted_words)),
            decl.first_row,
            Reverse(decl.last_row),
            decl.name_bytes.start,
        )
    });
    let site_cap = candidates
        .len()
        .saturating_sub(limits.max_word_defs_per_file);
    candidates.truncate(limits.max_word_defs_per_file);
    let mut bodies = FileBodyStore::new(text, limits);
    let mut sites: Vec<_> = candidates
        .into_iter()
        .map(|site| {
            let decl = site.declaration.as_ref();
            let body = bodies.keep(decl);
            let match_lines = match &config.query.plan {
                QueryPlan::Words(words) if body.is_ok() => bodies.word_lines(decl, words),
                _ => Vec::new(),
            };
            DefinitionSite {
                path: path.to_path_buf(),
                name: decl.name.clone(),
                first_line: decl.first_row as u32 + 1,
                last_line: decl.last_row as u32 + 1,
                word_count: site.score().0,
                name_words: budget_name_words(&site, counted_words),
                name_count: site.score().1,
                comment_answer: site.adds_comment_words(),
                doc_words: site.doc_words(&distinct_words),
                doc_limited: site.doc_limited,
                body,
                match_lines,
            }
        })
        .collect();
    sites.sort_by_key(|site| (site.first_line, Reverse(site.last_line)));
    Some(FileDefinitions { site_cap, sites })
}

fn budget_name_words(site: &WordDefinition<'_>, counted_words: usize) -> usize {
    if counted_words == 1 || site.is_name_match() {
        site.score().1
    } else {
        0
    }
}

/// Slice full lines from one verified buffer. Charge each stored allocation once.
struct FileBodyStore<'a> {
    text: &'a str,
    starts: Vec<usize>,
    limits: Limits,
    bytes_left: usize,
    previous: Option<(usize, Arc<str>)>,
}

impl<'a> FileBodyStore<'a> {
    fn new(text: &'a str, limits: Limits) -> Self {
        let starts = numbered_lines(text)
            .map(|(_, start, _)| start)
            .chain(std::iter::once(text.len()))
            .collect();
        Self {
            text,
            starts,
            limits,
            bytes_left: limits.def_text_max_bytes,
            previous: None,
        }
    }

    /// The whole lines of a declaration.
    fn source(&self, decl: &Declaration) -> &'a str {
        &self.text[self.starts[decl.first_row]..self.starts[decl.last_row + 1]]
    }

    /// The matching lines of a declaration, by the rule of [`match_file`].
    fn word_lines(&self, decl: &Declaration, words: &[Matcher]) -> Vec<u32> {
        numbered_lines(self.source(decl))
            .filter(|(_, _, line)| words.iter().any(|word| word.is_match(line)))
            .map(|(number, _, _)| decl.first_row as u32 + number)
            .collect()
    }

    fn keep(&mut self, decl: &Declaration) -> Result<WholeDefText, BodyOmission> {
        // Rows come from the parse of these same bytes. The last offset is a sentinel.
        assert!(decl.first_row <= decl.last_row && decl.last_row < self.starts.len() - 1);
        let lines = decl.last_row - decl.first_row + 1;
        if lines > self.limits.def_text_max_lines {
            return Err(BodyOmission::TooManyLines);
        }
        let source = self.source(decl);
        let view = definition_text_view(source, lines, lines, self.limits.def_text_max_bytes);
        if view.lines_hidden > 0 {
            return Err(BodyOmission::TooManyBytes);
        }
        let end = view.text.len();
        let text = if let Some((_, previous)) = self
            .previous
            .as_ref()
            .filter(|(row, text)| *row == decl.first_row && text.starts_with(&view.text))
        {
            Arc::clone(previous)
        } else {
            self.bytes_left = self
                .bytes_left
                .checked_sub(end)
                .ok_or(BodyOmission::FileCap)?;
            let text = Arc::<str>::from(view.text);
            self.previous = Some((decl.first_row, Arc::clone(&text)));
            text
        };
        Ok(WholeDefText {
            text,
            end,
            lines_escaped: view.lines_escaped,
        })
    }
}

fn merge_budget_definitions(
    files: &[FileScan],
    mut definitions: Vec<(usize, FileDefinitions)>,
    config: &ScanConfig<'_>,
) -> BudgetDefinitions {
    let mut store = BudgetDefinitions::default();
    // Use the rank of the complete view, before page selection. File prior
    // comes first for bodies, even when a word view ranks a non-source file higher.
    let ranked = match config.query.plan {
        QueryPlan::Counted(_) => return store,
        QueryPlan::Words(_) => rank_words(
            &files
                .iter()
                .map(|file| WordInput {
                    path: &file.path,
                    prior: file.prior,
                    counts: &file.word_lines,
                    def_words: file.rank_name_words,
                    name_hit: file.name_hit,
                })
                .collect::<Vec<_>>(),
        ),
        QueryPlan::Pattern(_) => rank_labelled(
            &files
                .iter()
                .map(|file| LabelledInput {
                    path: &file.path,
                    prior: file.prior,
                    lines: file.lines,
                    best: file.roles.best().unwrap_or(Role::Unlabelled),
                })
                .collect::<Vec<_>>(),
        ),
    };
    let mut ranks = vec![0; files.len()];
    for (rank, file) in ranked.into_iter().enumerate() {
        ranks[file.index] = rank;
    }
    definitions.sort_by_key(|&(index, _)| (files[index].prior, ranks[index]));
    for (_, file) in definitions {
        store.file_site_cap += file.site_cap;
        store.sites.extend(file.sites);
    }
    order_budget_sites(&mut store, config.limits.max_word_defs);
    store
}

fn order_budget_sites(store: &mut BudgetDefinitions, cap: usize) {
    let printable = store.sites.iter().filter(|site| site.body.is_ok());
    let best_name = printable
        .clone()
        .map(|site| site.name_words)
        .max()
        .unwrap_or(0);
    let pair = |site: &DefinitionSite| (site.word_count, site.name_count);
    let best_pair = printable.clone().map(pair).max();
    let name_supplies_answer = best_name > 0
        && printable
            .into_iter()
            .any(|site| site.name_words == best_name && Some(pair(site)) == best_pair);
    store.sites.retain_mut(|site| {
        let extra = site.comment_answer && !name_supplies_answer;
        let capped = site.comment_answer && site.body.is_err() && Some(pair(site)) >= best_pair;
        site.comment_answer = extra && Some(pair(site)) == best_pair;
        let keep = site.name_words > 0 || site.comment_answer || capped;
        store.weaker_sites += usize::from(!keep);
        keep
    });
    store.sites.sort_by_key(|site| {
        if site.name_words >= best_name && site.name_words > 0 {
            (0, Reverse(site.name_words))
        } else if site.comment_answer || site.name_words == 0 {
            (1, Reverse(0))
        } else {
            (2, Reverse(site.name_words))
        }
    });
    store.global_site_cap += store.sites.len().saturating_sub(cap);
    store.sites.truncate(cap);
}

/// Keep at most one body per parsed file, from the same bytes as its labels.
/// Require one declaration even when several can share one definition line.
/// Reserve a line for the marker only when the line cap cuts. Apply the byte
/// cap to the remaining prefix and count all hidden lines.
fn definition_body(text: &str, file: &FileScan, limits: Limits) -> Option<DefBody> {
    let [definition] = file.defs.as_slice() else {
        return None;
    };
    if file.def_declarations != 1 || file.roles.get(Role::Def) != 1 {
        return None;
    }
    let (first, last) = definition.def_lines?;
    let total_lines = last.checked_sub(first)? as usize + 1;
    let (_, start, _) = numbered_lines(text).nth(first.checked_sub(1)? as usize)?;
    let tail = text.get(start..)?;
    let line_quota = if total_lines > limits.def_text_max_lines {
        limits.def_text_max_lines.saturating_sub(1)
    } else {
        total_lines
    };
    let mut prefix_bytes = 0;
    let mut kept_bytes = 0;
    let mut kept_lines = 0;
    for line in tail.split_inclusive('\n').take(line_quota) {
        prefix_bytes += line.len();
        if prefix_bytes <= limits.def_text_max_bytes {
            kept_bytes = prefix_bytes;
            kept_lines += 1;
        }
    }
    Some(DefBody {
        text: tail.get(..kept_bytes)?.to_owned(),
        lines_hidden: total_lines - kept_lines,
        text_view: definition_text_view(tail, total_lines, line_quota, limits.def_text_max_bytes),
    })
}

/// Cut the text view on whole escaped lines. Count the LF the view writes,
/// but do not charge the disclosure marker to the body byte cap.
fn definition_text_view(
    source: &str,
    total_lines: usize,
    line_quota: usize,
    byte_cap: usize,
) -> DefText {
    let mut text = String::new();
    let mut lines_shown = 0;
    let mut lines_escaped = 0;
    for raw in source.split_inclusive('\n').take(line_quota) {
        let line = raw
            .strip_suffix('\n')
            .map_or(raw, |line| line.strip_suffix('\r').unwrap_or(line));
        // Escaping never shrinks text. Do not allocate an escape for an
        // overlong line that cannot fit even before the escape.
        if text.len() + line.len() + 1 > byte_cap {
            break;
        }
        let escaped = escape_text(line);
        if text.len() + escaped.len() + 1 > byte_cap {
            break;
        }
        text.push_str(&escaped);
        text.push('\n');
        lines_shown += 1;
        lines_escaped += usize::from(escaped.len() != line.len());
    }
    DefText {
        text,
        lines_shown,
        lines_hidden: total_lines - lines_shown,
        lines_escaped,
    }
}

fn links_are_empty(links: &NameLinks) -> bool {
    links.called.is_empty() && links.defs.is_empty()
}

/// Reuse only the phase-B tree and its verified source. Non-code labels return
/// no evidence. Callees come from source files; declarations use every parsed
/// code file. Name cuts do not cut matching lines or affect their cap notices.
fn name_links(
    text: &str,
    labels: &Labels,
    words: &[String],
    prior: FilePrior,
    limits: Limits,
    long_word_names: u64,
) -> NameLinks {
    let test = |name: &str| words.iter().any(|word| name_holds_word(name, word));
    let called = if prior == FilePrior::Source {
        labels.called_names(
            text,
            test,
            NameCap {
                count: limits.max_called_names_per_file,
                bytes: limits.max_name_bytes,
            },
        )
    } else {
        Default::default()
    };
    let defs = labels.word_declarations(
        test,
        NameCap {
            count: limits.max_word_defs_per_file,
            bytes: limits.max_name_bytes,
        },
    );
    // The scorer already counts each long declaration and heading. Count each
    // once, separately from occurrences at call sites.
    debug_assert!(long_word_names >= defs.long_names);
    NameLinks {
        called: called.kept,
        defs: defs.kept,
        called_dropped: called.dropped,
        defs_dropped: defs.dropped,
        long_names: called.long_names + long_word_names,
    }
}

/// A matched file that is gone or different at the second read: its lines are
/// counted from phase A and none is listed.
fn changed(candidate: &Candidate, m: &Matched) -> Labelled {
    let mut roles = RoleCounts::default();
    for _ in 0..m.lines {
        roles.add(Role::Unlabelled);
    }
    Labelled {
        file: file_scan(candidate, m, Some(Unlabelled::Changed), roles),
        counted: None,
        budget_definitions: None,
        parsed_bytes: None,
        caps: CapsHit::default(),
        text: None,
        context_hidden: 0,
    }
}

/// How many lines of one file phase B keeps.
#[derive(Debug, Clone, Copy)]
struct LineQuota {
    /// Line records of the roles other than `def`.
    records: usize,
    /// Definition lines.
    defs: usize,
}

#[derive(Clone, Copy)]
enum LinePlan<'a> {
    Pattern(&'a Matcher),
    Words(&'a [Matcher]),
}

/// What only the counted word rule adds to a pass over the lines of a file.
struct CountedPass<'p, 's, 'a> {
    words: &'p CountedWords,
    /// Takes the body words of the hit lines, for the added and extra places.
    added: Option<&'p mut AddedSearch<'s, 'a>>,
}

/// The words that a line holds, one bit for each word.
fn word_hits(words: &[Matcher], line: &str) -> u32 {
    debug_assert!(words.len() <= super::rank::MAX_WORDS);
    words.iter().enumerate().fold(0u32, |hits, (index, m)| {
        hits | (u32::from(m.is_match(line)) << index)
    })
}

/// The matches of the words of `hits` on `line`, in word order.
fn hit_matches<'a>(
    words: &'a [Matcher],
    hits: u32,
    line: &'a str,
) -> impl Iterator<Item = Range<usize>> + 'a {
    words
        .iter()
        .enumerate()
        .filter(move |(index, _)| hits & (1 << index) != 0)
        .flat_map(move |(_, m)| m.matches(line))
}

/// The role of a line under a list of words, and how many of the words it holds.
fn classify_words(
    labelling: &Labelling,
    words: &[Matcher],
    line: &str,
    start: usize,
    identifier: bool,
) -> (Option<LineHit>, u32) {
    let hits = word_hits(words, line);
    (
        labelling.classify_line(line, start, hit_matches(words, hits, line), identifier),
        hits.count_ones(),
    )
}

/// Record which definition lines of the exact scan the counted rule does not
/// count. Test the lines themselves: the caps can keep a counted line out of
/// the records of the counted scan.
fn mark_uncounted_defs(text: &str, labelling: &Labelling, words: &[Matcher], file: &mut FileScan) {
    let defs: BTreeSet<u32> = file.defs.iter().map(|r| r.line).collect();
    if defs.is_empty() {
        return;
    }
    for (number, start, line) in numbered_lines(text).filter(|(n, _, _)| defs.contains(n)) {
        let (hit, distinct) = classify_words(labelling, words, line, start, false);
        if distinct == 0 {
            file.ignored_only.push(number);
        }
        if hit.is_none_or(|hit| hit.role != Role::Def) {
            file.uncounted_defs.push(number);
        }
    }
}

/// Decide the role of every matching line of `text`, count the roles, and keep
/// the line records up to `quota` (definitions are kept apart). Give unscoped
/// definitions priority. Drop the last scoped definition to keep source order.
/// Return the caps that cut a line of this file.
fn collect_lines(
    text: &str,
    labelling: &Labelling,
    plan: LinePlan<'_>,
    mut counted_pass: Option<CountedPass<'_, '_, '_>>,
    identifier: bool,
    quota: LineQuota,
    file: &mut FileScan,
) -> CapsHit {
    let select = match plan {
        LinePlan::Pattern(_) => Select::First,
        LinePlan::Words(_) => Select::BestWords,
    };
    let mut caps = CapsHit::default();
    let mut other_lines = 0usize;
    let mut scoped_defs = Vec::new();
    let pinned_line = file.best_name.as_ref().map(|best| best.site.line);
    let counted = file.counted_view;
    let key = |line, words| word_line_key(line, words, pinned_line, counted, false);
    let target = match (plan, identifier, labelling) {
        (LinePlan::Pattern(matcher), true, Labelling::Labelled(labels)) => {
            labels.single_callable_def(|name| matcher.matches(name).any(|r| r == (0..name.len())))
        }
        _ => None,
    };
    let prefilter = counted_pass.as_ref().map(|pass| pass.words);
    let pattern = prefilter.and_then(|words| words.prefilter.as_ref());
    // With replaced role counts, a role is necessary only for a definition line
    // or a stored line.
    let roles_replaced = file.roles_replaced();
    // In an identifier query a declared name can be `partial`. A word list is
    // never such a query.
    debug_assert!(!(roles_replaced && identifier));
    // Whether a line of a role other than `def` gets a record.
    let has_place = |records: &[Record], number: u32, distinct: u32| match select {
        Select::First => records.len() < quota.records,
        Select::BestWords => {
            quota.records > 0
                && (records.len() < quota.records
                    || records
                        .iter()
                        .any(|r| key(r.line, r.distinct_words) < key(number, distinct)))
        }
    };
    for (number, start, line) in matching_lines(text, pattern) {
        let (hit, distinct) = match plan {
            LinePlan::Pattern(matcher) => (
                labelling.classify_line(line, start, matcher.matches(line), identifier),
                1,
            ),
            LinePlan::Words(words) => {
                let hits = word_hits(words, line);
                let distinct = hits.count_ones();
                if roles_replaced
                    && distinct > 0
                    && !labelling.declares_any(start, hit_matches(words, hits, line))
                    && !has_place(&file.records, number, distinct)
                {
                    other_lines += 1;
                    continue;
                }
                let matches = hit_matches(words, hits, line);
                (
                    labelling.classify_line(line, start, matches, identifier),
                    distinct,
                )
            }
        };
        let Some(hit) = hit else {
            if pinned_line == Some(number) {
                file.unmatched_name_line = Some(clip_line(line, LINE_WIDTH_CAP));
            }
            continue;
        };
        if let Some(added) = counted_pass.as_mut().and_then(|pass| pass.added.as_mut()) {
            added.note_line(start, line);
        }
        if !roles_replaced {
            file.roles.add(hit.role);
        }
        let call_shapes = match (&target, plan, labelling) {
            (Some(target), LinePlan::Pattern(matcher), Labelling::Labelled(labels))
                if hit.role == Role::Call =>
            {
                assigned_call_line(text, line, start, matcher, labels, target)
            }
            _ => None,
        };
        if let Some(mask) = call_shapes {
            let count = &mut file.call_shape_counts[usize::from(mask.0)];
            *count += 1;
        }
        let is_def = hit.role == Role::Def;
        let pinned = pinned_line == Some(number);
        other_lines += usize::from(!is_def);
        if is_def && file.defs.len() == quota.defs {
            caps.file_defs = true;
            let replacement = if pinned && quota.defs > 0 {
                Some(scoped_defs.pop().unwrap_or(quota.defs - 1))
            } else if !hit.def_scoped {
                scoped_defs.pop()
            } else {
                None
            };
            let Some(index) = replacement else {
                continue;
            };
            file.defs.remove(index);
        }
        if !is_def && !has_place(&file.records, number, distinct) {
            continue;
        }
        let (text, truncated_bytes) = clip_line(line, LINE_WIDTH_CAP);
        let record = Record {
            line: number,
            column: u32_or_max(hit.column.saturating_add(1)),
            role: hit.role,
            holder: hit.holder,
            def_lines: hit.def_lines,
            def_macro: hit.def_macro,
            call_def: None,
            call_shapes: call_shapes.unwrap_or_default(),
            text,
            truncated_bytes,
            distinct_words: distinct,
        };
        if is_def {
            if hit.def_scoped && !pinned {
                scoped_defs.push(file.defs.len());
            }
            file.defs.push(record);
        } else if select == Select::BestWords {
            keep_best_words(&mut file.records, record, quota.records, key);
        } else {
            file.records.push(record);
        }
    }
    // The loop does not see a name line that the combined pattern skips.
    if let (Some(words), Some(pinned)) = (prefilter, pinned_line)
        && let Some((_, _, line)) = numbered_lines(text).find(|&(number, _, _)| number == pinned)
        && !words.may_match(line)
    {
        file.unmatched_name_line = Some(clip_line(line, LINE_WIDTH_CAP));
    }
    if select == Select::BestWords {
        file.records.sort_by_key(|r| r.line);
    }
    // The file wanted a record for each line of a role other than `def`, or
    // for the best few of them in the word view. It has fewer only when the
    // quota was smaller than that.
    let wanted = match select {
        Select::First => other_lines,
        Select::BestWords => other_lines.min(WORD_VIEW_BEST_LINES),
    };
    caps.stored_lines = file.records.len() < wanted;
    // Imports can follow calls. Decide once the whole file has a role count
    // and the one definition still has a record after the per-file cut.
    if let Some(target) = target.filter(|target| {
        file.roles.get(Role::Def) == 1 && file.defs.len() == 1 && file.defs[0].line == target.line
    }) {
        let imports = u64::from(file.roles.get(Role::Import));
        let mut allowed = CallShapeMask::default();
        for shape in CallShape::ALL {
            if call_fits_definition(shape, target.is_method, imports) {
                allowed.insert(shape);
            }
        }
        // Every shape on a line must fit. The fixed counts include lines
        // with no stored record, so the quota cannot change the clash note.
        file.assigned_calls = (0..CallShapeMask::COUNT as u8)
            .filter(|&bits| CallShapeMask(bits).fits(allowed))
            .map(|bits| file.call_shape_counts[usize::from(bits)])
            .sum();
        for record in &mut file.records {
            record.call_def = record.call_shapes.fits(allowed).then_some(target.line);
        }
    } else {
        file.clear_call_assignments();
    }
    caps
}

/// A plain call fits a free function only if the file has no import of the name.
/// An own-member call fits a method, even if the file imports the name.
/// First find one callable definition of the exact name. Use the final import count.
pub(in crate::cmd) fn call_fits_definition(
    shape: CallShape,
    is_method: bool,
    imports_of_name: u64,
) -> bool {
    (is_method || imports_of_name == 0)
        && matches!(
            (shape, is_method),
            (CallShape::Plain, false) | (CallShape::OwnMember, true)
        )
}

/// Collect the shapes of all call matches. A different callee name or a call
/// outside the definition's block rejects the whole line. Non-call matches do
/// not supply evidence for assignment.
fn assigned_call_line(
    source: &str,
    line: &str,
    start: usize,
    matcher: &Matcher,
    labels: &Labels,
    target: &SingleDef<'_>,
) -> Option<CallShapeMask> {
    let mut mask = CallShapeMask::default();
    for range in matcher.matches(line) {
        let absolute = start + range.start..start + range.end;
        if is_partial(line, &range) || labels.role(&absolute) != Role::Call {
            continue;
        }
        if !scope_holds(target.scope, absolute.start) {
            return None;
        }
        let (shape, name) = labels.call_shape(source, absolute.start);
        if name != Some(target.name) {
            return None;
        }
        mask.insert(shape);
    }
    (mask.0 != 0).then_some(mask)
}

type WordLineKey = (bool, u32, bool, Reverse<u32>);

/// Counted hits prefer the most words, except for protected exact definitions.
/// The legacy name line still wins a tie and keeps its old position in the view.
fn word_line_key(
    line: u32,
    words: u32,
    pinned: Option<u32>,
    counted: bool,
    protected: bool,
) -> WordLineKey {
    let pinned = pinned == Some(line);
    (
        protected || (!counted && pinned),
        words,
        pinned,
        Reverse(line),
    )
}

/// Keep `record` within the quota. The room check admits only a record that
/// can replace the worst one if the list is full.
fn keep_best_words(
    records: &mut Vec<Record>,
    record: Record,
    quota: usize,
    key: impl Fn(u32, u32) -> WordLineKey,
) {
    if records.len() >= quota {
        let worst = records
            .iter()
            .enumerate()
            .min_by_key(|(_, r)| key(r.line, r.distinct_words))
            .map(|(i, _)| i);
        if let Some(i) = worst {
            records.remove(i);
        }
    }
    records.push(record);
}

/// Keep the context lines of the stored records, up to `quota`. Returns the
/// number of wanted context lines that were not kept.
fn collect_context(text: &str, context: usize, quota: usize, file: &mut FileScan) -> u64 {
    if context == 0 || file.records.is_empty() {
        return 0;
    }
    let total_lines = numbered_lines(text).count();
    let last = u32_or_max(total_lines);
    let stored: std::collections::BTreeSet<u32> = file.records.iter().map(|r| r.line).collect();
    let ctx = u32_or_max(context);
    let mut wanted: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    for &line in &stored {
        let from = line.saturating_sub(ctx).max(1);
        let to = line.saturating_add(ctx).min(last);
        wanted.extend((from..=to).filter(|n| !stored.contains(n)));
    }
    let needed = wanted.len();
    let keep: std::collections::BTreeSet<u32> = wanted.into_iter().take(quota).collect();
    file.context = numbered_lines(text)
        .filter(|(number, _, _)| keep.contains(number))
        .map(|(number, _, line)| {
            let (text, truncated_bytes) = clip_line(line, LINE_WIDTH_CAP);
            ContextLine {
                line: number,
                text,
                truncated_bytes,
            }
        })
        .collect();
    (needed - keep.len()) as u64
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
