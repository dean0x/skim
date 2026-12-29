//! Build a bounded graph from two contained reads of the code candidates.

use std::borrow::Borrow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Component, Path};
use std::sync::{Arc, mpsc};

use rayon::prelude::*;
use rskim_core::Language;

use super::super::is_partial_identifier;
use super::super::search::roles::{
    CallSites, GraphDeclaration, Labels, SpecifierKind, SpecifierRejection, SpecifierSite,
    SpecifierTarget, Unlabelled, UseRole, scope_holds, unique_callable_declaration,
};
use super::super::search::scan::{
    MAX_NAME_BYTES, PER_FILE_PARSE_CAP, call_fits_definition, digest,
};
use super::super::search::universe::{LeftOut, LeftOutCounts, Read};
use super::seeds::SeedSet;
use super::{debug_line, debug_times};

pub(super) const GRAPH_PARSE_BUDGET_FILES: usize = 2_048;
pub(super) const GRAPH_PARSE_BUDGET_BYTES: usize = 32 * 1024 * 1024;
const MAX_CALLS_PER_FILE: usize = 8_192;
const MAX_EDGES_TOTAL: usize = 524_288;
// The NAME and PATH counts set these bounds. See the cmd-graph bound basis.
const MAX_USES_PER_FILE: usize = 1_024;
const MAX_USES_TOTAL: usize = 4_096;
// The cycles count sets these bounds from raw specifier rows before
// deduplication. See the cmd-graph bound basis.
const MAX_SPECIFIERS_PER_FILE: usize = 128;
const MAX_IMPORT_EDGES_TOTAL: usize = 4_096;
const PARSE_WINDOW: usize = 32;
// Keep the original accounting group for bytes_read_2 and max_calls. It does
// not set a scheduling boundary. The whole group fits in the parse window.
const CUT_ACCOUNTING_GROUP: usize = 8;
const _: () = assert!(PARSE_WINDOW >= CUT_ACCOUNTING_GROUP);
const _: () = assert!(
    MAX_EDGES_TOTAL + MAX_USES_TOTAL + PARSE_WINDOW * (MAX_CALLS_PER_FILE + MAX_USES_PER_FILE)
        == 823_296
);
const _: () = assert!(MAX_IMPORT_EDGES_TOTAL + PARSE_WINDOW * MAX_SPECIFIERS_PER_FILE <= 823_296);

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub(super) parse_files: usize,
    pub(super) parse_bytes: usize,
    pub(super) per_file_parse_cap: usize,
    pub(super) calls_per_file: usize,
    pub(super) edges_total: usize,
    pub(super) uses_per_file: usize,
    pub(super) uses_total: usize,
    /// Raw sites per parse task, including rejected specifiers.
    pub(super) specifiers_per_file: usize,
    /// Raw sites in kept files, before any path probes or deduplication.
    pub(super) import_edges_total: usize,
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
            uses_per_file: MAX_USES_PER_FILE,
            uses_total: MAX_USES_TOTAL,
            specifiers_per_file: MAX_SPECIFIERS_PER_FILE,
            import_edges_total: MAX_IMPORT_EDGES_TOTAL,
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
    pub(super) fn of(lang: Language) -> Option<Self> {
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum EdgeRole {
    Call,
    Ref,
    Import,
}

#[derive(Debug)]
pub(super) struct Edge {
    pub(super) role: EdgeRole,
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
    UseEdgeCap,
    /// A file exceeded its raw specifier allowance.
    SpecifierCap,
    /// The raw import allowance cut this file or an earlier one.
    ImportEdgeCap,
}

impl Reason {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Search(reason) => reason.key(),
            Self::CallCap => "call_cap",
            Self::UseCap => "use_cap",
            Self::EdgeCap => "edge_cap",
            Self::UseEdgeCap => "use_edge_cap",
            Self::SpecifierCap => "specifier_cap",
            Self::ImportEdgeCap => "import_edge_cap",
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
    pub(super) fn of(text: &str) -> Self {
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

#[derive(Clone, Copy, Default)]
pub(super) struct MacroCount {
    pub(super) blocks: usize,
    pub(super) files: usize,
}

impl MacroCount {
    fn add(&mut self, blocks: usize) {
        self.blocks += blocks;
        self.files += usize::from(blocks != 0);
    }
}

#[derive(Clone, Copy)]
pub(super) enum Extract<'a> {
    Calls(QueryNames<'a>),
    CallsAndUses(UseQuery<'a>),
    /// Build with static specifier rows instead of calls or uses.
    Specifiers,
}

#[derive(Clone, Copy)]
pub(super) struct UseQuery<'a> {
    pub(super) seeds: &'a SeedSet,
    pub(super) mode: ImpactMode,
}

#[derive(Clone, Copy)]
pub(super) enum ImpactMode {
    Name,
    Path(TargetFile),
}

#[derive(Clone, Copy)]
pub(super) struct TargetFile {
    pub(super) index: usize,
    pub(super) stamp: Stamp,
    pub(super) family: Family,
}

pub(super) struct TargetStatus {
    pub(super) file: TargetFile,
    pub(super) changed: bool,
}

pub(super) struct UseCut {
    pub(super) file: FileStamp,
    pub(super) reason: Reason,
    pub(super) syntax_error: bool,
}

/// A static import row with an interned target and the original candidate index.
pub(super) struct ImportSite {
    pub(super) file: usize,
    pub(super) kind: SpecifierKind,
    pub(super) line: u32,
    pub(super) statement_byte: u32,
    pub(super) target: ImportTarget,
}

/// Keep Python's relative level apart from the interned module or member name.
pub(super) enum ImportTarget {
    Js(Name),
    PythonModule { dots: u32, name: Name },
    PythonMember { dots: u32, name: Name },
}

/// Build exact resolver keys once from GraphSource::paths(), including files
/// the build did not parse. Sort the parsed vertices by native path bytes.
pub(super) fn cycle_report(graph: &Graph, paths: &[&Path]) -> super::cycles::CycleReport {
    use super::cycles::{Vertex, analyze, slash_text};

    let keys = paths
        .iter()
        .enumerate()
        .filter_map(|(index, path)| {
            let key = slash_text(path.components().map(normal_text))?;
            (!key.is_empty()).then_some((key, index))
        })
        .collect();
    let mut vertices: Vec<_> = graph
        .files
        .iter()
        .filter_map(|file| {
            let path = paths.get(file.index)?;
            let family = cycle_family(path)?;
            let directory = path
                .parent()
                .into_iter()
                .flat_map(Path::components)
                .map(normal_text)
                .collect();
            Some(Vertex {
                candidate: file.index,
                family,
                directory,
            })
        })
        .collect();
    assert!(vertices.len() <= GRAPH_PARSE_BUDGET_FILES);
    vertices.sort_unstable_by_key(|vertex| paths[vertex.candidate].as_os_str().as_encoded_bytes());
    analyze(graph, &vertices, &keys)
}

/// Never give a native name a lossy key. A relative probe may still move up
/// past a non-text directory before it checks a target.
fn normal_text(component: Component<'_>) -> Option<&str> {
    match component {
        Component::Normal(name) => name.to_str(),
        _ => None,
    }
}

/// Scope admission and endpoint eligibility use the same language rule.
fn cycle_family(path: &Path) -> Option<Family> {
    match Language::from_path(path) {
        Some(Language::TypeScript | Language::JavaScript) => Some(Family::JavaScript),
        Some(Language::Python) => Some(Family::Python),
        _ => None,
    }
}

#[derive(Default)]
pub(super) struct Graph {
    pub(super) admitted: usize,
    /// Code candidates outside the cycles language scope, before any read.
    pub(super) out_of_scope: usize,
    /// Static imports in path and source order. Duplicate rows stay separate.
    pub(super) imports: Vec<ImportSite>,
    /// Counts from accounted parse tasks, before text rejection or total cut.
    pub(super) specifier_rows_extracted_max_file: usize,
    pub(super) specifier_rows_extracted_max_index: Option<usize>,
    pub(super) specifier_rows_extracted_total: usize,
    /// Counts for kept files. A nonzero long count marks a cycles coverage cut.
    pub(super) long_specifiers: usize,
    pub(super) unresolved_specifier_shapes: usize,
    pub(super) refused_specifiers: usize,
    pub(super) target: Option<TargetStatus>,
    pub(super) left_out: LeftOutCounts,
    pub(super) files: Vec<FileStamp>,
    pub(super) unparsed: Vec<(FileStamp, Reason)>,
    pub(super) syntax_errors: Vec<FileStamp>,
    /// Parsed files whose use rows were refused. They keep their call rows.
    pub(super) use_cuts: BTreeMap<usize, UseCut>,
    pub(super) edges: BTreeMap<Key, Vec<Edge>>,
    /// Hop-one rows only. Later hops must read the call graph.
    pub(super) uses: BTreeMap<Key, Vec<Edge>>,
    pub(super) long_holders: BTreeMap<Key, usize>,
    /// PATH defers these call counts along with the target's call rows.
    pub(super) target_long_holders: BTreeMap<Key, usize>,
    pub(super) long_use_holders: BTreeMap<Key, usize>,
    /// Count raw use sites in accounted parse tasks, before either use cap.
    pub(super) use_rows_extracted_max_file: usize,
    pub(super) use_rows_extracted_total: usize,
    /// Count stored use edges, without rows for overlong holders.
    pub(super) use_rows_retained: usize,
    pub(super) long_names: u64,
    pub(super) long_import_names: u64,
    pub(super) edge_count: usize,
    pub(super) definitions: usize,
    pub(super) from_definitions: usize,
    /// Callable definitions of the path start that cannot hold calls.
    /// Keep the count for the miss notice, not for the walk.
    pub(super) from_local_definitions: usize,
    pub(super) target_unread_macros: MacroCount,
    pub(super) from_unread_macros: MacroCount,
    pub(super) parsed_bytes: usize,
    pub(super) bytes_read_1: usize,
    pub(super) bytes_read_2: usize,
    pub(super) peak_records: usize,
    pub(super) max_calls: usize,
    pub(super) max_calls_index: Option<usize>,
}

impl Graph {
    fn record_parse_read(&mut self, index: usize, result: &Result<TaskResult, Reason>) {
        if let Some(target) = &mut self.target
            && target.file.index == index
            && matches!(result, Err(Reason::Search(Unlabelled::Changed)))
        {
            target.changed = true;
        }
    }

    fn record_macro_read(&mut self, hits: MacroHits) {
        self.target_unread_macros.add(hits.target);
        self.from_unread_macros.add(hits.from);
    }

    pub(super) fn unparsed_by_reason(&self) -> BTreeMap<&'static str, usize> {
        let mut counts = BTreeMap::new();
        for (_, reason) in &self.unparsed {
            *counts.entry(reason.key()).or_default() += 1;
        }
        counts
    }
}

/// A task returns only bounded names and integers. Rows store a name-table index
/// and numeric site data; neither a source slice nor a tree can leave the task.
#[derive(Default)]
struct TaskResult {
    names: Vec<Name>,
    rows: Vec<u32>,
    call_records: usize,
    call_names: usize,
    use_rows_extracted: usize,
    /// Charge raw sites, including rejected or overlong targets.
    specifier_rows_extracted: usize,
    long_specifiers: usize,
    unresolved_specifier_shapes: usize,
    refused_specifiers: usize,
    long_names: u64,
    long_import_names: u64,
    definitions: usize,
    from_definitions: usize,
    from_local_definitions: usize,
    syntax_error: u8,
}

const ROW_WIDTH: usize = 9;
const NO_HOLDER: u32 = u32::MAX;
const LONG_HOLDER: u32 = u32::MAX - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RowHolder {
    None,
    Long,
    Named {
        name: u32,
        first_line: u32,
        callable: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RowAt {
    name: u32,
    holder: RowHolder,
    line: u32,
    column: u32,
}

#[derive(Debug, Eq, PartialEq)]
enum RowView {
    Call {
        at: RowAt,
        definition: Option<u32>,
        namespace: Namespace,
    },
    Use {
        at: RowAt,
        role: UseRole,
    },
    Specifier(ImportRow),
}

/// Each form selects a resolver rule without access to the parse tree.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ImportForm {
    Js,
    PythonModule(u32),
    PythonMember(u32),
}

/// Numeric data for the specifier tag. `name` indexes the task name table.
#[derive(Debug, Eq, PartialEq)]
struct ImportRow {
    name: u32,
    form: ImportForm,
    kind: SpecifierKind,
    line: u32,
    statement_byte: u32,
}

struct Row([u32; ROW_WIDTH]);

impl Row {
    const CALL: u32 = 0;
    const REF: u32 = 1;
    const IMPORT: u32 = 2;
    const SPECIFIER: u32 = 3;
    const KINDS: [SpecifierKind; 5] = [
        SpecifierKind::Value,
        SpecifierKind::Type,
        SpecifierKind::Load,
        SpecifierKind::TypeChecking,
        SpecifierKind::Local,
    ];

    /// Reuse the fixed row width. Imports do not have a holder or column.
    fn specifier(row: ImportRow) -> Self {
        let (form, dots) = match row.form {
            ImportForm::Js => (0, 0),
            ImportForm::PythonModule(dots) => (1, dots),
            ImportForm::PythonMember(dots) => (2, dots),
        };
        Self([
            Self::SPECIFIER,
            row.name,
            form,
            dots,
            row.kind as u32,
            row.line,
            row.statement_byte,
            0,
            0,
        ])
    }

    fn call(at: RowAt, definition: Option<u32>, namespace: Namespace) -> Self {
        Self::pack(
            Self::CALL,
            at,
            definition.unwrap_or(0),
            u32::from(namespace == Namespace::Macro),
        )
    }

    fn use_site(role: UseRole, at: RowAt) -> Self {
        let tag = match role {
            UseRole::Ref => Self::REF,
            UseRole::Import => Self::IMPORT,
        };
        Self::pack(tag, at, 0, 0)
    }

    fn pack(tag: u32, at: RowAt, definition: u32, is_macro: u32) -> Self {
        let (holder, first_line, callable) = match at.holder {
            RowHolder::None => (NO_HOLDER, 0, false),
            RowHolder::Long => (LONG_HOLDER, 0, false),
            RowHolder::Named {
                name,
                first_line,
                callable,
            } => (name, first_line, callable),
        };
        Self([
            tag,
            at.name,
            holder,
            first_line,
            u32::from(callable),
            at.line,
            at.column,
            definition,
            is_macro,
        ])
    }

    /// Reject invalid form and kind codes before a task can merge its rows.
    fn decode_specifier(words: &[u32; ROW_WIDTH]) -> Option<RowView> {
        let &[_, name, form, dots, kind, line, statement_byte, 0, 0] = words else {
            return None;
        };
        let form = match (form, dots) {
            (0, 0) => ImportForm::Js,
            (1, dots) => ImportForm::PythonModule(dots),
            (2, 1..) => ImportForm::PythonMember(dots),
            _ => return None,
        };
        let kind = *Self::KINDS.get(kind as usize)?;
        Some(RowView::Specifier(ImportRow {
            name,
            form,
            kind,
            line,
            statement_byte,
        }))
    }

    fn decode(words: &[u32; ROW_WIDTH]) -> Option<RowView> {
        if words[0] == Self::SPECIFIER {
            return Self::decode_specifier(words);
        }
        let &[
            tag,
            name,
            holder,
            first_line,
            callable,
            line,
            column,
            definition,
            is_macro,
        ] = words;
        let holder = match holder {
            NO_HOLDER => RowHolder::None,
            LONG_HOLDER => RowHolder::Long,
            name => RowHolder::Named {
                name,
                first_line,
                callable: callable != 0,
            },
        };
        let at = RowAt {
            name,
            holder,
            line,
            column,
        };
        Some(match tag {
            Self::CALL => RowView::Call {
                at,
                definition: (definition != 0).then_some(definition),
                namespace: if is_macro == 0 {
                    Namespace::Function
                } else {
                    Namespace::Macro
                },
            },
            Self::REF => RowView::Use {
                at,
                role: UseRole::Ref,
            },
            Self::IMPORT => RowView::Use {
                at,
                role: UseRole::Import,
            },
            _ => return None,
        })
    }
}

impl TaskResult {
    fn push(&mut self, row: Row) {
        self.rows.extend_from_slice(&row.0);
    }

    fn calls(&self) -> usize {
        self.call_records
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
    extract: Extract<'_>,
    mut limits: Limits,
    pool: &rayon::ThreadPool,
) -> Graph {
    let cycles = matches!(extract, Extract::Specifiers);
    if !matches!(extract, Extract::CallsAndUses(_)) {
        limits.uses_per_file = 0;
        limits.uses_total = 0;
    }
    if cycles {
        limits.calls_per_file = 0;
        limits.edges_total = 0;
    } else {
        limits.specifiers_per_file = 0;
        limits.import_edges_total = 0;
    }
    let timer = debug_times();
    // Select from the existing candidate index space before the first read.
    let scoped: Option<Vec<_>> = cycles.then(|| {
        paths
            .iter()
            .enumerate()
            .filter_map(|(index, path)| cycle_family(path).map(|_| index))
            .collect()
    });
    let in_scope = scoped.as_ref().map_or(paths.len(), Vec::len);
    let first: Vec<_> = pool.install(|| {
        (0..in_scope)
            .into_par_iter()
            .map(|slot| scoped.as_ref().map_or(slot, |indices| indices[slot]))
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
    let target = match extract {
        Extract::CallsAndUses(UseQuery {
            mode: ImpactMode::Path(file),
            ..
        }) => {
            // Capture phase A evidence before the planner discards any result.
            let changed =
                !matches!(first.get(file.index), Some(Ok(read)) if read.stamp == file.stamp);
            Some(TargetStatus { file, changed })
        }
        _ => None,
    };
    let mut graph = Graph {
        target,
        out_of_scope: paths.len() - in_scope,
        ..Graph::default()
    };
    let jobs = plan(first, paths, limits, &mut graph);
    debug_assert_eq!(
        graph.out_of_scope
            + graph.admitted
            + graph
                .left_out
                .iter()
                .map(|(_, count)| count as usize)
                .sum::<usize>(),
        paths.len(),
    );
    if let Some(timer) = timer {
        debug_line(|| format!("phase a and plan: {} us", timer.elapsed().as_micros()));
    }
    let timer = debug_times();
    parse_window(
        &jobs,
        limits,
        pool,
        &mut graph,
        &|job| parse_job(job, paths[job.file.index], read, extract, limits),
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

/// Evidence from one verified source, independent of edge admission.
#[derive(Default)]
struct MacroHits {
    target: usize,
    from: usize,
}

type ParsedJob = (Result<TaskResult, Reason>, usize, MacroHits);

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
            let parsed =
                parsed.unwrap_or((Err(Unlabelled::ParseFailed.into()), 0, MacroHits::default()));
            if merge.record(job, parsed) {
                // Count bytes and site maxima through the original cut group, but
                // discard all records after the cut. All these jobs already
                // have slots because the window is at least one group wide.
                account_until =
                    account_until.min((index / CUT_ACCOUNTING_GROUP + 1) * CUT_ACCOUNTING_GROUP);
            }
            if merge.cut.is_none()
                && let Some(next) = unstarted.next()
            {
                pending.push_back(submit(next));
            }
        }
        if let Some(reason) = merge.cut {
            // Calls can have unread macro or target change evidence outside
            // the accounting group. Do not charge these tasks' work or rows.
            if reason == Reason::EdgeCap {
                for (job, slot) in pending {
                    if let Ok((result, _, hits)) = slot.recv() {
                        merge.graph.record_parse_read(job.file.index, &result);
                        merge.graph.record_macro_read(hits);
                    }
                }
            }
            merge
                .graph
                .unparsed
                .extend(jobs[account_until..].iter().map(|job| (job.file, reason)));
        }
    });
}

struct Merge<'a> {
    graph: &'a mut Graph,
    limits: Limits,
    interned: HashSet<Name>,
    kept_calls: usize,
    charged_uses: usize,
    /// Raw sites in files that survived both import caps.
    charged_specifiers: usize,
    cut: Option<Reason>,
}

impl<'a> Merge<'a> {
    fn new(graph: &'a mut Graph, limits: Limits) -> Self {
        Self {
            graph,
            limits,
            interned: HashSet::new(),
            kept_calls: 0,
            charged_uses: 0,
            charged_specifiers: 0,
            cut: None,
        }
    }

    fn reserve(&mut self, slots: usize) {
        // Reserve enough rows for every slot, even if its task has not finished.
        self.graph.peak_records = self.graph.peak_records.max(
            self.kept_calls
                + self.charged_uses
                + self.charged_specifiers
                + slots
                    * (self.limits.calls_per_file
                        + self.limits.uses_per_file
                        + self.limits.specifiers_per_file),
        );
    }

    /// Return true only for the first file that exceeds the total call or import bound.
    /// Refused use rows spend none of the allowance. A later file whose uses fit
    /// can still spend it. The parse window merges jobs in path order.
    fn record(&mut self, job: Job, (result, bytes_read, hits): ParsedJob) -> bool {
        self.graph.record_parse_read(job.file.index, &result);
        self.graph.record_macro_read(hits);
        self.graph.bytes_read_2 += bytes_read;
        if let Ok(task) = &result {
            if task.calls() > self.graph.max_calls {
                self.graph.max_calls = task.calls();
                self.graph.max_calls_index = Some(job.file.index);
            }
            self.graph.use_rows_extracted_max_file = self
                .graph
                .use_rows_extracted_max_file
                .max(task.use_rows_extracted);
            self.graph.use_rows_extracted_total += task.use_rows_extracted;
            if task.specifier_rows_extracted > self.graph.specifier_rows_extracted_max_file {
                self.graph.specifier_rows_extracted_max_file = task.specifier_rows_extracted;
                self.graph.specifier_rows_extracted_max_index = Some(job.file.index);
            }
            self.graph.specifier_rows_extracted_total += task.specifier_rows_extracted;
        }
        let reason = match (self.cut, result) {
            (Some(reason), _) => reason,
            (None, Ok(task)) if task.calls() > self.limits.edges_total - self.kept_calls => {
                Reason::EdgeCap
            }
            (None, Ok(task))
                if task.specifier_rows_extracted
                    > self.limits.import_edges_total - self.charged_specifiers =>
            {
                Reason::ImportEdgeCap
            }
            (None, Ok(task)) => {
                let use_cut = if task.use_rows_extracted > self.limits.uses_per_file {
                    Some(Reason::UseCap)
                } else if task.use_rows_extracted > self.limits.uses_total - self.charged_uses {
                    Some(Reason::UseEdgeCap)
                } else {
                    None
                };
                let calls = task.calls();
                let uses = task.use_rows_extracted;
                let specifiers = task.specifier_rows_extracted;
                match keep(self.graph, job, task, use_cut, &mut self.interned) {
                    Ok(()) => {
                        self.kept_calls += calls;
                        self.charged_specifiers += specifiers;
                        if use_cut.is_none() {
                            self.charged_uses += uses;
                        }
                        return false;
                    }
                    Err(reason) => reason,
                }
            }
            (None, Err(reason)) => reason,
        };
        self.graph.unparsed.push((job.file, reason));
        let first_cut =
            self.cut.is_none() && matches!(reason, Reason::EdgeCap | Reason::ImportEdgeCap);
        if first_cut {
            self.cut = Some(reason);
        }
        first_cut
    }
}

fn parse_job(
    job: Job,
    path: &Path,
    read: &(impl Fn(usize) -> Read + Sync),
    spec: Extract<'_>,
    limits: Limits,
) -> ParsedJob {
    let mut hits = MacroHits::default();
    let Read::Text(text) = read(job.file.index) else {
        return (Err(Unlabelled::Changed.into()), 0, hits);
    };
    let bytes = text.len();
    if bytes != job.file.stamp.len || digest(&text) != job.file.stamp.digest {
        return (Err(Unlabelled::Changed.into()), bytes, hits);
    }
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let seeds = match spec {
        Extract::CallsAndUses(query) => match query.mode {
            ImpactMode::Name => Some(query.seeds),
            ImpactMode::Path(target)
                if target.index != job.file.index && target.family == job.family =>
            {
                Some(query.seeds)
            }
            ImpactMode::Path(_) => None,
        },
        Extract::Calls(_) | Extract::Specifiers => None,
    };
    let result = extract(&text, job.lang, ext, spec, seeds, limits, &mut hits);
    (result, bytes, hits)
}

impl Extract<'_> {
    fn unread_macros(self, labels: &Labels, source: &str) -> MacroHits {
        let count = |name: &str| {
            labels.macro_blocks_not_read(source, |block| {
                block
                    .match_indices(name)
                    .any(|(start, _)| !is_partial_identifier(block, &(start..start + name.len())))
            })
        };
        match self {
            Self::Calls(names) => {
                let target = count(names.target);
                let from = names.from.map_or(0, |from| {
                    if from == names.target {
                        target
                    } else {
                        count(from)
                    }
                });
                MacroHits { target, from }
            }
            Self::CallsAndUses(UseQuery {
                seeds,
                mode: ImpactMode::Name,
            }) => MacroHits {
                target: seeds.iter().next().map_or(0, count),
                from: 0,
            },
            Self::CallsAndUses(_) | Self::Specifiers => MacroHits::default(),
        }
    }
}

fn extract(
    source: &str,
    lang: Language,
    ext: &str,
    spec: Extract<'_>,
    seeds: Option<&SeedSet>,
    limits: Limits,
    hits: &mut MacroHits,
) -> Result<TaskResult, Reason> {
    let labels;
    let selected = |name: &str| seeds.is_some_and(|seeds| seeds.contains(name));
    let extracted = if matches!(spec, Extract::Specifiers) {
        Labels::specifier_sites(source, lang, ext, limits.specifiers_per_file)?
    } else {
        labels = Labels::for_graph(source, lang, ext)?;
        if lang == Language::Rust {
            *hits = spec.unread_macros(&labels, source);
        }
        let use_names = seeds.map(|_| &selected as &dyn Fn(&str) -> bool);
        labels.call_sites(
            source,
            limits.calls_per_file,
            use_names,
            limits.uses_per_file,
        )
    };
    let (
        sites,
        uses,
        capped_uses,
        declarations,
        import_names,
        long_names,
        long_import_names,
        syntax_error,
        specifiers,
    ) = match extracted {
        CallSites::Complete {
            sites,
            uses,
            capped_uses,
            declarations,
            import_names,
            long_names,
            long_import_names,
            syntax_error,
            specifiers,
        } => (
            sites,
            uses,
            capped_uses,
            declarations,
            import_names,
            long_names,
            long_import_names,
            syntax_error,
            specifiers,
        ),
        CallSites::CallCap => return Err(Reason::CallCap),
        CallSites::SpecifierCap => return Err(Reason::SpecifierCap),
        CallSites::WalkCap => return Err(Unlabelled::WalkCap.into()),
    };
    if matches!(spec, Extract::Specifiers) {
        return pack_specifiers(source, &specifiers, syntax_error, limits.name_bytes);
    }
    let index = index_definitions(source, lang, &declarations, spec);
    let mut result = TaskResult {
        definitions: index.target_count,
        from_definitions: index.from_count,
        from_local_definitions: index.from_local_count,
        syntax_error: u8::from(syntax_error),
        long_names,
        long_import_names,
        rows: Vec::with_capacity((sites.len() + uses.len()) * ROW_WIDTH),
        use_rows_extracted: capped_uses.unwrap_or(uses.len()),
        ..TaskResult::default()
    };
    let mut indices = HashMap::new();
    for site in sites {
        let name_start = site.name.start;
        let callee = source.get(site.name).ok_or(Unlabelled::ParseFailed)?;
        let Some(callee_index) =
            name_index(&mut indices, &mut result.names, callee, limits.name_bytes)
        else {
            result.long_names += 1;
            continue;
        };
        let holder = row_holder(
            &declarations,
            site.holder,
            &mut indices,
            &mut result.names,
            limits.name_bytes,
        );
        let imports = import_names.get(callee).copied().unwrap_or(0);
        let definition = index
            .unique
            .get(callee)
            .copied()
            .filter(|&(_, method, scope)| {
                call_fits_definition(site.shape, method, imports) && scope_holds(scope, name_start)
            })
            .map(|(line, _, _)| line);
        let namespace = if site.is_macro {
            Namespace::Macro
        } else {
            Namespace::Function
        };
        result.push(Row::call(
            RowAt {
                name: callee_index,
                holder,
                line: site.line,
                column: site.column as u32,
            },
            definition,
            namespace,
        ));
        result.call_records += 1;
    }
    result.call_names = result.names.len();
    for site in uses {
        let text = source.get(site.name).ok_or(Unlabelled::ParseFailed)?;
        let name = name_index(&mut indices, &mut result.names, text, limits.name_bytes)
            .ok_or(Unlabelled::ParseFailed)?;
        let holder = row_holder(
            &declarations,
            site.holder,
            &mut indices,
            &mut result.names,
            limits.name_bytes,
        );
        result.push(Row::use_site(
            site.role,
            RowAt {
                name,
                holder,
                line: site.line,
                column: site.column as u32,
            },
        ));
    }
    Ok(result)
}

/// Charge every walked site. Only accepted targets enter the task name table.
fn pack_specifiers(
    source: &str,
    sites: &[SpecifierSite<'_>],
    syntax_error: bool,
    name_bytes: usize,
) -> Result<TaskResult, Reason> {
    let mut result = TaskResult {
        specifier_rows_extracted: sites.len(),
        syntax_error: u8::from(syntax_error),
        rows: Vec::with_capacity(sites.len() * ROW_WIDTH),
        ..TaskResult::default()
    };
    let mut indices = HashMap::new();
    for site in sites {
        let (text, dots, form) = match &site.target {
            SpecifierTarget::Js(bytes) => (
                source.get(bytes.clone()).ok_or(Unlabelled::ParseFailed)?,
                0,
                ImportForm::Js,
            ),
            SpecifierTarget::PythonModule { dots, name } => {
                (name.as_ref(), *dots, ImportForm::PythonModule(*dots as u32))
            }
            SpecifierTarget::PythonMember { dots, name } => {
                (name.as_ref(), *dots, ImportForm::PythonMember(*dots as u32))
            }
            SpecifierTarget::Rejected(reason) => {
                match reason {
                    SpecifierRejection::Shape => result.unresolved_specifier_shapes += 1,
                    SpecifierRejection::Refused => result.refused_specifiers += 1,
                    SpecifierRejection::Long => result.long_specifiers += 1,
                }
                continue;
            }
        };
        if text.len() + dots > name_bytes.min(MAX_NAME_BYTES) {
            result.long_specifiers += 1;
            continue;
        }
        let name = name_index(&mut indices, &mut result.names, text, name_bytes)
            .ok_or(Unlabelled::ParseFailed)?;
        result.push(Row::specifier(ImportRow {
            name,
            form,
            kind: site.kind,
            line: site.line,
            statement_byte: site.statement_byte,
        }));
    }
    Ok(result)
}

fn row_holder<'a>(
    declarations: &'a [GraphDeclaration<'_>],
    holder: Option<usize>,
    indices: &mut HashMap<&'a str, u32>,
    names: &mut Vec<Name>,
    limit: usize,
) -> RowHolder {
    let Some(decl) = holder.and_then(|index| declarations.get(index)) else {
        return RowHolder::None;
    };
    let Some(name) = name_index(indices, names, &decl.declaration.name, limit) else {
        return RowHolder::Long;
    };
    RowHolder::Named {
        name,
        first_line: line(decl.declaration.first_row),
        callable: decl.callable,
    }
}

/// Borrow each unique target's block for the call mark. No scope leaves the
/// parse task: the result stores only the assigned definition line and counts.
struct DefinitionIndex<'a> {
    unique: HashMap<&'a str, (u32, bool, Option<&'a Range<usize>>)>,
    target_count: usize,
    from_count: usize,
    from_local_count: usize,
}

fn index_definitions<'a>(
    source: &str,
    lang: Language,
    declarations: &'a [GraphDeclaration<'_>],
    spec: Extract<'_>,
) -> DefinitionIndex<'a> {
    let mut groups = HashMap::new();
    let mut target_count = 0;
    let mut from_count = 0;
    let mut from_local_count = 0;
    for decl in declarations {
        let name = decl.declaration.name.as_str();
        match spec {
            Extract::Calls(names) if decl.callable => {
                target_count += usize::from(name == names.target);
                if names.from == Some(name) {
                    from_count += 1;
                    from_local_count += usize::from(!decl.declaration.holds_bytes());
                }
            }
            Extract::CallsAndUses(query) => target_count += usize::from(query.seeds.contains(name)),
            Extract::Calls(_) | Extract::Specifiers => {}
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
            Some((
                name,
                (line(row), decl.is_method, decl.declaration.scope.as_ref()),
            ))
        })
        .collect();
    DefinitionIndex {
        unique,
        target_count,
        from_count,
        from_local_count,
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

fn keep(
    graph: &mut Graph,
    job: Job,
    task: TaskResult,
    use_cut: Option<Reason>,
    names: &mut HashSet<Name>,
) -> Result<(), Reason> {
    let (rows, tail) = task.rows.as_chunks::<ROW_WIDTH>();
    // Refuse a bad record before it can leave any rows of this file in the graph.
    if !tail.is_empty()
        || rows.iter().any(|words| match Row::decode(words) {
            Some(RowView::Specifier(row)) => row.name as usize >= task.names.len(),
            row => row.is_none(),
        })
    {
        return Err(Unlabelled::ParseFailed.into());
    }
    // Calls and their names form the prefix. Do not intern names of refused uses.
    let (rows, name_count) = if use_cut.is_some() {
        (&rows[..task.calls()], task.call_names)
    } else {
        (rows, task.names.len())
    };
    graph.files.push(job.file);
    if let Some(reason) = use_cut {
        graph.use_cuts.insert(
            job.file.index,
            UseCut {
                file: job.file,
                reason,
                syntax_error: task.syntax_error != 0,
            },
        );
    }
    graph.parsed_bytes += job.file.stamp.len;
    if task.syntax_error != 0 {
        graph.syntax_errors.push(job.file);
    }
    graph.long_names += task.long_names;
    graph.long_import_names += task.long_import_names;
    graph.long_specifiers += task.long_specifiers;
    graph.unresolved_specifier_shapes += task.unresolved_specifier_shapes;
    graph.refused_specifiers += task.refused_specifiers;
    graph.definitions += task.definitions;
    graph.from_definitions += task.from_definitions;
    graph.from_local_definitions += task.from_local_definitions;
    let names: Vec<_> = task
        .names
        .into_iter()
        .take(name_count)
        .map(|name| intern(names, name))
        .collect();
    for row in rows.iter().filter_map(Row::decode) {
        let (at, definition, namespace, role) = match row {
            RowView::Call {
                at,
                definition,
                namespace,
            } => (at, definition, namespace, EdgeRole::Call),
            RowView::Use { at, role } => (
                at,
                None,
                Namespace::Function,
                match role {
                    UseRole::Ref => EdgeRole::Ref,
                    UseRole::Import => EdgeRole::Import,
                },
            ),
            RowView::Specifier(row) => {
                let name = names[row.name as usize].clone();
                let target = match row.form {
                    ImportForm::Js => ImportTarget::Js(name),
                    ImportForm::PythonModule(dots) => ImportTarget::PythonModule { dots, name },
                    ImportForm::PythonMember(dots) => ImportTarget::PythonMember { dots, name },
                };
                graph.imports.push(ImportSite {
                    file: job.file.index,
                    kind: row.kind,
                    line: row.line,
                    statement_byte: row.statement_byte,
                    target,
                });
                continue;
            }
        };
        let key = Key {
            family: job.family,
            namespace,
            name: names[at.name as usize].clone(),
        };
        let holder = match at.holder {
            RowHolder::None => None,
            RowHolder::Long => {
                let hidden = match role {
                    EdgeRole::Call
                        if graph
                            .target
                            .as_ref()
                            .is_some_and(|target| target.file.index == job.file.index) =>
                    {
                        &mut graph.target_long_holders
                    }
                    EdgeRole::Call => &mut graph.long_holders,
                    _ => &mut graph.long_use_holders,
                };
                *hidden.entry(key).or_default() += 1;
                continue;
            }
            RowHolder::Named {
                name,
                first_line,
                callable,
            } => Some(Holder {
                name: names[name as usize].clone(),
                first_line,
                callable,
            }),
        };
        let (edges, count) = if role == EdgeRole::Call {
            (&mut graph.edges, &mut graph.edge_count)
        } else {
            (&mut graph.uses, &mut graph.use_rows_retained)
        };
        edges.entry(key).or_default().push(Edge {
            role,
            file: job.file.index,
            line: at.line,
            column: at.column,
            holder,
            definition,
        });
        *count += 1;
    }
    Ok(())
}

#[cfg(test)]
#[path = "build_tests.rs"]
mod tests;
