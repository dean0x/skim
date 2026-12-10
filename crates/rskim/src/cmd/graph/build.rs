//! Build a bounded graph from two contained reads of the code candidates.

use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, mpsc};

use rayon::prelude::*;
use rskim_core::Language;

use super::super::search::roles::{
    CallSites, GraphDeclaration, Labels, Unlabelled, unique_callable_declaration,
};
use super::super::search::scan::{
    MAX_NAME_BYTES, PER_FILE_PARSE_CAP, call_fits_definition, digest,
};
use super::super::search::universe::{LeftOut, LeftOutCounts, Read};
use super::{debug_line, debug_times};

const GRAPH_PARSE_BUDGET_FILES: usize = 2_048;
pub(super) const GRAPH_PARSE_BUDGET_BYTES: usize = 32 * 1024 * 1024;
const MAX_CALLS_PER_FILE: usize = 8_192;
const MAX_EDGES_TOTAL: usize = 524_288;
const PARSE_WINDOW: usize = 32;
// Keep the original accounting group for bytes_read_2 and max_calls. It does
// not set a scheduling boundary. The whole group fits in the parse window.
const CUT_ACCOUNTING_GROUP: usize = 8;
const _: () = assert!(PARSE_WINDOW >= CUT_ACCOUNTING_GROUP);
const _: () = assert!(MAX_EDGES_TOTAL + PARSE_WINDOW * MAX_CALLS_PER_FILE == 786_432);

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub(super) parse_files: usize,
    pub(super) parse_bytes: usize,
    pub(super) per_file_parse_cap: usize,
    pub(super) calls_per_file: usize,
    pub(super) edges_total: usize,
    pub(super) name_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            parse_files: GRAPH_PARSE_BUDGET_FILES,
            parse_bytes: GRAPH_PARSE_BUDGET_BYTES,
            per_file_parse_cap: PER_FILE_PARSE_CAP,
            calls_per_file: MAX_CALLS_PER_FILE,
            edges_total: MAX_EDGES_TOTAL,
            name_bytes: MAX_NAME_BYTES,
        }
    }
}

/// The only owned string that a parse task can return.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) struct Name(Arc<str>);

impl Name {
    pub(super) fn new(name: &str, limit: usize) -> Option<Self> {
        (name.len() <= limit.min(MAX_NAME_BYTES)).then(|| Self(Arc::from(name)))
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

impl Borrow<str> for Name {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Family {
    Rust,
    JavaScript,
    Python,
    Go,
    Java,
    C,
    Cpp,
    CSharp,
    Ruby,
    Kotlin,
    Swift,
    Bash,
}

impl Family {
    fn of(lang: Language) -> Option<Self> {
        Some(match lang {
            Language::Rust => Self::Rust,
            Language::TypeScript | Language::JavaScript => Self::JavaScript,
            Language::Python => Self::Python,
            Language::Go => Self::Go,
            Language::Java => Self::Java,
            Language::C => Self::C,
            Language::Cpp => Self::Cpp,
            Language::CSharp => Self::CSharp,
            Language::Ruby => Self::Ruby,
            Language::Kotlin => Self::Kotlin,
            Language::Swift => Self::Swift,
            Language::Bash => Self::Bash,
            Language::Markdown
            | Language::Json
            | Language::Yaml
            | Language::Toml
            | Language::Sql => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Namespace {
    Function,
    Macro,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Key {
    pub(super) family: Family,
    pub(super) namespace: Namespace,
    pub(super) name: Name,
}

#[derive(Debug)]
pub(super) struct Holder {
    pub(super) name: Name,
    pub(super) first_line: u32,
    pub(super) callable: bool,
}

#[derive(Debug)]
pub(super) struct Edge {
    pub(super) file: usize,
    pub(super) line: u32,
    pub(super) column: u32,
    pub(super) holder: Option<Holder>,
    pub(super) definition: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Reason {
    Search(Unlabelled),
    CallCap,
    UseCap,
    EdgeCap,
}

impl Reason {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Search(reason) => reason.key(),
            Self::CallCap => "call_cap",
            Self::UseCap => "use_cap",
            Self::EdgeCap => "edge_cap",
        }
    }
}

impl From<Unlabelled> for Reason {
    fn from(reason: Unlabelled) -> Self {
        Self::Search(reason)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stamp {
    pub(super) len: usize,
    pub(super) digest: u64,
}

impl Stamp {
    fn of(text: &str) -> Self {
        Self {
            len: text.len(),
            digest: digest(text),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct FileStamp {
    pub(super) index: usize,
    pub(super) stamp: Stamp,
}

/// Count only the requested definitions, in the same parse as the edges.
#[derive(Clone, Copy)]
pub(super) struct QueryNames<'a> {
    target: &'a str,
    from: Option<&'a str>,
}

impl<'a> QueryNames<'a> {
    pub(super) fn callers(target: &'a str) -> Self {
        Self { target, from: None }
    }

    pub(super) fn path(from: &'a str, target: &'a str) -> Self {
        Self {
            target,
            from: Some(from),
        }
    }
}

#[derive(Default)]
pub(super) struct Graph {
    pub(super) admitted: usize,
    pub(super) left_out: LeftOutCounts,
    pub(super) files: Vec<FileStamp>,
    pub(super) unparsed: Vec<(FileStamp, Reason)>,
    pub(super) syntax_errors: Vec<FileStamp>,
    pub(super) edges: BTreeMap<Key, Vec<Edge>>,
    pub(super) long_holders: BTreeMap<Key, usize>,
    pub(super) long_names: u64,
    pub(super) long_import_names: u64,
    pub(super) edge_count: usize,
    pub(super) definitions: usize,
    pub(super) from_definitions: usize,
    pub(super) parsed_bytes: usize,
    pub(super) bytes_read_1: usize,
    pub(super) bytes_read_2: usize,
    pub(super) peak_records: usize,
    pub(super) max_calls: usize,
    pub(super) max_calls_index: Option<usize>,
}

/// A task returns only bounded names and integers. Rows store a name-table index
/// and numeric call data; neither a source slice nor a tree can leave the task.
#[derive(Default)]
struct TaskResult {
    names: Vec<Name>,
    rows: Vec<u32>,
    long_names: u64,
    long_import_names: u64,
    definitions: usize,
    from_definitions: usize,
    syntax_error: u8,
}

const ROW_WIDTH: usize = 8;
const NO_HOLDER: u32 = u32::MAX;
const LONG_HOLDER: u32 = u32::MAX - 1;

impl TaskResult {
    fn calls(&self) -> usize {
        self.rows.len() / ROW_WIDTH
    }
}

#[derive(Clone, Copy)]
struct Job {
    file: FileStamp,
    lang: Language,
    family: Family,
}

/// The input paths are code candidates. `read` must use the same index space.
/// Call from outside the scan pool. Only path order can affect the edge cut.
pub(super) fn build(
    paths: &[&Path],
    read: &(impl Fn(usize) -> Read + Sync),
    names: QueryNames<'_>,
    limits: Limits,
    pool: &rayon::ThreadPool,
) -> Graph {
    let timer = debug_times();
    let first: Vec<_> = pool.install(|| {
        (0..paths.len())
            .into_par_iter()
            .map(|index| match read(index) {
                Read::Text(text) => Ok(FileStamp {
                    index,
                    stamp: Stamp::of(&text),
                }),
                Read::LeftOut(reason) => Err(reason),
            })
            .collect()
    });
    debug_line(|| format!("phase a: {} candidates", first.len()));
    let mut graph = Graph::default();
    let jobs = plan(first, paths, limits, &mut graph);
    if let Some(timer) = timer {
        debug_line(|| format!("phase a and plan: {} us", timer.elapsed().as_micros()));
    }
    let timer = debug_times();
    parse_window(
        &jobs,
        limits,
        pool,
        &mut graph,
        &|job| parse_job(job, paths[job.file.index], read, names, limits),
        #[cfg(test)]
        &|_| {},
    );
    if let Some(timer) = timer {
        debug_line(|| format!("phase b: {} us", timer.elapsed().as_micros()));
    }
    graph
        .unparsed
        .sort_unstable_by_key(|(file, _)| paths[file.index]);
    graph
}

fn plan(
    first: Vec<Result<FileStamp, LeftOut>>,
    paths: &[&Path],
    limits: Limits,
    graph: &mut Graph,
) -> Vec<Job> {
    let mut admitted = Vec::with_capacity(first.len());
    for result in first {
        match result {
            Ok(file) => admitted.push(file),
            Err(reason) => graph.left_out.add(reason),
        }
    }
    admitted.sort_unstable_by_key(|file| paths[file.index]);
    graph.admitted = admitted.len();
    let mut jobs = Vec::with_capacity(admitted.len().min(limits.parse_files));
    let mut bytes = 0usize;
    for file in admitted {
        graph.bytes_read_1 += file.stamp.len;
        let reason = if file.stamp.len > limits.per_file_parse_cap {
            Unlabelled::ParseCap
        } else if jobs.len() >= limits.parse_files || file.stamp.len > limits.parse_bytes - bytes {
            Unlabelled::Budget
        } else if let Some(lang) = Language::from_path(paths[file.index])
            && let Some(family) = Family::of(lang)
        {
            bytes += file.stamp.len;
            jobs.push(Job { file, lang, family });
            continue;
        } else {
            Unlabelled::ParseFailed
        };
        graph.unparsed.push((file, reason.into()));
    }
    jobs
}

type ParsedJob = (Result<TaskResult, Reason>, usize);

/// A slot stays reserved from submission through merge. Workers can finish out
/// of order without waiting for a receiver. The caller retires the oldest slot
/// before it submits a replacement, so queued, active and buffered work share
/// one bound. Keep the receiver off the pool so even one worker can make progress.
fn parse_window(
    jobs: &[Job],
    limits: Limits,
    pool: &rayon::ThreadPool,
    graph: &mut Graph,
    parse: &(impl Fn(Job) -> ParsedJob + Sync),
    #[cfg(test)] finished: &(impl Fn(Job) + Sync),
) {
    assert!(pool.current_thread_index().is_none());
    pool.in_place_scope_fifo(|scope| {
        let submit = |job| {
            let (sender, receiver) = mpsc::sync_channel(1);
            scope.spawn_fifo(move |_| {
                // The receiver may be gone when an edge cut discards this slot.
                let _sent = sender.send(parse(job));
                #[cfg(test)]
                if _sent.is_ok() {
                    finished(job);
                }
            });
            (job, receiver)
        };
        let mut unstarted = jobs.iter().copied();
        let mut pending = VecDeque::with_capacity(PARSE_WINDOW);
        pending.extend(unstarted.by_ref().take(PARSE_WINDOW).map(submit));
        let mut merge = Merge::new(graph, limits);
        let mut account_until = jobs.len();
        for (index, &planned) in jobs.iter().enumerate() {
            if index == account_until {
                break;
            }
            merge.reserve(pending.len());
            let (job, parsed) = match pending.pop_front() {
                Some((job, slot)) => (job, slot.recv().ok()),
                None => (planned, None),
            };
            let parsed = parsed.unwrap_or((Err(Unlabelled::ParseFailed.into()), 0));
            if merge.record(job, parsed) {
                // Count bytes and calls through the original cut group, but
                // discard all records after the cut. All these jobs already
                // have slots because the window is at least one group wide.
                account_until =
                    account_until.min((index / CUT_ACCOUNTING_GROUP + 1) * CUT_ACCOUNTING_GROUP);
            }
            if !merge.cut
                && let Some(next) = unstarted.next()
            {
                pending.push_back(submit(next));
            }
        }
        merge.graph.unparsed.extend(
            jobs[account_until..]
                .iter()
                .map(|job| (job.file, Reason::EdgeCap)),
        );
    });
}

struct Merge<'a> {
    graph: &'a mut Graph,
    limits: Limits,
    interned: HashSet<Name>,
    kept_records: usize,
    cut: bool,
}

impl<'a> Merge<'a> {
    fn new(graph: &'a mut Graph, limits: Limits) -> Self {
        Self {
            graph,
            limits,
            interned: HashSet::new(),
            kept_records: 0,
            cut: false,
        }
    }

    fn reserve(&mut self, slots: usize) {
        // Reserve enough rows for every slot, even if its task has not finished.
        self.graph.peak_records = self
            .graph
            .peak_records
            .max(self.kept_records + slots * self.limits.calls_per_file);
    }

    /// Return true only for the first file that exceeds the edge bound.
    fn record(&mut self, job: Job, (result, bytes_read): ParsedJob) -> bool {
        self.graph.bytes_read_2 += bytes_read;
        if let Ok(task) = &result
            && task.calls() > self.graph.max_calls
        {
            self.graph.max_calls = task.calls();
            self.graph.max_calls_index = Some(job.file.index);
        }
        let reason = match result {
            _ if self.cut => Reason::EdgeCap,
            Ok(task) if task.calls() <= self.limits.edges_total - self.kept_records => {
                self.kept_records += task.calls();
                keep(self.graph, job, task, &mut self.interned);
                return false;
            }
            Ok(_) => Reason::EdgeCap,
            Err(reason) => reason,
        };
        self.graph.unparsed.push((job.file, reason));
        let first_cut = !self.cut && reason == Reason::EdgeCap;
        self.cut |= first_cut;
        first_cut
    }
}

fn parse_job(
    job: Job,
    path: &Path,
    read: &(impl Fn(usize) -> Read + Sync),
    names: QueryNames<'_>,
    limits: Limits,
) -> (Result<TaskResult, Reason>, usize) {
    let Read::Text(text) = read(job.file.index) else {
        return (Err(Unlabelled::Changed.into()), 0);
    };
    let bytes = text.len();
    if bytes != job.file.stamp.len || digest(&text) != job.file.stamp.digest {
        return (Err(Unlabelled::Changed.into()), bytes);
    }
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    (extract(&text, job.lang, ext, names, limits), bytes)
}

fn extract(
    source: &str,
    lang: Language,
    ext: &str,
    names: QueryNames<'_>,
    limits: Limits,
) -> Result<TaskResult, Reason> {
    let labels = Labels::for_graph(source, lang, ext)?;
    let (sites, uses, declarations, import_names, long_names, long_import_names, syntax_error) =
        match labels.call_sites(source, limits.calls_per_file, None, 0) {
            CallSites::Complete {
                sites,
                uses,
                declarations,
                import_names,
                long_names,
                long_import_names,
                syntax_error,
            } => (
                sites,
                uses,
                declarations,
                import_names,
                long_names,
                long_import_names,
                syntax_error,
            ),
            CallSites::CallCap => return Err(Reason::CallCap),
            CallSites::UseCap => return Err(Reason::UseCap),
            CallSites::WalkCap => return Err(Unlabelled::WalkCap.into()),
        };
    debug_assert!(uses.is_empty());
    let index = index_definitions(source, lang, &declarations, names);
    let mut result = TaskResult {
        definitions: index.target_count,
        from_definitions: index.from_count,
        syntax_error: u8::from(syntax_error),
        long_names,
        long_import_names,
        rows: Vec::with_capacity(sites.len() * ROW_WIDTH),
        ..TaskResult::default()
    };
    let mut indices = HashMap::new();
    for site in sites {
        let callee = source.get(site.name).ok_or(Unlabelled::ParseFailed)?;
        let Some(callee_index) =
            name_index(&mut indices, &mut result.names, callee, limits.name_bytes)
        else {
            result.long_names += 1;
            continue;
        };
        let decl = site.holder.and_then(|index| declarations.get(index));
        let (holder, holder_line, callable) = match decl {
            Some(decl) => (
                name_index(
                    &mut indices,
                    &mut result.names,
                    &decl.declaration.name,
                    limits.name_bytes,
                )
                .unwrap_or(LONG_HOLDER),
                line(decl.declaration.first_row),
                u32::from(decl.callable),
            ),
            None => (NO_HOLDER, 0, 0),
        };
        let imports = import_names.get(callee).copied().unwrap_or(0);
        let definition = index
            .unique
            .get(callee)
            .copied()
            .filter(|&(_, method)| call_fits_definition(site.shape, method, imports))
            .map_or(0, |(line, _)| line);
        result.rows.extend_from_slice(&[
            callee_index,
            holder,
            holder_line,
            callable,
            site.line,
            site.column as u32,
            definition,
            u32::from(site.is_macro),
        ]);
    }
    Ok(result)
}

struct DefinitionIndex<'a> {
    unique: HashMap<&'a str, (u32, bool)>,
    target_count: usize,
    from_count: usize,
}

fn index_definitions<'a>(
    source: &str,
    lang: Language,
    declarations: &'a [GraphDeclaration<'_>],
    names: QueryNames<'_>,
) -> DefinitionIndex<'a> {
    let mut groups = HashMap::new();
    let mut target_count = 0;
    let mut from_count = 0;
    for decl in declarations {
        let name = decl.declaration.name.as_str();
        if decl.callable {
            target_count += usize::from(name == names.target);
            from_count += usize::from(names.from == Some(name));
        }
        groups
            .entry(name)
            .and_modify(|(_, second)| *second = Some(decl))
            .or_insert((decl, None));
    }
    let unique = groups
        .into_iter()
        .filter_map(|(name, (first, second))| {
            let matching = [Some(first), second].into_iter().flatten();
            let decl = unique_callable_declaration(lang, matching, |decl| decl.callable)?;
            // Search assigns to the name line. A holder starts at the declaration line.
            let bounds = decl.declaration.byte_range.start..decl.declaration.name_bytes.start;
            let prefix = source.get(bounds)?;
            let row = decl.declaration.first_row + prefix.bytes().filter(|&b| b == b'\n').count();
            Some((name, (line(row), decl.is_method)))
        })
        .collect();
    DefinitionIndex {
        unique,
        target_count,
        from_count,
    }
}

fn line(row: usize) -> u32 {
    // All rows are within the shared size bound of the source file.
    (row as u32) + 1
}

fn name_index<'a>(
    indices: &mut HashMap<&'a str, u32>,
    names: &mut Vec<Name>,
    raw: &'a str,
    limit: usize,
) -> Option<u32> {
    if let Some(&index) = indices.get(raw) {
        return Some(index);
    }
    let name = Name::new(raw, limit)?;
    let index = u32::try_from(names.len())
        .ok()
        .filter(|&i| i < LONG_HOLDER)?;
    names.push(name);
    indices.insert(raw, index);
    Some(index)
}

fn intern(names: &mut HashSet<Name>, name: Name) -> Name {
    if let Some(existing) = names.get(name.as_str()) {
        return existing.clone();
    }
    names.insert(name.clone());
    name
}

fn keep(graph: &mut Graph, job: Job, task: TaskResult, names: &mut HashSet<Name>) {
    graph.files.push(job.file);
    graph.parsed_bytes += job.file.stamp.len;
    if task.syntax_error != 0 {
        graph.syntax_errors.push(job.file);
    }
    graph.long_names += task.long_names;
    graph.long_import_names += task.long_import_names;
    graph.definitions += task.definitions;
    graph.from_definitions += task.from_definitions;
    let names: Vec<_> = task
        .names
        .into_iter()
        .map(|name| intern(names, name))
        .collect();
    for &[
        callee,
        holder,
        first_line,
        callable,
        line,
        column,
        definition,
        is_macro,
    ] in task.rows.as_chunks::<ROW_WIDTH>().0
    {
        let key = Key {
            family: job.family,
            namespace: if is_macro == 0 {
                Namespace::Function
            } else {
                Namespace::Macro
            },
            name: names[callee as usize].clone(),
        };
        if holder == LONG_HOLDER {
            *graph.long_holders.entry(key).or_default() += 1;
            continue;
        }
        let holder = (holder != NO_HOLDER).then(|| Holder {
            name: names[holder as usize].clone(),
            first_line,
            callable: callable != 0,
        });
        graph.edges.entry(key).or_default().push(Edge {
            file: job.file.index,
            line,
            column,
            holder,
            definition: (definition != 0).then_some(definition),
        });
        graph.edge_count += 1;
    }
}

#[cfg(test)]
#[path = "build_tests.rs"]
mod tests;
