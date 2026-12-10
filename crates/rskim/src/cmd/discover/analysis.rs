//! Quiet report pass. The Claude pool estimate for these items is about
//! 1,301 MiB on 64-bit targets. This is not a measured peak:
//! - 792 MiB for eight workers: each allows 3 x 16 MiB (MAX_LINE_BYTES),
//!   3 x 1 MiB (MAX_TRANSFORM_INPUT_BYTES), and 48 MiB (MAX_PENDING_BYTES).
//! - 96 MiB for file bytes in one wave (MAX_CLAUDE_WAVE_BYTES).
//! - About 123 MiB for pair records and 214 MiB for view events. At
//!   MAX_PAIRS_PER_RUN, 2,000,000 entries at 32 and 56 bytes, respectively,
//!   allow for up to twice the entry count in vector capacity.
//! - About 36 MiB for the run ID set and 40 MiB for the local ID sets in
//!   aggregate. Each estimate allows for 2,000,000 IDs at 8 bytes per key
//!   plus one control byte per bucket. The run set needs 2^22 buckets. The
//!   local sets allow for 7/8 load and independent power-of-two growth.
//!
//! This estimate excludes parse trees, label and path metadata, and other
//! overhead. One serial text unit can hold 100 MiB of input plus its parse.
//!
//! The read-only join allows about 1 s for the lock and 1 s for SQLite per try,
//! at most three times (about 6 s), then reports no skim data.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::{BufRead, Read};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::thread;

use rayon::prelude::*;
use rskim_core::Language;
use serde::Serialize;

use super::measure::{
    self, CommandLabel, CommandStatus, MeasureDecline, QuietPanicGuard, ReadMemo,
};
use crate::analytics::{
    AnalyticsStore, LedgerTotals, ReadOnlySqlite, SnapshotRead, analytics_db_path,
    is_safe_session_id, open_report_db, read_snapshot,
};
use crate::cmd::session::scan::{
    self, DISCOVER_MAX_SESSION_BYTES, ScanFile, SessionList, SessionSource,
};
use crate::cmd::session::{
    self, AgentKind, ScanCaps, ScanFamily, ScanInput, ScanPair, ScanResult, TimeFilter, ToolInput,
    ToolInvocation, scan_claude_session, scan_hash,
};
use crate::output::{POST_VIEW_MARKER_PREFIXES, REWRITE_ORIGIN_ENV};

pub(super) const MAX_SESSION_FILES_PER_RUN: usize = 10_000;
/// Selection budget for listed bytes, not a measured threshold.
/// A text unit reads a whole document. Its growth after the walk can add up
/// to its provider cap minus its listed size. The run reads at most this
/// budget plus that headroom for each selected text unit, and one extra byte
/// per text read to detect growth past its cap. At most 10,000 units qualify,
/// and each text provider caps the document at 100 MiB.
///
/// Three release runs used a corpus of 65 synthetic Claude files with a
/// total size of 1,089,018,668 bytes. Each run read 63 files and left out 2.
/// The machine had 10 logical CPUs and 64 GiB of RAM.
/// Run 1: 48.75 s wall time, 237,240,320 bytes peak RSS.
/// Run 2: 47.77 s wall time, 247,529,472 bytes peak RSS.
/// Run 3: 47.82 s wall time, 235,175,936 bytes peak RSS.
/// Range: 47.77 to 48.75 s and 235,175,936 to 247,529,472 bytes.
/// One run on 2,169,627,997 bytes in 130 files took 99.23 s with 256,458,752
/// bytes peak RSS. That is above the 60 s design limit, so the default is 1 GiB.
pub(super) const DISCOVER_MAX_RUN_BYTES: u64 = 1024 * 1024 * 1024;
pub(super) const DISCOVER_MAX_THREADS: usize = 8;
const MAX_CLAUDE_WAVE_BYTES: u64 = 96 * 1024 * 1024;
pub(super) const MAX_PAIRS_PER_RUN: usize = 2_000_000;
pub(super) const MAX_LABELS_PER_RUN: usize = 4_096;
const OTHER_LABEL: &str = "(other)";
// Keep both fallback cases out of the file's intern table and within a 32-byte pair.
const OTHER_LABEL_INDEX: u32 = u32::MAX;
const OVER_CAP_LABEL_INDEX: u32 = u32::MAX - 1;
const _: () = assert!(MAX_LABELS_PER_RUN <= OVER_CAP_LABEL_INDEX as usize);
pub(super) const RERUN_WINDOW_CALLS: usize = 5;
pub(super) const A3_BAR_PERCENT: u64 = 10;
pub(super) const A4_BAR_PERCENT: u64 = 5;
pub(super) const A5_BAR_PERCENT: u64 = 10;

#[derive(Default, Serialize)]
pub(super) struct Counts {
    pub(super) files_read: usize,
    pub(super) files_skipped: usize,
    pub(super) files_left_out: usize,
    pub(super) nested_not_read: usize,
    pub(super) walks_capped: usize,
    pub(super) bad_lines: usize,
    pub(super) unmatched_results: usize,
    pub(super) unknown_read_prefixes: usize,
    pub(super) results_not_measured: usize,
    pub(super) interrupted_or_persisted: usize,
    pub(super) calls_without_result: usize,
    pub(super) duplicates_dropped: usize,
    pub(super) stdout_not_separable: usize,
    pub(super) ids_not_queried: usize,
    pub(super) pairs_left_out: usize,
    pub(super) labels_over_cap: usize,
    pub(super) commands_over_cap: usize,
}

#[derive(Default, Clone, Copy, Serialize)]
pub(super) struct Totals {
    pub(super) calls: usize,
    pub(super) results: usize,
    pub(super) bytes: u64,
    pub(super) raw_tokens: u64,
    pub(super) measured: usize,
    pub(super) measured_raw_tokens: u64,
    pub(super) saved_tokens: u64,
}

#[derive(Default, Serialize)]
pub(super) struct AgentTotals {
    pub(super) files_read: usize,
    pub(super) calls: usize,
    pub(super) results: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ReadKind {
    Code,
    Markdown,
    Data,
    Other,
}

impl ReadKind {
    fn for_path(path: &Path) -> Self {
        match Language::from_path(path) {
            Some(Language::Markdown) => Self::Markdown,
            Some(Language::Json | Language::Yaml | Language::Toml) => Self::Data,
            Some(_) => Self::Code,
            None => Self::Other,
        }
    }
}

#[derive(Default)]
pub(super) struct Analysis {
    pub(super) counts: Counts,
    pub(super) sources_found: usize,
    pub(super) agents: BTreeMap<&'static str, AgentTotals>,
    pub(super) read_kinds: BTreeMap<ReadKind, Totals>,
    pub(super) commands: BTreeMap<(String, CommandStatus), Totals>,
    pub(super) families: BTreeMap<String, Totals>,
    pub(super) read_files: BTreeMap<PathBuf, Totals>,
    pub(super) session_paths: Vec<(AgentKind, PathBuf)>,
    pub(super) read_declines: BTreeMap<MeasureDecline, usize>,
    pub(super) bash_declines: BTreeMap<MeasureDecline, usize>,
    pub(super) read: Totals,
    pub(super) bash: Totals,
    pub(super) bash_bar_tokens: u64,
    pub(super) grep_bash_tokens: u64,
    pub(super) git_diff_tokens: u64,
    pub(super) outside_bar_tokens: u64,
    pub(super) marker_views: usize,
    pub(super) logged_views: usize,
    pub(super) views: usize,
    pub(super) reruns: usize,
    pub(super) join: Join,
}

pub(super) struct Bar {
    pub(super) numerator: u64,
    pub(super) denominator: u64,
    pub(super) percent: u64,
}

impl Bar {
    pub(super) fn met(&self) -> Option<bool> {
        (self.denominator != 0).then(|| {
            u128::from(self.numerator) * 100
                >= u128::from(self.denominator) * u128::from(self.percent)
        })
    }
}

impl Analysis {
    pub(super) fn bars(&self) -> [Bar; 3] {
        [
            Bar {
                numerator: self.grep_bash_tokens,
                denominator: self.bash_bar_tokens,
                percent: A3_BAR_PERCENT,
            },
            Bar {
                numerator: self.reruns as u64,
                denominator: self.views as u64,
                percent: A4_BAR_PERCENT,
            },
            Bar {
                numerator: self.git_diff_tokens,
                denominator: self.bash_bar_tokens,
                percent: A5_BAR_PERCENT,
            },
        ]
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Join {
    pub(super) sessions_queried: usize,
    pub(super) data: Option<JoinData>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct JoinData {
    pub(super) sessions_with_rows: usize,
    pub(super) rows: u64,
    pub(super) net_tokens: i128,
}

fn query_ledgers(
    store: &dyn AnalyticsStore,
    ids: &[&str],
) -> anyhow::Result<BTreeMap<String, LedgerTotals>> {
    store.query_session_ledgers(None, Some(ids))
}

fn finalize_join(
    ids: &BTreeMap<String, usize>,
    snapshot: impl FnOnce(&[&str]) -> SnapshotRead<BTreeMap<String, LedgerTotals>>,
) -> Join {
    let sessions_queried = ids.values().sum();
    let mut join = Join {
        sessions_queried,
        data: None,
    };
    if sessions_queried == 0 {
        return join;
    }
    let keys: Vec<_> = ids.keys().map(String::as_str).collect();
    if let SnapshotRead::Rows(rows) = snapshot(&keys) {
        let mut data = JoinData {
            sessions_with_rows: 0,
            rows: 0,
            net_tokens: 0,
        };
        for (id, ledger) in rows {
            if let Some(units) = ids.get(&id).filter(|_| ledger.rows > 0) {
                data.sessions_with_rows += units;
                data.rows += ledger.rows;
                data.net_tokens += ledger.net_tokens();
            }
        }
        if data.rows > 0 {
            join.data = Some(data);
        }
    }
    join
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PassPanicked;

pub(super) fn analyze(
    agent_filter: Option<AgentKind>,
    filter: &TimeFilter,
    read_paths: bool,
    debug_paths: bool,
) -> Result<Analysis, PassPanicked> {
    guard_pass(|| {
        let sources = session::discover_sources(agent_filter);
        if sources.is_empty() {
            return Analysis::default();
        }
        let tokenizer_ready = crate::tokens::cl100k_is_ready();
        let mut run = Merge::new(MAX_PAIRS_PER_RUN, MAX_LABELS_PER_RUN);
        run.report.sources_found = sources.len();
        let (units, readers) = list_sources(sources, filter, &mut run.report.counts);
        let (units, skipped, left_out) = select(
            units,
            filter.latest_only,
            MAX_SESSION_FILES_PER_RUN,
            DISCOVER_MAX_RUN_BYTES,
        );
        run.report.counts.files_skipped += skipped;
        run.report.counts.files_left_out += left_out;
        let available = thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        let pool = thread_pool(available).ok();
        run_units(
            units,
            &readers,
            pool.as_ref(),
            tokenizer_ready,
            read_paths,
            debug_paths,
            &mut run,
        );
        // Close the Cursor connection before the independent analytics read.
        drop(readers);
        run.report.join = finalize_join(&run.ids, |ids| {
            let Some(path) = analytics_db_path() else {
                return SnapshotRead::NoData;
            };
            read_snapshot(|| open_report_db(&path), |db| query_ledgers(db, ids))
        });
        run.report
    })
}

/// Keep the panic payload off stderr and restore the hook after the pass ends.
pub(super) fn guard_pass<T>(pass: impl FnOnce() -> T) -> Result<T, PassPanicked> {
    let guard = QuietPanicGuard::install();
    let report = panic::catch_unwind(AssertUnwindSafe(pass));
    drop(guard);
    report.map_err(|_| PassPanicked)
}

fn thread_pool(available: usize) -> Result<rayon::ThreadPool, rayon::ThreadPoolBuildError> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(available.clamp(1, DISCOVER_MAX_THREADS))
        .build()
}

type ParseText = fn(&str, &str) -> anyhow::Result<Vec<ToolInvocation>>;

enum Reader {
    Claude(PathBuf),
    Text {
        root: PathBuf,
        cap: u64,
        parse: ParseText,
    },
    Cursor(Box<ReadOnlySqlite>),
}

impl Reader {
    fn file_cap(&self) -> Option<u64> {
        match self {
            Self::Claude(_) => Some(DISCOVER_MAX_SESSION_BYTES),
            Self::Text { cap, .. } => Some(*cap),
            // Cursor units are rows. The provider checks the DB before it lists them.
            Self::Cursor(_) => None,
        }
    }
}

struct Unit {
    file: ScanFile,
    agent: AgentKind,
    source: usize,
    over_cap: bool,
}

fn list_sources(
    sources: Vec<SessionSource>,
    filter: &TimeFilter,
    counts: &mut Counts,
) -> (Vec<Unit>, Vec<Reader>) {
    let mut readers = Vec::with_capacity(sources.len());
    let mut units = Vec::new();
    for source in sources {
        let (agent, list, reader) = match source {
            SessionSource::ClaudeFiles(layout) => {
                let mut list = scan::list_files(&layout, filter);
                let reader = list.canonical_root.take().map(Reader::Claude);
                (AgentKind::ClaudeCode, list, reader)
            }
            SessionSource::TextFiles {
                agent,
                layout,
                cap,
                parse,
            } => {
                let mut list = scan::list_files(&layout, filter);
                let reader =
                    list.canonical_root
                        .take()
                        .map(|root| Reader::Text { root, cap, parse });
                (agent, list, reader)
            }
            SessionSource::CursorDb { path } => {
                let (db, files, list) = session::discover_cursor_list(&path, filter);
                (
                    AgentKind::Cursor,
                    SessionList { files, ..list },
                    db.map(|db| Reader::Cursor(Box::new(db))),
                )
            }
        };
        counts.files_skipped += list.skipped;
        counts.files_left_out += list.files_left_out;
        counts.nested_not_read += list.nested_not_read;
        counts.walks_capped += usize::from(list.entries_capped);
        if let Some(reader) = reader {
            let source = readers.len();
            let cap = reader.file_cap();
            readers.push(reader);
            units.extend(list.files.into_iter().map(|file| Unit {
                over_cap: cap.is_some_and(|cap| file.size > cap),
                file,
                agent,
                source,
            }));
        }
    }
    (units, readers)
}

fn select(
    mut units: Vec<Unit>,
    latest: bool,
    file_cap: usize,
    byte_cap: u64,
) -> (Vec<Unit>, usize, usize) {
    // Stable ties retain the Cursor list's key order, without naming the keys.
    units.sort_by(|a, b| {
        b.file
            .modified
            .cmp(&a.file.modified)
            .then_with(|| a.file.path.cmp(&b.file.path))
            .then_with(|| a.agent.cli_name().cmp(b.agent.cli_name()))
    });
    if latest {
        units.truncate(1);
    }
    let mut remaining = byte_cap;
    let count = units
        .iter()
        .take(file_cap)
        .take_while(|unit| {
            // An over-cap file takes a slot but adds no bytes to the run.
            if unit.over_cap {
                return true;
            }
            let Some(next) = remaining.checked_sub(unit.file.size) else {
                return false;
            };
            remaining = next;
            true
        })
        .count();
    let left_out = units.len() - count;
    units.truncate(count);
    units.retain(|unit| !unit.over_cap);
    let skipped = count - units.len();
    (units, skipped, left_out)
}

fn run_units(
    units: Vec<Unit>,
    readers: &[Reader],
    pool: Option<&rayon::ThreadPool>,
    tokenizer_ready: bool,
    read_paths: bool,
    debug_paths: bool,
    run: &mut Merge,
) {
    let mut units = VecDeque::from(units);
    for _ in 0..MAX_SESSION_FILES_PER_RUN {
        let Some(unit) = units.pop_front() else {
            break;
        };
        let available = run.remaining();
        let reader = &readers[unit.source];
        let complete = |run: &mut Merge, unit: Unit, tally: Option<FileTally>| {
            if debug_paths
                && (unit.agent != AgentKind::Cursor
                    || !run
                        .report
                        .session_paths
                        .iter()
                        .any(|(agent, _)| *agent == AgentKind::Cursor))
            {
                run.report.session_paths.push((unit.agent, unit.file.path));
            }
            match tally {
                Some(tally) => run.file(unit.agent, unit.file.session_id, tally),
                None => run.report.counts.files_skipped += 1,
            }
        };
        if let (Reader::Claude(root), Some(pool)) = (reader, pool) {
            let following = if available == 0 {
                0
            } else {
                wave_following(&unit, &units, pool.current_num_threads())
            };
            if following > 0 {
                let wave = std::iter::once(unit)
                    .chain(units.drain(..following))
                    .collect();
                run_claude_wave(wave, root, pool, tokenizer_ready, read_paths, run, complete);
                continue;
            }
        }
        let tally = match reader {
            Reader::Claude(root) => read_claude(
                &unit.file,
                root,
                tokenizer_ready,
                read_paths,
                available,
                Some(&run.seen),
            ),
            Reader::Text { root, cap, parse } => {
                scan::read_session_text(&unit.file.path, root, *cap)
                    .ok()
                    .and_then(|text| {
                        parse(&text, unit.file.session_id.as_deref().unwrap_or_default()).ok()
                    })
                    .map(|calls| read_other(calls, tokenizer_ready, read_paths, available))
            }
            Reader::Cursor(db) => unit
                .file
                .session_id
                .as_deref()
                .and_then(|key| session::discover_cursor_read(db, key, unit.file.size).ok())
                .map(|calls| read_other(calls, tokenizer_ready, read_paths, available)),
        };
        complete(run, unit, tally);
    }
}

/// Keep the buffers for one wave within the byte limit. A large file or a
/// serial provider ends the wave without a read-ahead.
fn wave_following(first: &Unit, units: &VecDeque<Unit>, threads: usize) -> usize {
    let Some(mut remaining) = MAX_CLAUDE_WAVE_BYTES.checked_sub(first.file.size) else {
        return 0;
    };
    units
        .iter()
        .take(threads.saturating_sub(1))
        .take_while(|unit| {
            if unit.source != first.source || unit.file.size > remaining {
                return false;
            }
            remaining -= unit.file.size;
            true
        })
        .count()
}

/// Each accepted call has a distinct serialized type value. That value holds
/// either `tool_use` or a Unicode escape. Count both in the admitted bytes to
/// bound the number of records without mistaking result size for call count.
fn claude_candidate_bound(bytes: &[u8]) -> usize {
    memchr::memmem::find_iter(bytes, b"tool_use").count()
        + memchr::memmem::find_iter(bytes, br"\u").count()
}

fn run_claude_wave(
    wave: Vec<Unit>,
    root: &Path,
    pool: &rayon::ThreadPool,
    tokenizer_ready: bool,
    read_paths: bool,
    run: &mut Merge,
    complete: impl Fn(&mut Merge, Unit, Option<FileTally>),
) {
    let available = run.remaining();
    let inputs: Vec<_> = pool.install(|| {
        wave.par_iter()
            .map(|unit| {
                let (mut reader, size) = open_claude(&unit.file, root)?;
                let mut bytes = Vec::with_capacity(size as usize);
                reader.read_to_end(&mut bytes).ok()?;
                let bound = claude_candidate_bound(&bytes);
                Some((bytes, bound))
            })
            .collect()
    });
    let fits = inputs
        .iter()
        .flatten()
        .map(|(_, bound)| bound)
        .sum::<usize>()
        <= available;
    let mut tallies = fits.then(|| {
        let tallies: Vec<_> = pool.install(|| {
            inputs
                .par_iter()
                .map(|input| {
                    let (bytes, bound) = input.as_ref()?;
                    tally_claude(
                        bytes.as_slice(),
                        tokenizer_ready,
                        read_paths,
                        *bound,
                        Some(&run.seen),
                    )
                })
                .collect()
        });
        tallies.into_iter()
    });
    // Keep selection order. If a preceding file accepted a duplicate id, use
    // the same bytes with the current id set before that id can fill a label slot.
    for (unit, input) in wave.into_iter().zip(inputs) {
        let cached = tallies.as_mut().and_then(Iterator::next).flatten();
        let tally = input.and_then(|(bytes, bound)| {
            if let Some(tally) = cached
                && !tally
                    .pairs
                    .iter()
                    .any(|pair| pair.has(HASHED) && run.seen.contains(&pair.id))
            {
                return Some(tally);
            }
            tally_claude(
                bytes.as_slice(),
                tokenizer_ready,
                read_paths,
                bound.min(run.remaining()),
                Some(&run.seen),
            )
        });
        complete(run, unit, tally);
    }
}

const HASHED: u8 = 1;
const RESULT: u8 = 2;
const ELIGIBLE: u8 = 4;
const GREP: u8 = 8;
const GIT_DIFF: u8 = 16;
const NOT_SEPARABLE: u8 = 32;
const COMMAND_OVER_CAP: u8 = 64;
const MEASURED: u8 = 128;

/// Keep Read kind in the same record space as the Bash status.
enum PairKind {
    Bash(CommandStatus),
    Read(ReadKind),
    Other,
}

struct PairRecord {
    id: u64,
    label: u32,
    raw: u32,
    saved: u32,
    bytes: u32,
    measured_raw: u32,
    kind: PairKind,
    flags: u8,
    decline: Option<MeasureDecline>,
}

const _: () = assert!(std::mem::size_of::<PairRecord>() <= 32);

impl Default for PairRecord {
    fn default() -> Self {
        Self {
            id: 0,
            label: 0,
            raw: 0,
            saved: 0,
            bytes: 0,
            measured_raw: 0,
            kind: PairKind::Other,
            flags: 0,
            decline: None,
        }
    }
}

impl PairRecord {
    fn has(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

impl Totals {
    fn add(&mut self, pair: &PairRecord) {
        self.calls += 1;
        self.results += usize::from(pair.has(RESULT));
        self.measured += usize::from(pair.has(MEASURED));
        self.raw_tokens += u64::from(pair.raw);
        self.bytes += u64::from(pair.bytes);
        self.measured_raw_tokens += u64::from(pair.measured_raw);
        self.saved_tokens += u64::from(pair.saved);
    }
}

#[derive(Default)]
struct FileTally {
    pairs: Vec<PairRecord>,
    labels: HashMap<String, u32>,
    paths: BTreeMap<usize, PathBuf>,
    views: ViewEvents,
    bad_lines: usize,
    unmatched_results: usize,
    pairs_left_out: usize,
    duplicates_dropped: usize,
}

struct Merge {
    report: Analysis,
    ids: BTreeMap<String, usize>,
    seen: HashSet<u64>,
    labels: HashSet<String>,
    pair_cap: usize,
    label_cap: usize,
    pairs: usize,
}

impl Merge {
    fn new(pair_cap: usize, label_cap: usize) -> Self {
        Self {
            report: Analysis::default(),
            ids: BTreeMap::new(),
            seen: HashSet::new(),
            labels: HashSet::new(),
            pair_cap,
            label_cap,
            pairs: 0,
        }
    }

    fn remaining(&self) -> usize {
        self.pair_cap - self.pairs
    }

    fn file(&mut self, agent: AgentKind, id: Option<String>, tally: FileTally) {
        let counts = &mut self.report.counts;
        counts.files_read += 1;
        counts.bad_lines += tally.bad_lines;
        counts.unmatched_results += tally.unmatched_results;
        counts.pairs_left_out += tally.pairs_left_out;
        counts.duplicates_dropped += tally.duplicates_dropped;
        if let Some(id) = id.filter(|id| is_safe_session_id(id)) {
            *self.ids.entry(id).or_default() += 1;
        } else {
            counts.ids_not_queried += 1;
        }
        let mut labels = vec![String::new(); tally.labels.len()];
        for (label, index) in tally.labels {
            labels[index as usize] = label;
        }
        let mut paths = tally.paths;
        let mut rejected = Vec::new();
        let mut calls = 0;
        let mut results = 0;
        for (i, pair) in tally.pairs.into_iter().enumerate() {
            let label = match pair.label {
                OTHER_LABEL_INDEX | OVER_CAP_LABEL_INDEX => OTHER_LABEL,
                index => &labels[index as usize],
            };
            let has_result = pair.has(RESULT);
            if self.add(pair, label, paths.remove(&i)) {
                calls += 1;
                results += usize::from(has_result);
            } else {
                rejected.push(i);
            }
        }
        let agent_totals = self.report.agents.entry(agent.cli_name()).or_default();
        agent_totals.files_read += 1;
        agent_totals.calls += calls;
        agent_totals.results += results;
        tally.views.without(&rejected).merge(&mut self.report);
    }

    fn add(&mut self, pair: PairRecord, label: &str, path: Option<PathBuf>) -> bool {
        let counts = &mut self.report.counts;
        if self.pairs == self.pair_cap {
            counts.pairs_left_out += 1;
            return false;
        }
        if pair.has(HASHED) && !self.seen.insert(pair.id) {
            counts.duplicates_dropped += 1;
            return false;
        }
        self.pairs += 1;
        let label = if pair.label == OVER_CAP_LABEL_INDEX {
            counts.labels_over_cap += 1;
            OTHER_LABEL
        } else if label == OTHER_LABEL || self.labels.contains(label) {
            label
        } else if self.labels.len() < self.label_cap {
            self.labels.insert(label.to_owned());
            label
        } else {
            counts.labels_over_cap += 1;
            OTHER_LABEL
        };
        counts.calls_without_result += usize::from(!pair.has(RESULT));
        counts.stdout_not_separable += usize::from(pair.has(NOT_SEPARABLE));
        counts.commands_over_cap += usize::from(pair.has(COMMAND_OVER_CAP));
        if let Some(decline) = pair.decline {
            counts.results_not_measured += 1;
            match pair.kind {
                PairKind::Read(_) => *self.report.read_declines.entry(decline).or_default() += 1,
                PairKind::Bash(_) => *self.report.bash_declines.entry(decline).or_default() += 1,
                _ => {}
            }
            counts.unknown_read_prefixes +=
                usize::from(decline == MeasureDecline::UnknownReadPrefix);
            counts.interrupted_or_persisted +=
                usize::from(decline == MeasureDecline::InterruptedOrPersisted);
        }
        if let PairKind::Bash(status) = pair.kind {
            self.report
                .commands
                .entry((label.to_owned(), status))
                .or_default()
                .add(&pair);
            self.report.bash.add(&pair);
            let raw = u64::from(pair.raw);
            if pair.has(ELIGIBLE) {
                self.report.bash_bar_tokens += raw;
                if pair.has(GREP) {
                    self.report.grep_bash_tokens += raw;
                }
                if pair.has(GIT_DIFF) {
                    self.report.git_diff_tokens += raw;
                }
            } else {
                self.report.outside_bar_tokens += raw;
            }
            self.report
                .families
                .entry("Bash".into())
                .or_default()
                .add(&pair);
        } else {
            self.report
                .families
                .entry(label.to_owned())
                .or_default()
                .add(&pair);
        }
        if let PairKind::Read(kind) = pair.kind {
            self.report.read.add(&pair);
            self.report.read_kinds.entry(kind).or_default().add(&pair);
            if let Some(path) = path {
                self.report.read_files.entry(path).or_default().add(&pair);
            }
        }
        true
    }
}

fn read_claude(
    file: &ScanFile,
    root: &Path,
    ready: bool,
    read_paths: bool,
    limit: usize,
    seen: Option<&HashSet<u64>>,
) -> Option<FileTally> {
    let (reader, _) = open_claude(file, root)?;
    tally_claude(reader, ready, read_paths, limit, seen)
}

fn open_claude(file: &ScanFile, root: &Path) -> Option<(impl BufRead, u64)> {
    let (handle, size_at_open) =
        scan::open_session_file(&file.path, root, DISCOVER_MAX_SESSION_BYTES).ok()?;
    // The run and the wave reserve only the bytes from the walk.
    let size = size_at_open.min(file.size);
    Some((scan::session_reader(handle, size), size))
}

fn tally_claude(
    reader: impl BufRead,
    ready: bool,
    read_paths: bool,
    limit: usize,
    seen: Option<&HashSet<u64>>,
) -> Option<FileTally> {
    let mut tally = FileTally::default();
    let mut memo = ReadMemo::default();
    let mut local = HashSet::new();
    let counts = scan_claude_session(reader, ScanCaps::default(), |pair| {
        if tally.pairs.len() == limit {
            tally.pairs_left_out += 1;
            return;
        }
        let id = (!pair.id.is_empty()).then(|| scan_hash(&pair.id));
        if let (Some(seen), Some(id)) = (seen, id)
            && (seen.contains(&id) || !local.insert(id))
        {
            tally.duplicates_dropped += 1;
            return;
        }
        tally.record(pair, id, ready, read_paths, &mut memo);
    });
    if counts.read_error {
        return None;
    }
    tally.bad_lines = counts.bad_lines;
    tally.unmatched_results = counts.unmatched_results;
    Some(tally)
}

fn read_other(
    calls: Vec<ToolInvocation>,
    ready: bool,
    read_paths: bool,
    limit: usize,
) -> FileTally {
    let mut tally = FileTally {
        pairs_left_out: calls.len().saturating_sub(limit),
        ..FileTally::default()
    };
    let mut memo = ReadMemo::default();
    for (call_index, call) in calls.into_iter().take(limit).enumerate() {
        let (family, input) = match call.input {
            ToolInput::Bash { command } => (
                ScanFamily::Bash,
                ScanInput::Bash {
                    command: Some(command),
                },
            ),
            ToolInput::Read { file_path: path } => (
                ScanFamily::Read,
                ScanInput::Read {
                    path_hash: scan_hash(&path),
                    path,
                    partial: false,
                },
            ),
            ToolInput::Grep { .. } => (ScanFamily::Grep, ScanInput::Other),
            _ => (ScanFamily::Other, ScanInput::Other),
        };
        let pair = ScanPair {
            id: String::new(),
            call_index,
            family,
            input,
            tool_name: call.tool_name,
            result: call.result.map(|result| ScanResult {
                text: Cow::Owned(result.content),
                is_error: result.is_error,
                streams: None,
                interrupted: false,
                persisted: false,
            }),
        };
        tally.record(pair, None, ready, read_paths, &mut memo);
    }
    tally
}

impl FileTally {
    fn record(
        &mut self,
        pair: ScanPair<'_>,
        id: Option<u64>,
        ready: bool,
        read_paths: bool,
        memo: &mut ReadMemo,
    ) {
        let mut record = PairRecord {
            id: id.unwrap_or_default(),
            ..PairRecord::default()
        };
        if id.is_some() {
            record.flags |= HASHED;
        }
        if let Some(result) = &pair.result {
            record.flags |= RESULT;
            record.bytes = result.text.len() as u32;
        }
        let result = pair.result.as_ref();
        let mut label = None;
        let mut measured = None;
        let mut path = None;
        let event_index = self.views.events.len();
        match pair.input {
            ScanInput::Bash { command } => {
                let label_data = measure::label_command(command.as_deref().unwrap_or_default());
                record.flags |= bar_flags(&label_data);
                if label_data.over_cap || command.is_none() {
                    record.flags |= COMMAND_OVER_CAP;
                }
                record.kind = PairKind::Bash(label_data.status);
                label = Some(label_data.label);
                let marker = result.is_some_and(|result| {
                    has_marker(&result.text)
                        || result.streams.as_ref().is_some_and(|(stdout, stderr)| {
                            has_marker(stdout) || has_marker(stderr)
                        })
                });
                self.views.bash(
                    pair.call_index,
                    command.as_deref().unwrap_or_default(),
                    marker,
                );
                if let Some(result) = result {
                    let view = measure::measure_bash(command.as_deref(), result);
                    // A successful view already counted its full, untrimmed input.
                    // The bars still count stored text if the streams differ.
                    record.raw = if ready
                        && let Ok(tokens) = view.outcome
                        && result
                            .streams
                            .as_ref()
                            .is_none_or(|(stdout, _)| stdout == &result.text)
                    {
                        tokens.raw
                    } else {
                        measure::count_stored_tokens(&result.text, ready).unwrap_or_default()
                    } as u32;
                    if view.stdout_not_separable {
                        record.flags |= NOT_SEPARABLE;
                    }
                    measured = Some(view.outcome);
                }
            }
            ScanInput::Read {
                path: file,
                path_hash,
                partial,
            } => {
                self.views.read(pair.call_index, path_hash);
                record.kind = PairKind::Read(ReadKind::for_path(Path::new(&file)));
                if let Some(result) = result {
                    measured = Some(measure::measure_read(
                        Path::new(&file),
                        partial,
                        result,
                        ready,
                        memo,
                    ));
                    if read_paths {
                        path = Some(PathBuf::from(file));
                    }
                }
            }
            ScanInput::Other if pair.family == ScanFamily::Grep => {
                if let Some(result) = result {
                    record.raw =
                        measure::measure_grep(&result.text, ready).unwrap_or_default() as u32;
                }
            }
            ScanInput::Other => {}
        }
        if let Some(event) = self.views.events.get_mut(event_index) {
            event.pair = self.pairs.len();
        }
        if let Some(measured) = measured {
            match measured {
                Ok(tokens) => {
                    record.flags |= MEASURED;
                    record.measured_raw = tokens.raw as u32;
                    record.saved = tokens.saving() as u32;
                    if matches!(record.kind, PairKind::Read(_)) {
                        record.raw = record.measured_raw;
                    }
                }
                Err(decline) => record.decline = Some(decline),
            }
        }
        let label = label.unwrap_or_else(|| {
            measure::family_label(match pair.family {
                ScanFamily::Read => "Read",
                ScanFamily::Bash => "Bash",
                ScanFamily::Grep => "Grep",
                _ => &pair.tool_name,
            })
        });
        record.label = if label == OTHER_LABEL {
            OTHER_LABEL_INDEX
        } else if let Some(&index) = self.labels.get(&label) {
            index
        } else if self.labels.len() < MAX_LABELS_PER_RUN {
            let index = self.labels.len() as u32;
            self.labels.insert(label, index);
            index
        } else {
            OVER_CAP_LABEL_INDEX
        };
        if let Some(path) = path {
            self.paths.insert(self.pairs.len(), path);
        }
        self.pairs.push(record);
    }
}

fn bar_flags(label: &CommandLabel) -> u8 {
    match label.head.as_deref() {
        Some("grep" | "rg") => ELIGIBLE | GREP,
        Some(_) if label.label == "git diff" => ELIGIBLE | GIT_DIFF,
        Some(_) => ELIGIBLE,
        None => 0,
    }
}

fn has_marker(text: &str) -> bool {
    text.lines().any(|line| {
        POST_VIEW_MARKER_PREFIXES
            .iter()
            .any(|prefix| line.starts_with(prefix))
    })
}

#[derive(Default)]
struct ViewEvents {
    events: Vec<ViewEvent>,
}

#[derive(Default)]
struct ViewEvent {
    index: usize,
    pair: usize,
    command: Option<u64>,
    path: Option<u64>,
    marker: bool,
    logged: bool,
    passthrough: bool,
}

impl ViewEvents {
    fn bash(&mut self, index: usize, command: &str, marker: bool) {
        let command = if command.len() <= measure::MAX_COMMAND_BYTES {
            command
        } else {
            ""
        };
        let (command, origin, passthrough) = strip_assignments(command);
        let (first, rest) = word(command);
        let logged = origin.is_some() || (first == "skim" && !rest.is_empty());
        let canonical = if first == "skim" { rest } else { command }.trim_end();
        let tagged_cat_path = (origin == Some("cat") && first == "skim")
            .then(|| shell_word(canonical).map(|(path, _)| path))
            .flatten();
        let cat_path = if let Some(path) = tagged_cat_path {
            literal_path(path)
        } else {
            let (head, path) = word(canonical);
            (head == "cat")
                .then(|| literal_path(path.strip_prefix("-- ").unwrap_or(path).trim()))
                .flatten()
        };
        if !marker && !logged && !passthrough {
            return;
        }
        self.events.push(ViewEvent {
            index,
            marker,
            logged,
            passthrough,
            command: if let Some(path) = tagged_cat_path {
                Some(scan_hash(&format!("cat {path}")))
            } else {
                (!canonical.is_empty()).then(|| scan_hash(canonical))
            },
            path: (marker || logged)
                .then_some(cat_path)
                .flatten()
                .map(scan_hash),
            ..ViewEvent::default()
        });
    }

    fn read(&mut self, index: usize, path: u64) {
        self.events.push(ViewEvent {
            index,
            path: Some(path),
            ..ViewEvent::default()
        });
    }

    fn without(mut self, rejected: &[usize]) -> Self {
        self.events
            .retain(|event| rejected.binary_search(&event.pair).is_err());
        self
    }

    fn merge(mut self, report: &mut Analysis) {
        self.events.sort_unstable_by_key(|event| event.index);
        let mut window: VecDeque<ViewEvent> = VecDeque::with_capacity(RERUN_WINDOW_CALLS);
        for event in self.events {
            while window
                .front()
                .is_some_and(|view| event.index - view.index > RERUN_WINDOW_CALLS)
            {
                window.pop_front();
            }
            let read = !event.marker && !event.logged && !event.passthrough;
            if window.iter().any(|view| {
                event.index > view.index
                    && ((event.passthrough
                        && event.command.is_some()
                        && view.command == event.command)
                        || (read && event.path.is_some() && view.path == event.path))
            }) {
                report.reruns += 1;
            }
            report.marker_views += usize::from(event.marker);
            report.logged_views += usize::from(event.logged);
            if event.marker || event.logged {
                report.views += 1;
                window.push_back(event);
            }
        }
    }
}

fn word(text: &str) -> (&str, &str) {
    let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    (first, rest.trim_start())
}

pub(super) fn strip_assignments(text: &str) -> (&str, Option<&str>, bool) {
    let mut rest = text.trim_start();
    let mut origin = None;
    let mut passthrough = false;
    for _ in 0..text.len() {
        let Some((key, _)) = rest.split_once('=') else {
            break;
        };
        if key.is_empty()
            || key.as_bytes()[0].is_ascii_digit()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            break;
        }
        let Some((first, tail)) = shell_word(rest) else {
            break;
        };
        let value = &first[key.len() + 1..];
        if key == REWRITE_ORIGIN_ENV {
            origin = Some(value);
        }
        if key == "SKIM_PASSTHROUGH" {
            passthrough = literal_path(value) == Some("1");
        }
        rest = tail;
    }
    (rest, origin, passthrough)
}

/// Find one bounded shell word without expansion or unescape. Only the caller
/// decides whether a word is a literal path or a leading assignment.
fn shell_word(text: &str) -> Option<(&str, &str)> {
    let mut quote = None;
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
        } else if let Some(open) = quote {
            if ch == open {
                quote = None;
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            return Some((&text[..index], text[index..].trim_start()));
        } else if "|&;<>()".contains(ch) {
            return None;
        }
    }
    (!text.is_empty() && quote.is_none() && !escaped).then_some((text, ""))
}

fn literal_path(path: &str) -> Option<&str> {
    match path.as_bytes().first()? {
        b'\'' => path
            .strip_prefix('\'')?
            .strip_suffix('\'')
            .filter(|path| !path.contains('\'')),
        b'"' => path
            .strip_prefix('"')?
            .strip_suffix('"')
            .filter(|path| !path.contains(['"', '$', '`', '\\'])),
        b'-' => None,
        _ => (!path.contains(|c: char| c.is_whitespace() || "|&;<>`$\\\"'(){}[]*?~".contains(c)))
            .then_some(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs::{self, File, FileTimes, OpenOptions};
    use std::io::Write;
    use std::time::{Duration, UNIX_EPOCH};

    fn layout(root: &Path) -> scan::SessionLayout {
        scan::SessionLayout {
            root: root.to_owned(),
            file_depth: 1,
            name_prefix: None,
            count_nested: false,
        }
    }

    fn text_source(root: &Path, cap: u64) -> SessionSource {
        SessionSource::TextFiles {
            agent: AgentKind::GeminiCli,
            layout: layout(root),
            cap,
            parse: |text, _| {
                serde_json::from_str::<Vec<serde_json::Value>>(text)?;
                Ok(Vec::new())
            },
        }
    }

    fn append(path: &Path, line: &str) {
        OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(line.as_bytes())
            .unwrap();
    }

    #[test]
    fn claude_growth_after_list_reads_only_the_listed_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        fs::write(&path, "{}\n").unwrap();
        let mut run = Merge::new(MAX_PAIRS_PER_RUN, MAX_LABELS_PER_RUN);
        let (units, readers) = list_sources(
            vec![SessionSource::ClaudeFiles(layout(dir.path()))],
            &TimeFilter::default(),
            &mut run.report.counts,
        );
        append(&path, "not JSON\n");

        run_units(units, &readers, None, false, false, false, &mut run);
        let counts = &run.report.counts;
        assert_eq!(
            (counts.files_read, counts.files_skipped, counts.bad_lines),
            (1, 0, 0)
        );
    }

    #[test]
    fn claude_growth_after_a_partial_line_counts_a_bad_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        fs::write(&path, "{}\n{").unwrap();
        let mut run = Merge::new(MAX_PAIRS_PER_RUN, MAX_LABELS_PER_RUN);
        let (units, readers) = list_sources(
            vec![SessionSource::ClaudeFiles(layout(dir.path()))],
            &TimeFilter::default(),
            &mut run.report.counts,
        );
        append(&path, "}\n");

        run_units(units, &readers, None, false, false, false, &mut run);
        let counts = &run.report.counts;
        assert_eq!(
            (counts.files_read, counts.files_skipped, counts.bad_lines),
            (1, 0, 1)
        );
    }

    #[test]
    fn text_growth_after_list_reads_the_whole_document() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        fs::write(&path, "[\n").unwrap();
        let mut run = Merge::new(MAX_PAIRS_PER_RUN, MAX_LABELS_PER_RUN);
        let (units, readers) = list_sources(
            vec![text_source(dir.path(), 16)],
            &TimeFilter::default(),
            &mut run.report.counts,
        );
        append(&path, "]\n");

        run_units(units, &readers, None, false, false, false, &mut run);
        let counts = &run.report.counts;
        assert_eq!((counts.files_read, counts.files_skipped), (1, 0));
    }

    #[test]
    fn text_above_provider_cap_does_not_charge_the_run_budget() {
        let dir = tempfile::tempdir().unwrap();
        for (name, text, seconds) in [("large.jsonl", "[0]\n\n", 2), ("small.jsonl", "[]\n\n", 1)] {
            let path = dir.path().join(name);
            fs::write(&path, text).unwrap();
            File::open(&path)
                .unwrap()
                .set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(seconds)))
                .unwrap();
        }
        let mut run = Merge::new(MAX_PAIRS_PER_RUN, MAX_LABELS_PER_RUN);
        let (units, readers) = list_sources(
            vec![text_source(dir.path(), 4)],
            &TimeFilter {
                since: None,
                latest_only: false,
            },
            &mut run.report.counts,
        );
        let (selected, skipped, left_out) = select(units, false, 2, 5);
        run.report.counts.files_skipped += skipped;
        run.report.counts.files_left_out += left_out;

        run_units(selected, &readers, None, false, false, false, &mut run);
        let counts = &run.report.counts;
        assert_eq!(
            (
                counts.files_read,
                counts.files_skipped,
                counts.files_left_out
            ),
            (1, 1, 0)
        );
    }

    fn unit(name: &str, time: u64, size: u64) -> Unit {
        Unit {
            file: ScanFile {
                path: name.into(),
                modified: UNIX_EPOCH + Duration::from_secs(time),
                size,
                session_id: Some(name.into()),
            },
            agent: AgentKind::ClaudeCode,
            source: 0,
            over_cap: size > DISCOVER_MAX_SESSION_BYTES,
        }
    }

    #[test]
    fn pool_matches_serial_when_duplicate_would_fill_local_label_table() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let call = |id: usize, name: &str| {
            format!(
                "{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"id\":\"{id}\",\"name\":\"{name}\"}}]}}}}\n"
            )
        };
        let mut later = call(0, "Discard");
        for i in 1..MAX_LABELS_PER_RUN {
            later.push_str(&call(i, &format!("Tool{i}")));
        }
        later.push_str(&call(MAX_LABELS_PER_RUN, "Seen"));
        let units = || {
            [
                ("first.jsonl", call(0, "Seen")),
                ("second.jsonl", later.clone()),
            ]
            .into_iter()
            .map(|(name, text)| {
                let mut unit = unit(name, 0, text.len() as u64);
                unit.file.path = root.join(name);
                std::fs::write(&unit.file.path, text).unwrap();
                unit
            })
            .collect()
        };
        let readers = [Reader::Claude(root.clone())];
        let pool = thread_pool(2).unwrap();
        for pool in [None, Some(&pool)] {
            let mut run = Merge::new(MAX_PAIRS_PER_RUN, MAX_LABELS_PER_RUN);
            run_units(units(), &readers, pool, false, false, false, &mut run);
            assert_eq!(run.report.counts.duplicates_dropped, 1);
            assert_eq!(run.report.counts.labels_over_cap, 0);
            assert_eq!(run.report.families["Seen"].calls, 2);
        }
    }

    #[test]
    fn wave_admits_multiple_large_sessions_but_not_the_next_provider() {
        let first = unit("first", 3, 25 * 1024 * 1024);
        let mut serial = unit("serial", 1, 1);
        serial.source = 1;
        let next = VecDeque::from([unit("next", 2, 25 * 1024 * 1024), serial]);
        assert_eq!(wave_following(&first, &next, 8), 1);
        assert_eq!(wave_following(&first, &next, 1), 0);
        let large = unit("large", 4, MAX_CLAUDE_WAVE_BYTES);
        assert_eq!(wave_following(&large, &next, 8), 0);
    }

    #[test]
    fn candidate_bound_includes_escaped_tool_use_types() {
        let input = concat!(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use"},{"type":"t"#,
            "\\",
            r#"u006fol_use"}]}}"#,
        )
        .as_bytes();
        let bound = claude_candidate_bound(input);
        let tally = tally_claude(input, false, false, bound, None).unwrap();
        assert_eq!(tally.pairs.len(), 2);
        assert_eq!(tally.pairs_left_out, 0);
    }

    #[test]
    fn default_byte_budget_accepts_one_gib_and_leaves_out_the_next_file() {
        let units = vec![unit("newer", 2, 1 << 30), unit("older", 1, 1)];
        let (selected, _, omitted) = select(
            units,
            false,
            MAX_SESSION_FILES_PER_RUN,
            DISCOVER_MAX_RUN_BYTES,
        );
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].file.path, Path::new("newer"));
        assert_eq!(omitted, 1);
    }

    #[test]
    fn over_cap_file_does_not_leave_later_files_out() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let units = [
            unit("large.jsonl", 3, DISCOVER_MAX_SESSION_BYTES + 1),
            unit("first.jsonl", 2, 1),
            unit("second.jsonl", 1, 1),
        ]
        .into_iter()
        .map(|mut unit| {
            unit.file.path = root.join(&unit.file.path);
            std::fs::File::create(&unit.file.path)
                .unwrap()
                .set_len(unit.file.size)
                .unwrap();
            unit
        })
        .collect();
        let (selected, skipped, left_out) = select(units, false, 3, DISCOVER_MAX_RUN_BYTES);
        let mut run = Merge::new(MAX_PAIRS_PER_RUN, MAX_LABELS_PER_RUN);
        assert_eq!(skipped, 1);
        assert_eq!(left_out, 0);
        run_units(
            selected,
            &[Reader::Claude(root)],
            None,
            false,
            false,
            false,
            &mut run,
        );

        assert_eq!(run.report.counts.files_read, 2);
    }

    #[test]
    fn files_select_in_a_fixed_order_until_the_file_cap_or_byte_budget() {
        let units = || {
            vec![
                unit("z", 2, 1),
                unit("b", 3, 3),
                unit("a", 3, 2),
                unit("x", 1, 1),
            ]
        };
        for (files, bytes) in [(2, 9), (8, 5)] {
            let (selected, _, omitted) = select(units(), false, files, bytes);
            assert_eq!(omitted, 2);
            assert_eq!(
                selected
                    .iter()
                    .map(|u| u.file.path.to_str().unwrap())
                    .collect::<Vec<_>>(),
                ["a", "b"]
            );
        }
        let (selected, _, _) = select(units(), true, 8, 9);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].file.path, Path::new("a"));
    }

    #[test]
    fn memo_keeps_at_most_4096_entries() {
        assert!(crate::tokens::cl100k_is_ready());
        let mut memo = ReadMemo::default();
        for i in 0..=4096 {
            let result = ScanResult {
                text: Cow::Owned(format!("1\tfn fixture_{i}() {{}}")),
                is_error: false,
                streams: None,
                interrupted: false,
                persisted: false,
            };
            assert!(
                measure::measure_read(Path::new("fixture.rs"), false, &result, true, &mut memo)
                    .is_ok()
            );
        }
        assert_eq!(memo.len(), 4096);
    }

    #[test]
    fn pool_threads_are_at_most_eight() {
        for (available, expected) in [(0, 1), (3, 3), (32, 8)] {
            assert_eq!(
                thread_pool(available)
                    .unwrap()
                    .install(rayon::current_num_threads),
                expected
            );
        }
    }

    fn record(family: ScanFamily, id: Option<u64>, raw: u32, flags: u8) -> PairRecord {
        PairRecord {
            kind: match family {
                ScanFamily::Bash => PairKind::Bash(CommandStatus::Unhandled),
                ScanFamily::Read => PairKind::Read(ReadKind::Other),
                _ => PairKind::Other,
            },
            id: id.unwrap_or_default(),
            raw,
            flags: flags | if id.is_some() { HASHED } else { 0 },
            ..PairRecord::default()
        }
    }

    fn add(run: &mut Merge, record: PairRecord, label: &str) {
        run.add(record, label, None);
    }

    #[test]
    fn pairs_dedupe_on_the_id_hash_across_files() {
        let mut run = Merge::new(9, 9);
        add(
            &mut run,
            record(ScanFamily::Bash, Some(9), 10, ELIGIBLE | RESULT),
            "git diff",
        );
        add(
            &mut run,
            record(ScanFamily::Bash, Some(9), 20, ELIGIBLE | RESULT),
            "git diff",
        );
        assert_eq!(run.report.counts.duplicates_dropped, 1);
        assert_eq!(run.report.bash_bar_tokens, 10);
    }

    #[test]
    fn other_provider_pairs_are_never_dropped() {
        let mut run = Merge::new(9, 9);
        for _ in 0..2 {
            add(
                &mut run,
                record(ScanFamily::Bash, None, 10, ELIGIBLE | RESULT),
                "git diff",
            );
        }
        assert_eq!(run.report.bash_bar_tokens, 20);
        assert_eq!(run.report.counts.duplicates_dropped, 0);
    }

    #[test]
    fn file_tally_bounds_labels_and_counts_overflow_as_other() {
        let mut tally = FileTally::default();
        let mut memo = ReadMemo::default();
        let overflow = format!("Tool{MAX_LABELS_PER_RUN}");
        let labels = (0..=MAX_LABELS_PER_RUN).map(|i| format!("Tool{i}")).chain([
            overflow,
            "Tool0".into(),
            "invalid label".into(),
        ]);
        for (call_index, tool_name) in labels.enumerate() {
            tally.record(
                ScanPair {
                    id: String::new(),
                    call_index,
                    family: ScanFamily::Other,
                    input: ScanInput::Other,
                    tool_name,
                    result: None,
                },
                None,
                false,
                false,
                &mut memo,
            );
        }
        assert_eq!(tally.labels.len(), MAX_LABELS_PER_RUN);

        let mut run = Merge::new(MAX_PAIRS_PER_RUN, MAX_LABELS_PER_RUN);
        run.file(AgentKind::ClaudeCode, None, tally);
        assert_eq!(run.report.families["(other)"].calls, 3);
        assert_eq!(run.report.families["Tool0"].calls, 2);
        assert_eq!(run.report.counts.labels_over_cap, 2);
    }

    #[test]
    fn pool_and_serial_merge_use_the_same_file_order_at_the_label_cap() {
        let home = tempfile::tempdir().unwrap();
        let units = || {
            let make_unit = |name, time, label, count| {
                let text = format!(
                    "{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"tool_use\",\"name\":\"{label}\",\"input\":{{}}}}]}}}}\n"
                )
                .repeat(count);
                let mut unit = unit(name, time, text.len() as u64);
                unit.file.path = home.path().join(name);
                std::fs::write(&unit.file.path, text).unwrap();
                unit
            };
            // Give the first selected file more work so the later file can finish first.
            let units = vec![
                make_unit("older.jsonl", 1, "Older", 1),
                make_unit("newer.jsonl", 2, "Newer", 1024),
            ];
            select(units, false, 2, DISCOVER_MAX_RUN_BYTES).0
        };
        let readers = [Reader::Claude(home.path().canonicalize().unwrap())];
        let pool = thread_pool(2).unwrap();
        for pool in [None, Some(&pool)] {
            let mut run = Merge::new(MAX_PAIRS_PER_RUN, 1);
            run_units(units(), &readers, pool, false, false, false, &mut run);
            assert_eq!(run.report.families.len(), 2);
            assert_eq!(run.report.families["Newer"].calls, 1024);
            assert_eq!(run.report.families["(other)"].calls, 1);
            assert_eq!(run.report.counts.labels_over_cap, 1);
        }
    }

    #[test]
    fn pair_cap_and_label_cap_count_the_rest() {
        let mut run = Merge::new(3, 1);
        for label in ["ls", "df", "ls", "cat"] {
            add(
                &mut run,
                record(ScanFamily::Bash, None, 1, ELIGIBLE | RESULT),
                label,
            );
        }
        assert_eq!(run.report.counts.pairs_left_out, 1);
        assert_eq!(run.report.counts.labels_over_cap, 1);
        assert_eq!(
            run.report
                .commands
                .iter()
                .find(|(k, _)| k.0 == "ls")
                .unwrap()
                .1
                .calls,
            2
        );
        assert_eq!(
            run.report
                .commands
                .iter()
                .find(|(k, _)| k.0 == "(other)")
                .unwrap()
                .1
                .calls,
            1
        );
    }

    #[test]
    fn bars_meet_at_the_bar_and_not_below() {
        let mut report = Analysis {
            bash_bar_tokens: 100,
            grep_bash_tokens: 10,
            git_diff_tokens: 9,
            marker_views: 10,
            logged_views: 10,
            views: 20,
            reruns: 1,
            ..Analysis::default()
        };
        assert_eq!(
            report.bars().map(|b| b.met()),
            [Some(true), Some(true), Some(false)]
        );
        report.views = 25;
        assert_eq!(report.bars()[1].met(), Some(false));
        report.reruns = 0;
        assert_eq!(report.bars()[1].met(), Some(false));
    }

    #[test]
    fn bars_with_a_zero_denominator_give_no_data() {
        assert_eq!(Analysis::default().bars().map(|b| b.met()), [None; 3]);
    }

    #[test]
    fn views_of_both_kinds_count_apart_and_the_window_is_five_calls() {
        let mut file = ViewEvents::default();
        let marker = format!("{} fixture", POST_VIEW_MARKER_PREFIXES[0]);
        file.bash(9, "SKIM_PASSTHROUGH=1 git diff", false);
        file.bash(2, "skim cat 'a b.rs'", false);
        file.bash(3, "git diff", has_marker(&marker));
        file.read(7, scan_hash("a b.rs"));
        file.bash(8, "MODE=x SKIM_PASSTHROUGH=1 git diff", false);
        let mut report = Analysis::default();
        file.merge(&mut report);
        assert_eq!(
            (
                report.marker_views,
                report.logged_views,
                report.views,
                report.reruns
            ),
            (1, 1, 2, 2)
        );
    }

    #[test]
    fn views_match_tagged_cat_paths_and_skip_quoted_assignments() {
        let mut file = ViewEvents::default();
        file.bash(
            1,
            "MODE='a b' SKIM_REWRITTEN_FROM=cat skim 'a b.rs' --mode=pseudo",
            false,
        );
        file.read(2, scan_hash("a b.rs"));
        file.bash(3, "MODE='a b' git diff", true);
        file.bash(4, "MODE='x y' SKIM_PASSTHROUGH=1 git diff", false);
        let mut report = Analysis::default();
        file.merge(&mut report);
        assert_eq!(
            (
                report.marker_views,
                report.logged_views,
                report.views,
                report.reruns
            ),
            (1, 1, 2, 2)
        );
    }

    #[test]
    fn cursor_writer_commits_after_list_and_deleted_row_counts_as_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.db");
        let mut writer = rusqlite::Connection::open(&path).unwrap();
        writer.busy_timeout(Duration::ZERO).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode = DELETE;
             CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value);
             INSERT INTO cursorDiskKV VALUES ('composer.gone', '{}'), ('composer.kept', '{}');",
            )
            .unwrap();
        let mut run = Merge::new(MAX_PAIRS_PER_RUN, MAX_LABELS_PER_RUN);
        let (units, readers) = list_sources(
            vec![SessionSource::CursorDb { path }],
            &TimeFilter::default(),
            &mut run.report.counts,
        );
        assert_eq!(units.len(), 2);
        let write = writer.transaction().unwrap();
        write
            .execute("DELETE FROM cursorDiskKV WHERE key = ?1", ["composer.gone"])
            .unwrap();
        write
            .commit()
            .expect("writer must commit while the discover reader is still open");

        run_units(units, &readers, None, false, false, false, &mut run);
        let counts = &run.report.counts;
        assert_eq!((counts.files_read, counts.files_skipped), (1, 1));
    }

    #[test]
    fn cursor_selection_counts_stored_bytes_without_fetching_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE cursorDiskKV (key TEXT PRIMARY KEY, value); INSERT INTO cursorDiskKV VALUES ('composer.a', 'é'), ('composer.b', x'ff');").unwrap();
        drop(db);
        let filter = TimeFilter {
            since: None,
            latest_only: false,
        };
        let mut counts = Counts::default();
        let (units, _readers) =
            list_sources(vec![SessionSource::CursorDb { path }], &filter, &mut counts);
        let (selected, skipped, left_out) = select(units, false, 9, 2);
        assert_eq!(
            (counts.files_skipped + skipped, selected.len(), left_out),
            (0, 1, 1)
        );
        assert_eq!(selected[0].file.size, 2);
    }

    #[test]
    fn compound_and_other_results_are_outside_the_bars() {
        let mut run = Merge::new(9, 9);
        for (command, raw) in [("git diff", 10), ("git diff | git diff", 20), ("", 30)] {
            let label = measure::label_command(command);
            add(
                &mut run,
                record(ScanFamily::Bash, None, raw, bar_flags(&label) | RESULT),
                &label.label,
            );
        }
        assert_eq!(
            (
                run.report.bash_bar_tokens,
                run.report.outside_bar_tokens,
                run.report.git_diff_tokens
            ),
            (10, 50, 10)
        );
    }

    #[test]
    fn grep_results_stay_out_of_the_bars() {
        let mut run = Merge::new(9, 9);
        add(&mut run, record(ScanFamily::Grep, None, 50, RESULT), "Grep");
        add(
            &mut run,
            record(
                ScanFamily::Bash,
                None,
                10,
                bar_flags(&measure::label_command("rg word")) | RESULT,
            ),
            "rg",
        );
        assert_eq!(
            (run.report.bash_bar_tokens, run.report.grep_bash_tokens),
            (10, 10)
        );
    }

    #[test]
    fn footer_counts_follow_their_definitions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let text = concat!(
            "invalid\n",
            "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"tool_use\",\"id\":\"read\",\"name\":\"Read\",\"input\":{\"file_path\":\"a.rs\"}},{\"type\":\"tool_use\",\"id\":\"orphan\",\"name\":\"Bash\",\"input\":{\"command\":\"ls\"}}]}}\n",
            "{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"read\",\"content\":\"unknown prefix\"},{\"type\":\"tool_result\",\"tool_use_id\":\"missing\",\"content\":\"text\"}]}}\n",
        );
        let mut file = unit("fixture", 1, text.len() as u64).file;
        file.path = root.join("fixture.jsonl");
        std::fs::write(&file.path, text).unwrap();
        let tally = read_claude(&file, &root, true, false, 9, None).unwrap();
        let mut run = Merge::new(9, 9);
        run.file(AgentKind::ClaudeCode, file.session_id, tally);
        let counts = run.report.counts;
        assert_eq!(
            (
                counts.files_read,
                counts.bad_lines,
                counts.unmatched_results,
                counts.calls_without_result,
                counts.unknown_read_prefixes,
                counts.results_not_measured
            ),
            (1, 1, 1, 1, 1, 1)
        );
    }

    type LedgerRequest = (Option<i64>, Option<Vec<String>>);

    #[derive(Default)]
    struct RecordingStore {
        asked: RefCell<Option<LedgerRequest>>,
        fail: bool,
    }

    impl AnalyticsStore for RecordingStore {
        fn check_ledger_rows(&self, _since: Option<i64>) -> anyhow::Result<()> {
            anyhow::bail!("discover must not check dashboard rows")
        }

        fn query_session_ledgers(
            &self,
            since: Option<i64>,
            ids: Option<&[&str]>,
        ) -> anyhow::Result<BTreeMap<String, LedgerTotals>> {
            self.asked.replace(Some((
                since,
                ids.map(|ids| ids.iter().map(|s| (*s).into()).collect()),
            )));
            anyhow::ensure!(!self.fail, "fixture database error");
            Ok(BTreeMap::from([(
                "safe".into(),
                LedgerTotals {
                    rows: 2,
                    tokens_saved: 9,
                    tokens_lost: 2,
                    ..LedgerTotals::default()
                },
            )]))
        }
    }

    #[test]
    fn join_queries_safe_ids_only_and_counts_the_rest() {
        let store = RecordingStore::default();
        let mut run = Merge::new(9, 9);
        for id in [Some("safe"), None, Some("unsafe'"), Some("safe")] {
            run.file(
                AgentKind::ClaudeCode,
                id.map(str::to_owned),
                FileTally::default(),
            );
        }
        let result = finalize_join(&run.ids, |ids| match query_ledgers(&store, ids) {
            Ok(rows) => SnapshotRead::Rows(rows),
            Err(error) => SnapshotRead::Error(error),
        });
        assert_eq!(
            store.asked.into_inner(),
            Some((None, Some(vec!["safe".into()])))
        );
        assert_eq!(run.report.counts.ids_not_queried, 2);
        assert_eq!(
            result,
            Join {
                sessions_queried: 2,
                data: Some(JoinData {
                    sessions_with_rows: 2,
                    rows: 2,
                    net_tokens: 7
                })
            }
        );
    }

    #[test]
    fn join_error_gives_no_skim_data() {
        let store = RecordingStore {
            fail: true,
            ..RecordingStore::default()
        };
        let query = |ids: &[&str]| match query_ledgers(&store, ids) {
            Ok(rows) => SnapshotRead::Rows(rows),
            Err(error) => SnapshotRead::Error(error),
        };
        assert_eq!(finalize_join(&BTreeMap::new(), query), Join::default());
        assert!(store.asked.borrow().is_none());
        assert_eq!(
            finalize_join(&BTreeMap::from([("safe".into(), 1)]), query),
            Join {
                sessions_queried: 1,
                data: None
            }
        );
        assert!(store.asked.borrow().is_some());
    }
}
