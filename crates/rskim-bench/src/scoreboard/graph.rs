//! Score frozen graph answers without a dependency on skim's graph or search code.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::path::{Component, Path};
use std::sync::LazyLock;

use anyhow::Context;
use rskim_oracle::imports::ImportKind;
use rskim_oracle::roles::{
    CallSite, Holder, RoleSite, SiteRole, call_sites, file_scope_names, role_site_list,
};
use rskim_oracle::structural::{LangClass, OracleLang, classify};
use serde::{Deserialize, Deserializer};

use super::fmt::round4;
use super::metrics::{Direction, MetricDef, Tolerance, percentile};
use super::oracle::{CycleOracle, cycle_oracle};
use super::types::{CheckId, CheckOutcome, EntryKind};
use super::universe::{LEFT_OUT_REASONS, TextUniverse};

/// A hand-frozen answer at the corpus pin. An empty answer is an explicit
/// empty `edges` or `chains` array, not a missing answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GraphEntry {
    pub id: String,
    pub query: Option<String>,
    pub complete: bool,
    pub exit: i32,
    #[serde(flatten)]
    pub answer: GraphAnswer,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum GraphAnswer {
    Callers {
        namespace: Namespace,
        depth: u32,
        edges: Vec<FrozenEdge>,
    },
    /// One entry per shortest chain. Each chain lists call sites from A to B.
    Path {
        target: String,
        chains: Vec<Vec<FrozenEdge>>,
    },
    /// Every hop-1 use, any explicit later-hop witnesses, and the pinned
    /// caller coordinates from the comparator, when one exists.
    Impact {
        #[serde(default)]
        mode: ImpactMode,
        depth: u32,
        sites: Vec<FrozenImpactSite>,
        files: BTreeMap<String, FileKind>,
        callers: Vec<EdgeKey>,
    },
    Cycles {
        groups: Vec<FrozenCycleGroup>,
        /// Closed examples, with the first path repeated at the end.
        cycles: Vec<Vec<String>>,
        group_count: usize,
        self_imports: Vec<FrozenCycleGroup>,
    },
}

/// Whole-group evidence. Keep pair records separate from the example.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenCycleGroup {
    members: Vec<String>,
    pairs: Vec<CyclePair>,
    load_time: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct CyclePair {
    from: String,
    to: String,
    kinds: Vec<CycleKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CycleKind {
    Type,
    Value,
    Load,
    TypeChecking,
    Local,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImpactMode {
    #[default]
    Name,
    Path,
}

impl GraphEntry {
    pub fn op(&self) -> GraphOp {
        match self.answer {
            GraphAnswer::Callers { .. } => GraphOp::Callers,
            GraphAnswer::Path { .. } => GraphOp::Path,
            GraphAnswer::Impact { .. } => GraphOp::Impact,
            GraphAnswer::Cycles { .. } => GraphOp::Cycles,
        }
    }

    pub(crate) fn kind(&self) -> EntryKind {
        match self.answer {
            GraphAnswer::Callers { .. } => EntryKind::Graph,
            GraphAnswer::Path { .. } => EntryKind::GraphPath,
            GraphAnswer::Cycles { .. } => EntryKind::GraphCycles,
            GraphAnswer::Impact { mode, .. } => match mode {
                ImpactMode::Name => EntryKind::GraphImpact,
                ImpactMode::Path => EntryKind::GraphImpactPath,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphOp {
    Callers,
    Path,
    Impact,
    Cycles,
}

impl GraphOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Callers => "callers",
            Self::Path => "path",
            Self::Impact => "impact",
            Self::Cycles => "cycles",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Namespace {
    Fn,
    Macro,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Family {
    Rust,
    #[serde(rename = "javascript")]
    JavaScript,
    Python,
    Go,
    Java,
    C,
    Cpp,
    #[serde(rename = "csharp")]
    CSharp,
    Ruby,
    Kotlin,
    Swift,
    Bash,
}

impl From<OracleLang> for Family {
    fn from(lang: OracleLang) -> Self {
        match lang {
            OracleLang::Rust => Self::Rust,
            OracleLang::Python => Self::Python,
            OracleLang::TypeScript | OracleLang::Tsx | OracleLang::JavaScript => Self::JavaScript,
            OracleLang::Go => Self::Go,
        }
    }
}

/// The call coordinate, not the holder coordinate. In particular, two calls
/// of one name on a line need not have the same kind.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EdgeKey {
    pub hop: u32,
    pub path: String,
    pub line: u32,
    pub column: usize,
    pub callee: String,
    family: Family,
    pub namespace: Namespace,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenEdge {
    pub key: EdgeKey,
    pub holder: Option<FrozenHolder>,
    /// An absent definition line is a frozen `name_only` edge.
    pub def_line: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenHolder {
    pub name: String,
    pub first_line: u32,
    /// The independent oracle checks the full span at the pin. The page
    /// states only the first line.
    pub last_line: u32,
    pub callable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ImpactRole {
    Call,
    Ref,
    Import,
}

impl From<ImpactRole> for SiteRole {
    fn from(role: ImpactRole) -> Self {
        match role {
            ImpactRole::Call => Self::Call,
            ImpactRole::Ref => Self::Ref,
            ImpactRole::Import => Self::Import,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Source,
    Test,
    Docs,
    Changelog,
    Generated,
}

type ImpactCoord<'a> = (u32, &'a str, u32, usize, &'a str);

impl EdgeKey {
    fn impact_coord(&self) -> ImpactCoord<'_> {
        (self.hop, &self.path, self.line, self.column, &self.callee)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrozenImpactSite {
    hop: u32,
    path: String,
    line: u32,
    column: usize,
    name: String,
    role: ImpactRole,
    holder: Option<ImpactHolder>,
    macro_argument: bool,
}

impl FrozenImpactSite {
    fn coord(&self) -> ImpactCoord<'_> {
        (self.hop, &self.path, self.line, self.column, &self.name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct ImpactHolder {
    name: String,
    first_line: u32,
    last_line: u32,
}

impl ImpactHolder {
    fn matches(&self, oracle: &Holder) -> bool {
        self.name == oracle.name
            && self.first_line == oracle.first_line
            && self.last_line == oracle.last_line
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct ImpactEdge {
    #[serde(flatten)]
    key: EdgeKey,
    role: ImpactRole,
    #[serde(deserialize_with = "explicit_option")]
    holder: Option<PageHolder>,
    #[serde(deserialize_with = "explicit_option")]
    definition: Option<u32>,
    kind: Kind,
    name_only: bool,
    path_lossy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct ImpactFile {
    path: String,
    path_lossy: bool,
    file_kind: FileKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct ImpactPage {
    #[serde(flatten)]
    layers: LayerPage<ImpactEdge>,
    files: Vec<ImpactFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct PageHolder {
    name: String,
    first_line: u32,
    callable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Assigned,
    NameOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct PageEdge {
    #[serde(flatten)]
    key: EdgeKey,
    #[serde(deserialize_with = "explicit_option")]
    holder: Option<PageHolder>,
    kind: Kind,
    #[serde(deserialize_with = "explicit_option")]
    def_line: Option<u32>,
    name_only: bool,
    path_lossy: bool,
}

/// JSON must distinguish a null value from a key the page did not state.
fn explicit_option<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Option::deserialize(deserializer)
}

impl PageEdge {
    fn holder_matches(&self, frozen: &FrozenEdge) -> bool {
        match (&self.holder, &frozen.holder) {
            (None, None) => true,
            (Some(got), Some(want)) => {
                got.name == want.name
                    && got.first_line == want.first_line
                    && got.callable == want.callable
            }
            _ => false,
        }
    }

    fn matches_call(&self, call: &CallSite) -> bool {
        call.callee == self.key.callee
            && call.line == self.key.line
            && call.column == self.key.column
            && match (&self.holder, &call.holder) {
                (None, None) => true,
                (Some(got), Some(want)) => {
                    got.name == want.name && got.first_line == want.first_line
                }
                _ => false,
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Hop {
    hop: u32,
    listed: u64,
    hidden: u64,
    total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Parse {
    admitted: u64,
    files: u64,
    bytes: u64,
    not_code: u64,
    unparsed: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Bounds {
    limit_hidden: u64,
    offset_hidden: u64,
    text_hidden: u64,
    hidden_names: u64,
    hidden_nodes: u64,
    hidden_edges: u64,
    hidden_long_holders: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct LayerQuery {
    #[serde(flatten)]
    target: LayerTarget,
    depth: u32,
    limit: u32,
    offset: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
enum LayerTarget {
    Path { path: String, path_lossy: bool },
    Name { name: String },
}

impl LayerTarget {
    fn matches(&self, entry: &GraphEntry) -> bool {
        match (self, &entry.answer) {
            (
                Self::Path {
                    path,
                    path_lossy: false,
                },
                GraphAnswer::Impact {
                    mode: ImpactMode::Path,
                    ..
                },
            ) => entry
                .query
                .as_deref()
                .is_some_and(|query| path == &graph_path_echo(impact_path(query))),
            (
                Self::Name { name },
                GraphAnswer::Callers { .. }
                | GraphAnswer::Impact {
                    mode: ImpactMode::Name,
                    ..
                },
            ) => entry.query.as_ref() == Some(name),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct LayerPage<E> {
    query: LayerQuery,
    edges: Vec<E>,
    hops: Vec<Hop>,
    left_out: BTreeMap<String, u64>,
    bounds: Bounds,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct PathQuery {
    from: String,
    to: String,
    max_depth: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct PathPage {
    query: PathQuery,
    chain: Vec<PageEdge>,
    other_chains: u64,
    other_chains_capped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct PageCycleGroup {
    members: Vec<String>,
    member_count: u64,
    pairs: Vec<CyclePair>,
    edge_count: u64,
    /// JSON leaves out the closing repeat. The frozen example includes it.
    example: Vec<String>,
    example_edges: u64,
    /// Keep absence distinct from `false` so the group checks can fail it.
    load_time: Option<bool>,
    path_lossy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct CycleCounts {
    resolved: u64,
    unresolved: u64,
    refused: u64,
    dropped: u64,
    target_not_parsed: u64,
    pairs: u64,
    vertices: u64,
    out_of_scope: u64,
}

impl CycleCounts {
    /// Pool `resolved / (resolved + unresolved + refused + dropped +
    /// target_not_parsed)` across cycles pages. A zero denominator gives no row.
    fn tally(&self) -> anyhow::Result<Tally> {
        let all = sum([
            self.resolved,
            self.unresolved,
            self.refused,
            self.dropped,
            self.target_not_parsed,
        ])
        .context("cycles specifier count overflow")?;
        Ok(Tally {
            good: self.resolved,
            all,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct CycleBounds {
    text_hidden: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct CyclesPage {
    groups: Vec<PageCycleGroup>,
    self_imports: Vec<PageCycleGroup>,
    counts: CycleCounts,
    left_out: BTreeMap<String, u64>,
    bounds: CycleBounds,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum GraphPage {
    Callers(LayerPage<PageEdge>),
    Impact(ImpactPage),
    Path(PathPage),
    Cycles(CyclesPage),
}

/// The fields of the graph JSON page that the scoreboard grades. Other fields
/// (such as usage text) need not be stored by the runner.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GraphEnvelope {
    version: u32,
    pub complete: bool,
    pub duration_ms: Option<u64>,
    parse: Parse,
    #[serde(flatten)]
    page: GraphPage,
    #[serde(default, rename = "error", deserialize_with = "reject_error")]
    _error: (),
}

fn reject_error<'de, D: Deserializer<'de>>(_: D) -> Result<(), D::Error> {
    Err(serde::de::Error::custom("graph returned an error envelope"))
}

impl GraphEnvelope {
    /// Reject absent or malformed graded fields, a usage error and versions
    /// this adapter does not know. `complete: false` is a valid observation.
    pub fn parse(stdout: &[u8], op: GraphOp) -> anyhow::Result<Self> {
        let page: Self = serde_json::from_slice(stdout).context("invalid graph envelope")?;
        anyhow::ensure!(
            page.version == 1,
            "unsupported graph version {}",
            page.version
        );
        anyhow::ensure!(
            matches!(
                (&page.page, op),
                (GraphPage::Callers(_), GraphOp::Callers)
                    | (GraphPage::Path(_), GraphOp::Path)
                    | (GraphPage::Impact(_), GraphOp::Impact)
                    | (GraphPage::Cycles(_), GraphOp::Cycles)
            ),
            "graph returned the wrong op"
        );
        Ok(page)
    }
}

/// Graph keeps its own page and exit code, apart from search metrics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphObservation {
    pub page: GraphEnvelope,
    pub exit_code: i32,
}

const MAX_DEPTH: u32 = 3;
// Independent copy of the impact PATH input bound in cmd/graph/read.rs.
const MAX_IMPACT_PATH_BYTES: usize = 4_096;

fn impact_path(query: &str) -> &str {
    query.strip_prefix("./").unwrap_or(query)
}

fn is_root_relative_file(path: &str) -> bool {
    Path::new(path)
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
        && path.split('/').all(|c| !matches!(c, "" | "." | ".."))
        && !path.chars().any(char::is_control)
}

/// Match the UTF-8 path spelling in the graph JSON contract.
/// See `quote_path` in the CLI's output module.
pub(super) fn graph_path_echo(path: &str) -> Cow<'_, str> {
    let hidden =
        |c: char| c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    if !path.starts_with('"') && !path.chars().any(hidden) {
        return Cow::Borrowed(path);
    }
    let mut out = String::with_capacity(path.len() + 2);
    out.push('"');
    for c in path.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if hidden(c) => {
                for b in c.encode_utf8(&mut [0; 4]).bytes() {
                    out.push_str(&format!("\\{b:03o}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    Cow::Owned(out)
}

/// A frozen example starts at the first member and ends with its closing repeat.
/// Match each example to a different group, including singleton self-imports.
fn examples_cover_groups(
    groups: &[FrozenCycleGroup],
    self_imports: &[FrozenCycleGroup],
    cycles: &[Vec<String>],
) -> bool {
    if cycles.len() != groups.len() + self_imports.len() {
        return false;
    }
    let mut by_start: BTreeMap<_, _> = groups
        .iter()
        .chain(self_imports)
        .filter_map(|group| Some((group.members.first()?, &group.members)))
        .collect();
    cycles.iter().all(|cycle| {
        let Some((end, prefix)) = cycle.split_last() else {
            return false;
        };
        prefix.first() == Some(end)
            && by_start
                .remove(end)
                .is_some_and(|members| prefix.iter().all(|path| members.contains(path)))
    })
}

/// Reject table entries that would make the checks vacuous or ambiguous.
pub(crate) fn validate_entry(entry: &GraphEntry) -> anyhow::Result<()> {
    static NAME: LazyLock<Result<regex::Regex, regex::Error>> =
        LazyLock::new(|| regex::Regex::new(r"^[\p{XID_Start}_$][\p{XID_Continue}$]*$"));
    if let GraphAnswer::Cycles {
        groups,
        cycles,
        group_count,
        self_imports,
    } = &entry.answer
    {
        anyhow::ensure!(entry.query.is_none(), "cycles must not have a query");
        anyhow::ensure!(
            groups.len() == *group_count,
            "cycles group count does not match its groups"
        );
        anyhow::ensure!(
            examples_cover_groups(groups, self_imports, cycles),
            "cycles needs one distinct closed example per group or self-import"
        );
        let empty = groups.is_empty() && self_imports.is_empty();
        anyhow::ensure!(
            entry.exit == i32::from(empty),
            "graph exit does not match its frozen answer"
        );
        return Ok(());
    }
    let query = entry.query.as_deref().context("graph query is required")?;
    let name = NAME.as_ref().context("invalid graph identifier rule")?;

    let valid_name = |value: &str| value.len() <= 256 && name.is_match(value);
    if let GraphAnswer::Impact {
        mode: ImpactMode::Path,
        ..
    } = entry.answer
    {
        anyhow::ensure!(
            query.len() <= MAX_IMPACT_PATH_BYTES
                && (query.starts_with("./") || !name.is_match(query))
                && is_root_relative_file(impact_path(query)),
            "impact query is not a bounded root-relative path"
        );
    } else {
        anyhow::ensure!(
            valid_name(query),
            "graph query is not a bounded bare identifier"
        );
    }
    let empty = match &entry.answer {
        GraphAnswer::Callers { depth, edges, .. } => {
            anyhow::ensure!(
                (1..=MAX_DEPTH).contains(depth),
                "graph depth must be 1 to 3"
            );
            let mut keys = BTreeMap::new();
            for edge in edges {
                validate_edge(edge, *depth, &valid_name)?;
                let key = &edge.key;
                anyhow::ensure!(
                    key.hop != 1 || key.callee == query,
                    "first-hop edge does not call the graph query"
                );
                anyhow::ensure!(
                    keys.insert(key, ()).is_none(),
                    "duplicate frozen graph edge"
                );
            }
            edges.is_empty()
        }
        GraphAnswer::Path { target, chains } => {
            anyhow::ensure!(
                valid_name(target) && target != query,
                "invalid graph path target"
            );
            validate_chains(chains, query, target, &valid_name)?;
            chains.is_empty()
        }
        GraphAnswer::Impact {
            mode,
            depth,
            sites,
            files,
            callers,
        } => {
            anyhow::ensure!(
                (1..=MAX_DEPTH).contains(depth),
                "graph depth must be 1 to 3"
            );
            let mut site_coords = BTreeSet::new();
            for site in sites {
                anyhow::ensure!(
                    site_coords.insert(site.coord()),
                    "duplicate frozen impact site: {:?}",
                    site.coord()
                );
                anyhow::ensure!(
                    (1..=*depth).contains(&site.hop)
                        && site.line > 0
                        && !site.path.is_empty()
                        && valid_name(&site.name)
                        && files.contains_key(&site.path)
                        && if site.hop == 1 {
                            *mode == ImpactMode::Path || site.name == query
                        } else {
                            site.role == ImpactRole::Call
                        },
                    "invalid frozen impact site: {:?}",
                    site.coord()
                );
                if let Some(holder) = &site.holder {
                    anyhow::ensure!(
                        !holder.name.is_empty()
                            && holder.first_line > 0
                            && holder.first_line <= site.line
                            && site.line <= holder.last_line,
                        "invalid frozen impact holder"
                    );
                }
            }
            let mut keys = BTreeSet::new();
            for key in callers {
                anyhow::ensure!(
                    (1..=*depth).contains(&key.hop)
                        && key.line > 0
                        && valid_name(&key.callee)
                        && files.contains_key(&key.path)
                        && (key.hop != 1 || *mode == ImpactMode::Path || key.callee == query)
                        && keys.insert(key),
                    "invalid or duplicate frozen impact caller: {:?}",
                    key.impact_coord()
                );
            }
            let empty = !sites.iter().any(|site| site.hop == 1);
            anyhow::ensure!(
                !empty || (sites.is_empty() && files.is_empty() && callers.is_empty()),
                "impact cannot have files or later hops without a first hop"
            );
            empty
        }
        GraphAnswer::Cycles { .. } => anyhow::bail!("expected a graph query"),
    };
    anyhow::ensure!(
        entry.exit == i32::from(empty),
        "graph exit does not match its frozen answer"
    );
    Ok(())
}

fn validate_edge(
    edge: &FrozenEdge,
    depth: u32,
    valid_name: &impl Fn(&str) -> bool,
) -> anyhow::Result<()> {
    let key = &edge.key;
    anyhow::ensure!(
        (1..=depth).contains(&key.hop)
            && key.line > 0
            && !key.path.is_empty()
            && valid_name(&key.callee),
        "invalid frozen graph edge coordinate"
    );
    anyhow::ensure!(
        edge.def_line != Some(0),
        "invalid frozen graph definition line"
    );
    if let Some(holder) = &edge.holder {
        anyhow::ensure!(
            holder.first_line > 0
                && holder.first_line <= key.line
                && key.line <= holder.last_line
                && !holder.name.is_empty(),
            "invalid frozen graph holder"
        );
    }
    Ok(())
}

fn validate_chains(
    chains: &[Vec<FrozenEdge>],
    from: &str,
    to: &str,
    valid_name: &impl Fn(&str) -> bool,
) -> anyhow::Result<()> {
    let depth = chains.first().map_or(0, Vec::len);
    let mut keys = BTreeMap::new();
    for chain in chains {
        let [first, .., last] = chain.as_slice() else {
            anyhow::bail!("frozen graph path must have 2 or 3 hops");
        };
        anyhow::ensure!(
            chain.len() == depth && depth <= MAX_DEPTH as usize,
            "invalid frozen graph path length"
        );
        anyhow::ensure!(
            first
                .holder
                .as_ref()
                .is_some_and(|holder| holder.name == from)
                && last.key.callee == to,
            "frozen graph path does not connect its endpoints"
        );
        for (edge, hop) in chain.iter().zip((1..=depth as u32).rev()) {
            validate_edge(edge, MAX_DEPTH, valid_name)?;
            anyhow::ensure!(
                edge.key.hop == hop,
                "frozen graph path hops are out of order"
            );
        }
        anyhow::ensure!(
            chain.windows(2).all(|pair| {
                let [left, right] = pair else { return false };
                left.key.family == right.key.family
                    && left.key.namespace == Namespace::Fn
                    && right
                        .holder
                        .as_ref()
                        .is_some_and(|holder| holder.callable && holder.name == left.key.callee)
            }),
            "frozen graph path hops do not join"
        );
        let sites: Vec<_> = chain.iter().map(|edge| &edge.key).collect();
        anyhow::ensure!(
            keys.insert(sites, ()).is_none(),
            "duplicate frozen graph path"
        );
    }
    Ok(())
}

/// Validate each frozen call against the exact coordinates and holder span
/// in the pinned text. Never open a path from a graph entry or page.
pub(crate) fn check_integrity(
    entry: &GraphEntry,
    text: Option<&TextUniverse>,
) -> anyhow::Result<()> {
    validate_entry(entry)?;
    let Some(text) = text else { return Ok(()) };
    let mut oracle = PinnedCalls::new(text);
    match &entry.answer {
        GraphAnswer::Callers { edges, .. } => {
            edges.iter().try_for_each(|edge| oracle.confirm(edge))
        }
        GraphAnswer::Path { chains, .. } => chains
            .iter()
            .flatten()
            .try_for_each(|edge| oracle.confirm(edge)),
        GraphAnswer::Impact {
            mode,
            sites,
            callers,
            files,
            ..
        } => {
            let coords = sites
                .iter()
                .map(FrozenImpactSite::coord)
                .chain(callers.iter().map(EdgeKey::impact_coord));
            if *mode == ImpactMode::Path {
                let query = entry.query.as_deref().context("impact query is required")?;
                check_impact_path(text, impact_path(query), coords.clone())?;
            }
            let roles = pinned_roles(text, coords)?;
            for path in files.keys() {
                anyhow::ensure!(
                    text.text(path).is_some(),
                    "{path} is not in the pinned text universe"
                );
            }
            for site in sites {
                let (_, path, line, column, name) = site.coord();
                let confirmed = roles.get(path).is_some_and(|(_, rows)| {
                    rows.iter().any(|row| {
                        matches_role_site(row, line, column, name, site.role)
                            && site.macro_argument == row.macro_argument
                            && match (&site.holder, &row.holder) {
                                (None, None) => true,
                                (Some(want), Some(got)) => want.matches(got),
                                _ => false,
                            }
                    })
                });
                anyhow::ensure!(
                    confirmed,
                    "{path}:{line}:{column} does not match frozen impact site {name:?}"
                );
            }
            for key in callers {
                let (_, path, line, column, name) = key.impact_coord();
                let confirmed = roles.get(path).is_some_and(|(lang, rows)| {
                    Family::from(*lang) == key.family
                        && rows
                            .iter()
                            .any(|row| matches_role_site(row, line, column, name, ImpactRole::Call))
                });
                anyhow::ensure!(
                    confirmed,
                    "{path}:{line}:{column} is not a pinned call to {name:?}"
                );
            }
            Ok(())
        }
        GraphAnswer::Cycles { .. } => Ok(()),
    }
}

/// Check the PATH rules for both frozen sites and comparator keys. Only the
/// first hop excludes the target file; its calls can occur on later hops.
fn check_impact_path<'a>(
    text: &TextUniverse,
    query: &str,
    coords: impl Iterator<Item = ImpactCoord<'a>>,
) -> anyhow::Result<()> {
    let (LangClass::Oracle(lang), Some(source)) = (classify(query), text.text(query)) else {
        anyhow::bail!("{query} is not pinned source with a role oracle");
    };
    let family = Family::from(lang);
    let seeds = file_scope_names(lang, source)
        .with_context(|| format!("reading oracle file-scope declarations in {query}"))?;
    for (hop, path, line, column, name) in coords {
        if hop == 1 {
            anyhow::ensure!(
                seeds.contains(name),
                "{path}:{line}:{column}: {name:?} is not a top-level declaration of {query}"
            );
            anyhow::ensure!(
                path != query,
                "{path}:{line}:{column}: first-hop use of {name:?} is in the query file"
            );
        }
        anyhow::ensure!(
            matches!(classify(path), LangClass::Oracle(lang) if Family::from(lang) == family),
            "{path}:{line}:{column}: use of {name:?} is outside the language family of {query}"
        );
    }
    Ok(())
}

fn matches_role_site(
    row: &RoleSite,
    line: u32,
    column: usize,
    name: &str,
    role: ImpactRole,
) -> bool {
    (row.line, row.column, row.name.as_str(), row.role) == (line, column, name, role.into())
}

/// Parse each pinned source once for the requested names. Never open a path
/// supplied by a frozen row or by the product page.
fn pinned_roles<'a>(
    text: &TextUniverse,
    coords: impl Iterator<Item = ImpactCoord<'a>>,
) -> anyhow::Result<BTreeMap<&'a str, (OracleLang, Vec<RoleSite>)>> {
    let mut paths: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (_, path, _, _, name) in coords {
        paths.entry(path).or_default().insert(name);
    }
    let mut roles = BTreeMap::new();
    for (path, names) in paths {
        if let (LangClass::Oracle(lang), Some(source)) = (classify(path), text.text(path)) {
            let rows = role_site_list(lang, source, &names.into_iter().collect::<Vec<_>>())
                .with_context(|| format!("reading oracle use sites in {path}"))?;
            roles.insert(path, (lang, rows));
        }
    }
    Ok(roles)
}

struct PinnedCalls<'a> {
    text: &'a TextUniverse,
    files: BTreeMap<&'a str, (Family, Vec<CallSite>)>,
}

impl<'a> PinnedCalls<'a> {
    fn new(text: &'a TextUniverse) -> Self {
        Self {
            text,
            files: BTreeMap::new(),
        }
    }

    fn confirm(&mut self, edge: &'a FrozenEdge) -> anyhow::Result<()> {
        let key = &edge.key;
        let path = key.path.as_str();
        let (family, calls) = match self.files.entry(path) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let source = self.text.text(path).with_context(|| {
                    format!("{path} is not in the oracle's text universe at the pinned commit")
                })?;
                let LangClass::Oracle(lang) = classify(path) else {
                    anyhow::bail!("{path} has no call-site oracle");
                };
                let calls = call_sites(lang, source)
                    .with_context(|| format!("reading oracle calls in {path}"))?;
                entry.insert((Family::from(lang), calls))
            }
        };
        anyhow::ensure!(
            key.family == *family,
            "{path} does not belong to the frozen graph family"
        );
        let coordinate = (key.line, key.column, key.callee.as_str());
        let index = calls
            .binary_search_by_key(&coordinate, |call| {
                (call.line, call.column, call.callee.as_str())
            })
            .ok()
            .with_context(|| {
                format!(
                    "{path}:{}:{} is not an oracle call to {:?}",
                    key.line, key.column, key.callee
                )
            })?;
        let holder_matches = match (&edge.holder, &calls[index].holder) {
            (None, None) => true,
            (Some(frozen), Some(oracle)) => {
                frozen.name == oracle.name
                    && frozen.first_line == oracle.first_line
                    && frozen.last_line == oracle.last_line
            }
            _ => false,
        };
        anyhow::ensure!(
            holder_matches,
            "{path}:{}:{} frozen holder does not match the oracle's innermost holder",
            key.line,
            key.column
        );
        Ok(())
    }
}

/// The frozen answers and the page keyed independently of assignment, so
/// `graph.kind_right` can report an incorrect assignment without a recall miss.
struct GraphOracle<'a> {
    frozen: BTreeMap<&'a EdgeKey, &'a FrozenEdge>,
    page: BTreeMap<&'a EdgeKey, &'a PageEdge>,
}

impl<'a> GraphOracle<'a> {
    fn new(edges: &'a [FrozenEdge], page: &'a LayerPage<PageEdge>) -> Self {
        Self {
            frozen: edges.iter().map(|e| (&e.key, e)).collect(),
            page: page.edges.iter().map(|e| (&e.key, e)).collect(),
        }
    }

    fn recall(&self) -> CheckOutcome {
        let missing = self
            .frozen
            .iter()
            .filter(|(key, edge)| {
                !self
                    .page
                    .get(**key)
                    .is_some_and(|got| !got.path_lossy && got.holder_matches(edge))
            })
            .count();
        outcome(missing == 0, || {
            format!("{missing} frozen graph edges are absent")
        })
    }

    fn kind_right(&self, page: &LayerPage<PageEdge>) -> CheckOutcome {
        let wrong = page
            .edges
            .iter()
            .filter(|got| {
                let frozen = self.frozen.get(&got.key);
                let want = frozen.and_then(|edge| edge.def_line);
                let name_only = want.is_none();
                let kind = if name_only {
                    Kind::NameOnly
                } else {
                    Kind::Assigned
                };
                got.def_line != want || got.name_only != name_only || got.kind != kind
            })
            .count();
        outcome(wrong == 0, || {
            format!("{wrong} graph edges have a wrong kind or definition line")
        })
    }
}

impl ImpactPage {
    /// Hop 1 is exhaustive. Later hops may have more than the pinned
    /// comparator and the independently frozen witnesses.
    fn recall(&self, sites: &[FrozenImpactSite]) -> CheckOutcome {
        let files_intact = self.layers.edges.iter().filter(|e| e.key.hop == 1).count()
            == sites.iter().filter(|s| s.hop == 1).count();
        let mut reported = BTreeMap::<_, usize>::new();
        for edge in self.layers.edges.iter().filter(|e| !e.path_lossy) {
            let holder = edge
                .holder
                .as_ref()
                .map(|h| (h.name.as_str(), h.first_line));
            *reported
                .entry((edge.key.impact_coord(), holder))
                .or_default() += 1;
        }
        let mut missing = 0;
        for site in sites {
            let holder = site
                .holder
                .as_ref()
                .map(|h| (h.name.as_str(), h.first_line));
            match reported.get_mut(&(site.coord(), holder)) {
                Some(count) if *count > 0 => *count -= 1,
                _ => missing += 1,
            }
        }
        outcome(files_intact && missing == 0, || {
            format!(
                "impact first-hop count matches: {files_intact}; missing frozen sites: {missing}"
            )
        })
    }

    fn role_right(&self, sites: &[FrozenImpactSite]) -> CheckOutcome {
        let frozen: BTreeMap<_, _> = sites.iter().map(|site| (site.coord(), site.role)).collect();
        let wrong = self
            .layers
            .edges
            .iter()
            .filter(|edge| {
                let assignment_right = match edge.role {
                    ImpactRole::Call => {
                        let assigned = edge.definition.is_some_and(|line| line > 0);
                        edge.definition != Some(0)
                            && edge.name_only != assigned
                            && (edge.kind == Kind::Assigned) == assigned
                    }
                    ImpactRole::Ref | ImpactRole::Import => {
                        edge.key.hop == 1
                            && edge.definition.is_none()
                            && edge.name_only
                            && edge.kind == Kind::NameOnly
                    }
                };
                !assignment_right
                    || frozen
                        .get(&edge.key.impact_coord())
                        .is_some_and(|role| *role != edge.role)
            })
            .count();
        outcome(wrong == 0, || {
            format!("{wrong} impact edges have a wrong role or assignment")
        })
    }

    fn files_right(&self, expected: &BTreeMap<String, FileKind>) -> CheckOutcome {
        let files: BTreeMap<_, _> = self
            .files
            .iter()
            .filter(|f| !f.path_lossy)
            .map(|file| (file.path.as_str(), file.file_kind))
            .collect();
        // The scoreboard requests the full walk. The edges and the summary
        // must each name the frozen files, even for unpinned later-hop edges.
        let edge_paths: BTreeSet<_> = self
            .layers
            .edges
            .iter()
            .map(|edge| (edge.key.path.as_str(), edge.path_lossy))
            .collect();
        outcome(
            self.files.len() == expected.len()
                && files.len() == expected.len()
                && edge_paths
                    .into_iter()
                    .eq(expected.keys().map(|path| (path.as_str(), false)))
                && expected
                    .iter()
                    .all(|(path, kind)| files.get(path.as_str()) == Some(kind)),
            || "impact edges or summary do not match the frozen paths and file kinds".into(),
        )
    }

    fn contains_callers(&self, sites: &[FrozenImpactSite], callers: &[EdgeKey]) -> CheckOutcome {
        let keys: BTreeSet<_> = self
            .layers
            .edges
            .iter()
            .filter(|edge| !edge.path_lossy && edge.role == ImpactRole::Call)
            .map(|edge| &edge.key)
            .collect();
        let coords: BTreeSet<_> = keys.iter().map(|key| key.impact_coord()).collect();
        let missing = callers.iter().filter(|key| !keys.contains(*key)).count()
            + sites
                .iter()
                .filter(|site| {
                    site.hop == 1
                        && site.role == ImpactRole::Call
                        && !coords.contains(&site.coord())
                })
                .count();
        outcome(missing == 0, || {
            format!("impact does not include {missing} required callers")
        })
    }
}

/// Grade one HARD graph check. Missing graph data is a harness error, never
/// a green check on the placeholder search page.
pub(crate) fn check(
    check: CheckId,
    entry: &GraphEntry,
    observed: &GraphObservation,
    text: &TextUniverse,
) -> anyhow::Result<CheckOutcome> {
    let envelope = &observed.page;
    match (&entry.answer, &envelope.page) {
        (GraphAnswer::Callers { depth, edges, .. }, GraphPage::Callers(page)) => Ok(match check {
            CheckId::GraphCallersRecall => GraphOracle::new(edges, page).recall(),
            CheckId::GraphKindRight => GraphOracle::new(edges, page).kind_right(page),
            CheckId::GraphAccounted => accounted(entry, *depth, envelope, page, |e| &e.key, text),
            CheckId::GraphExit => outcome(observed.exit_code == entry.exit, || {
                format!("graph exit {}, expected {}", observed.exit_code, entry.exit)
            }),
            _ => anyhow::bail!("not a graph callers check: {check}"),
        }),
        (
            GraphAnswer::Impact {
                depth,
                sites,
                files,
                callers,
                ..
            },
            GraphPage::Impact(page),
        ) => {
            let layers = &page.layers;
            Ok(match check {
                CheckId::GraphImpactRecall => page.recall(sites),
                CheckId::GraphImpactRoleRight => page.role_right(sites),
                CheckId::GraphImpactFiles => page.files_right(files),
                CheckId::GraphImpactContainsCallers => page.contains_callers(sites, callers),
                CheckId::GraphAccounted => {
                    accounted(entry, *depth, envelope, layers, |e| &e.key, text)
                }
                CheckId::GraphExit => outcome(observed.exit_code == entry.exit, || {
                    format!("graph exit {}, expected {}", observed.exit_code, entry.exit)
                }),
                _ => anyhow::bail!("not a graph impact check: {check}"),
            })
        }
        (
            GraphAnswer::Cycles {
                groups,
                cycles,
                group_count,
                self_imports,
            },
            GraphPage::Cycles(page),
        ) => Ok(match check {
            CheckId::GraphCyclesExact => page.exact(groups, cycles, *group_count, self_imports),
            CheckId::GraphCycleValid => CycleEvidence::new(text)?.examples_valid(page),
            CheckId::GraphCyclesOracleAgree => CycleEvidence::new(text)?.agrees(page),
            CheckId::GraphAccounted => page.accounted(entry, envelope, text),
            CheckId::GraphExit => outcome(observed.exit_code == entry.exit, || {
                format!("graph exit {}, expected {}", observed.exit_code, entry.exit)
            }),
            _ => anyhow::bail!("not a graph cycles check: {check}"),
        }),
        (GraphAnswer::Path { target, chains }, GraphPage::Path(page))
            if check == CheckId::GraphPathValid =>
        {
            Ok(path_valid(entry, target, chains, observed, page, text))
        }
        _ => anyhow::bail!("graph check {check} does not match the entry and page"),
    }
}

type PairKinds<'a> = BTreeMap<(Cow<'a, str>, Cow<'a, str>), BTreeSet<CycleKind>>;

/// Compare pair records by endpoints, not list order or summary kinds.
/// Refuse duplicate pair records and missing or repeated kinds.
fn pair_kinds<'a>(
    pairs: &'a [CyclePair],
    spell: impl Fn(&'a str) -> Cow<'a, str>,
) -> Option<PairKinds<'a>> {
    let mut keyed = BTreeMap::new();
    for pair in pairs {
        let kinds: BTreeSet<_> = pair.kinds.iter().copied().collect();
        if kinds.is_empty()
            || kinds.len() != pair.kinds.len()
            || keyed
                .insert((spell(&pair.from), spell(&pair.to)), kinds)
                .is_some()
        {
            return None;
        }
    }
    Some(keyed)
}

#[cfg(test)]
#[test]
fn cycles_pair_kinds_rejects_an_empty_kind_list() {
    let pair = CyclePair {
        from: "a.ts".into(),
        to: "b.ts".into(),
        kinds: vec![],
    };
    assert!(pair_kinds(&[pair], Cow::Borrowed).is_none());
}

impl PageCycleGroup {
    fn agrees(&self, members: &[Cow<'_, str>], pairs: &PairKinds<'_>, load_time: bool) -> bool {
        !self.path_lossy
            && self.members == members
            && self.load_time == Some(load_time)
            && pair_kinds(&self.pairs, Cow::Borrowed).as_ref() == Some(pairs)
    }

    fn matches_frozen(&self, frozen: &FrozenCycleGroup) -> bool {
        pair_kinds(&frozen.pairs, graph_path_echo).is_some_and(|pairs| {
            let members: Vec<_> = frozen
                .members
                .iter()
                .map(|name| graph_path_echo(name))
                .collect();
            self.agrees(&members, &pairs, frozen.load_time)
        })
    }

    fn states_example(&self) -> bool {
        !self.path_lossy
            && !self.example.is_empty()
            && self.example_edges == self.example.len() as u64
            && self.members.first() == self.example.first()
            && self.example.iter().all(|p| self.members.contains(p))
    }
}

impl CyclesPage {
    fn all_groups(&self) -> impl Iterator<Item = &PageCycleGroup> {
        self.groups.iter().chain(&self.self_imports)
    }

    fn exact(
        &self,
        groups: &[FrozenCycleGroup],
        cycles: &[Vec<String>],
        count: usize,
        self_imports: &[FrozenCycleGroup],
    ) -> CheckOutcome {
        let matches = |page: &[PageCycleGroup], frozen: &[FrozenCycleGroup]| {
            page.len() == frozen.len()
                && page
                    .iter()
                    .zip(frozen)
                    .all(|(got, want)| got.matches_frozen(want))
        };
        if self.groups.len() != count
            || !matches(&self.groups, groups)
            || !matches(&self.self_imports, self_imports)
        {
            return CheckOutcome::fail(
                "cycle groups, pair kinds or load-time flags differ from the freeze",
            );
        }
        outcome(
            cycles.iter().all(|cycle| {
                self.all_groups().any(|group| {
                    group.states_example()
                        && cycle.split_last().is_some_and(|(end, prefix)| {
                            Some(end) == prefix.first()
                                && prefix
                                    .iter()
                                    .map(|name| graph_path_echo(name))
                                    .eq(group.example.iter().map(String::as_str))
                        })
                })
            }),
            || "a frozen closed example does not match a reported group".into(),
        )
    }

    fn accounted(
        &self,
        entry: &GraphEntry,
        envelope: &GraphEnvelope,
        text: &TextUniverse,
    ) -> CheckOutcome {
        let parse = &envelope.parse;
        let internal = sum(self.all_groups().map(|group| group.edge_count));
        if self.counts.vertices != parse.files
            || self.counts.pairs > self.counts.resolved
            || internal.is_none_or(|n| n > self.counts.pairs)
            || self.bounds.text_hidden != 0
            || !self.all_groups().all(|group| {
                group.member_count == group.members.len() as u64
                    && group.edge_count == group.pairs.len() as u64
            })
            || (envelope.complete && self.counts.dropped != 0)
        {
            return CheckOutcome::fail(
                "cycle counters do not account for the reported groups or coverage",
            );
        }
        coverage_accounted(
            entry,
            envelope,
            &self.left_out,
            self.counts.out_of_scope,
            text,
        )
    }
}

impl From<ImportKind> for CycleKind {
    fn from(kind: ImportKind) -> Self {
        match kind {
            ImportKind::Type => Self::Type,
            ImportKind::Value => Self::Value,
            ImportKind::Load => Self::Load,
            ImportKind::TypeChecking => Self::TypeChecking,
            ImportKind::Local => Self::Local,
        }
    }
}

/// Check the examples and pair records against independent import evidence.
struct CycleEvidence<'a> {
    oracle: CycleOracle<'a>,
    outgoing: Vec<BTreeMap<usize, BTreeSet<CycleKind>>>,
}

impl<'a> CycleEvidence<'a> {
    fn new(text: &'a TextUniverse) -> anyhow::Result<Self> {
        let oracle = cycle_oracle(text.files())?;
        let mut outgoing = vec![BTreeMap::<_, BTreeSet<_>>::new(); oracle.paths.len()];
        for edge in &oracle.edges {
            outgoing[edge.from]
                .entry(edge.to)
                .or_default()
                .insert(edge.kind.into());
        }
        Ok(Self { oracle, outgoing })
    }

    /// Self-edges in a larger SCC belong to that group. Only singleton
    /// SCCs go in the separate self-import list.
    fn singletons(&self) -> BTreeMap<&[usize], bool> {
        let members: BTreeSet<_> = self
            .oracle
            .report
            .groups
            .iter()
            .flat_map(|group| group.members.iter().copied())
            .collect();
        let mut singletons = BTreeMap::<&[usize], bool>::new();
        for edge in self
            .oracle
            .report
            .self_edges
            .iter()
            .filter(|edge| !members.contains(&edge.from))
        {
            *singletons
                .entry(std::slice::from_ref(&edge.from))
                .or_default() |= edge.kind.is_load_time();
        }
        singletons
    }

    fn agrees(&self, page: &CyclesPage) -> CheckOutcome {
        let singletons = self.singletons();
        if page.groups.len() != self.oracle.report.groups.len()
            || page.self_imports.len() != singletons.len()
        {
            return CheckOutcome::fail(
                "reported cycle group or self-import count differs from the oracle",
            );
        }
        let groups = self
            .oracle
            .report
            .groups
            .iter()
            .map(|group| (group.members.as_slice(), group.load_time));
        outcome(
            page.all_groups()
                .zip(groups.chain(singletons))
                .all(|(got, (members, load_time))| {
                    let path = |node| graph_path_echo(self.oracle.paths[node]);
                    let names: Vec<_> = members.iter().map(|&node| path(node)).collect();
                    let pairs = members
                        .iter()
                        .flat_map(|&from| {
                            self.outgoing[from]
                                .iter()
                                .filter(move |(to, _)| members.binary_search(to).is_ok())
                                .map(move |(&to, kinds)| ((path(from), path(to)), kinds.clone()))
                        })
                        .collect();
                    got.agrees(&names, &pairs, load_time)
                }),
            || {
                "reported cycle members, pair kinds or load-time flags differ from the oracle"
                    .into()
            },
        )
    }

    fn examples_valid(&self, page: &CyclesPage) -> CheckOutcome {
        let singletons = self.singletons();
        if page.groups.len() != self.oracle.report.groups.len()
            || page.self_imports.len() != singletons.len()
        {
            return CheckOutcome::fail("cycle examples do not cover the oracle groups");
        }
        let groups = self
            .oracle
            .report
            .groups
            .iter()
            .map(|group| group.members.as_slice());
        outcome(
            page.all_groups()
                .zip(groups.chain(singletons.into_keys()))
                .all(|(got, members)| {
                    got.states_example()
                        && members
                            .first()
                            .and_then(|&start| self.example(start, members))
                            .is_some_and(|want| got.example == want)
                }),
            || "a cycle example is not the oracle's first shortest return".into(),
        )
    }

    /// BFS visits each vertex at most once. The first edge back to `start`
    /// closes the shortest return. Sorted neighbours break ties by path.
    fn example(&self, start: usize, members: &[usize]) -> Option<Vec<Cow<'a, str>>> {
        let mut parent = BTreeMap::from([(start, start)]);
        let mut queue = vec![start];
        for index in 0..members.len() {
            let &from = queue.get(index)?;
            for &to in self.outgoing.get(from)?.keys() {
                if to == start {
                    let mut path = Vec::new();
                    let mut node = from;
                    for _ in members {
                        path.push(graph_path_echo(self.oracle.paths[node]));
                        if node == start {
                            path.reverse();
                            return Some(path);
                        }
                        node = *parent.get(&node)?;
                    }
                    return None;
                }
                if members.binary_search(&to).is_ok()
                    && let Entry::Vacant(slot) = parent.entry(to)
                {
                    slot.insert(from);
                    queue.push(to);
                }
            }
        }
        None
    }
}

fn path_valid(
    entry: &GraphEntry,
    target: &str,
    chains: &[Vec<FrozenEdge>],
    observed: &GraphObservation,
    page: &PathPage,
    text: &TextUniverse,
) -> CheckOutcome {
    if Some(&page.query.from) != entry.query.as_ref()
        || page.query.to != target
        || page.query.max_depth != MAX_DEPTH
    {
        return CheckOutcome::fail("graph page does not describe the planned path query");
    }
    if observed.exit_code != entry.exit || observed.page.complete != entry.complete {
        return CheckOutcome::fail(format!(
            "graph path exit {}, complete {}; expected exit {}, complete {}",
            observed.exit_code, observed.page.complete, entry.exit, entry.complete
        ));
    }
    if page.other_chains_capped || page.other_chains != chains.len().saturating_sub(1) as u64 {
        return CheckOutcome::fail(
            "graph path does not state the exact frozen count of other chains",
        );
    }
    // Compare paths and lines from A, not backward hop numbers. For equal
    // position sequences, keep the first chain from the frozen answer.
    let first = chains.iter().min_by(|a, b| positions(a).cmp(positions(b)));
    let expected = first.map_or(&[][..], Vec::as_slice);
    if page.chain.len() != expected.len()
        || !page
            .chain
            .iter()
            .zip(expected)
            .all(|(got, want)| !got.path_lossy && got.key == want.key && got.holder_matches(want))
    {
        return CheckOutcome::fail("graph path does not match the first frozen shortest chain");
    }
    // Frozen equality proves the names join. The independent oracle still
    // must confirm the calls and holders at those exact pinned coordinates.
    let mut oracle = PinnedCalls::new(text);
    match expected.iter().try_for_each(|edge| oracle.confirm(edge)) {
        Ok(()) => CheckOutcome::Pass,
        Err(err) => CheckOutcome::fail(format!("{err:#}")),
    }
}

fn positions(chain: &[FrozenEdge]) -> impl Iterator<Item = (&std::path::Path, u32)> {
    chain
        .iter()
        .map(|edge| (std::path::Path::new(&edge.key.path), edge.key.line))
}

fn outcome(pass: bool, detail: impl FnOnce() -> String) -> CheckOutcome {
    if pass {
        CheckOutcome::Pass
    } else {
        CheckOutcome::fail(detail())
    }
}

fn sum(values: impl IntoIterator<Item = u64>) -> Option<u64> {
    values.into_iter().try_fold(0u64, u64::checked_add)
}

fn accounted<E>(
    entry: &GraphEntry,
    depth: u32,
    envelope: &GraphEnvelope,
    page: &LayerPage<E>,
    key: impl Fn(&E) -> &EdgeKey,
    text: &TextUniverse,
) -> CheckOutcome {
    if !page.query.target.matches(entry)
        || page.query.depth != depth
        || page.query.offset != 0
        || page.query.limit != super::runner::FULL_LIST_LIMIT
    {
        return CheckOutcome::fail("graph page does not describe the planned query");
    }
    if !hops_accounted(page, key) {
        return CheckOutcome::fail("graph hop counts do not account for the edge rows");
    }
    coverage_accounted(entry, envelope, &page.left_out, 0, text)
}

fn coverage_accounted(
    entry: &GraphEntry,
    envelope: &GraphEnvelope,
    left_out: &BTreeMap<String, u64>,
    out_of_scope: u64,
    text: &TextUniverse,
) -> CheckOutcome {
    if envelope.complete != entry.complete {
        return CheckOutcome::fail(format!(
            "graph complete {}, expected {}",
            envelope.complete, entry.complete
        ));
    }
    let parse = &envelope.parse;
    if sum(parse.unparsed.values().copied().chain([parse.files])) != Some(parse.admitted) {
        return CheckOutcome::fail("graph parsed plus unparsed does not equal admitted");
    }
    let candidates = sum(text.left_out().values().copied().chain([text.len() as u64]));
    let reported =
        sum(left_out
            .values()
            .copied()
            .chain([parse.admitted, parse.not_code, out_of_scope]));
    outcome(
        candidates.is_some()
            && candidates == reported
            && LEFT_OUT_REASONS.iter().all(|r| left_out.contains_key(*r))
            && left_out.len() == LEFT_OUT_REASONS.len(),
        || "graph admitted, not-code and left-out counts do not account for the corpus".into(),
    )
}

fn hops_accounted<E>(page: &LayerPage<E>, key: impl Fn(&E) -> &EdgeKey) -> bool {
    let mut listed = BTreeMap::<u32, u64>::new();
    let mut keys = BTreeSet::new();
    for edge in &page.edges {
        let key = key(edge);
        if !keys.insert(key) {
            return false;
        }
        *listed.entry(key.hop).or_default() += 1;
    }
    page.hops.len() <= page.query.depth as usize
        && page.hops.iter().zip(1..=page.query.depth).all(|(hop, n)| {
            hop.hop == n
                && hop.listed == listed.remove(&n).unwrap_or(0)
                && hop.listed.checked_add(hop.hidden) == Some(hop.total)
        })
        && listed.is_empty()
        && page.bounds.offset_hidden == 0
        && page.bounds.text_hidden == 0
        && (page.bounds.limit_hidden == 0 || page.edges.len() == page.query.limit as usize)
        && sum([
            page.bounds.limit_hidden,
            page.bounds.hidden_names,
            page.bounds.hidden_nodes,
            page.bounds.hidden_edges,
            page.bounds.hidden_long_holders,
        ])
        .is_some_and(|hidden| sum(page.hops.iter().map(|h| h.hidden)) == Some(hidden))
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Tally {
    good: u64,
    all: u64,
}

impl Tally {
    fn record(&mut self, good: bool) {
        self.good += u64::from(good);
        self.all += 1;
    }

    fn add(&mut self, other: Self) {
        self.good += other.good;
        self.all += other.all;
    }

    fn share(self) -> Option<f64> {
        (self.all != 0).then(|| self.good as f64 / self.all as f64)
    }
}

/// Per-query graph samples. Pool the numerators and denominators, not the
/// rounded scores. Graph parse costs never enter the search cost population.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphSample {
    files: u64,
    bytes: u64,
    precision: GraphPrecision,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GraphPrecision {
    Callers {
        edge: BTreeMap<OracleLang, Tally>,
        truth: Tally,
        assigned: Tally,
    },
    Path,
    Cycles(Tally),
    Impact {
        mode: ImpactMode,
        refs: BTreeMap<OracleLang, Tally>,
    },
}

pub(crate) fn measure(
    entry: &GraphEntry,
    observed: &GraphObservation,
    text: &TextUniverse,
) -> anyhow::Result<GraphSample> {
    let envelope = &observed.page;
    let precision = match (&entry.answer, &envelope.page) {
        (GraphAnswer::Callers { edges, .. }, GraphPage::Callers(page)) => {
            measure_callers(edges, page, text)?
        }
        // Path contributes only parse costs to the shared graph ratchets.
        (GraphAnswer::Path { .. }, GraphPage::Path(_)) => GraphPrecision::Path,
        (GraphAnswer::Cycles { .. }, GraphPage::Cycles(page)) => {
            GraphPrecision::Cycles(page.counts.tally()?)
        }
        (GraphAnswer::Impact { mode, .. }, GraphPage::Impact(page)) => GraphPrecision::Impact {
            mode: *mode,
            refs: measure_impact(page, text)?,
        },
        _ => anyhow::bail!("graph sample does not match the entry and page"),
    };
    Ok(GraphSample {
        files: envelope.parse.files,
        bytes: envelope.parse.bytes,
        precision,
    })
}

fn measure_callers(
    edges: &[FrozenEdge],
    page: &LayerPage<PageEdge>,
    text: &TextUniverse,
) -> anyhow::Result<GraphPrecision> {
    let mut edge_precision: BTreeMap<OracleLang, Tally> = BTreeMap::new();
    let mut truth = Tally::default();
    let mut assigned = Tally::default();
    let oracle = GraphOracle::new(edges, page);
    let mut calls = BTreeMap::new();
    for edge in &page.edges {
        truth.record(
            !edge.path_lossy
                && oracle
                    .frozen
                    .get(&edge.key)
                    .is_some_and(|want| edge.holder_matches(want)),
        );
        assigned.record(edge.kind == Kind::Assigned);
        let path = edge.key.path.as_str();
        let LangClass::Oracle(lang) = classify(path) else {
            continue;
        };
        // Classify from the path, not from the family the page claims. Look
        // up bytes in the pinned universe; never open a path from the page.
        let file_calls = match calls.entry(path) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(
                text.text(path)
                    .map(|source| call_sites(lang, source))
                    .transpose()?
                    .unwrap_or_default(),
            ),
        };
        let confirmed = !edge.path_lossy
            && edge.key.family == Family::from(lang)
            && file_calls.iter().any(|call| edge.matches_call(call));
        edge_precision.entry(lang).or_default().record(confirmed);
    }
    Ok(GraphPrecision::Callers {
        edge: edge_precision,
        truth,
        assigned,
    })
}

const fn metric(name: &'static str, direction: Direction) -> MetricDef {
    MetricDef {
        name,
        direction,
        tolerance: Tolerance::Exact,
        bar: "ratchet (graph)",
        beats: None,
    }
}

const PRECISION: [(OracleLang, MetricDef); 6] = [
    (
        OracleLang::Rust,
        metric("graph.edge_precision.rust", Direction::HigherBetter),
    ),
    (
        OracleLang::Python,
        metric("graph.edge_precision.python", Direction::HigherBetter),
    ),
    (
        OracleLang::TypeScript,
        metric("graph.edge_precision.typescript", Direction::HigherBetter),
    ),
    (
        OracleLang::Tsx,
        metric("graph.edge_precision.tsx", Direction::HigherBetter),
    ),
    (
        OracleLang::JavaScript,
        metric("graph.edge_precision.javascript", Direction::HigherBetter),
    ),
    (
        OracleLang::Go,
        metric("graph.edge_precision.go", Direction::HigherBetter),
    ),
];
const REF_PRECISION: [(OracleLang, MetricDef); 6] = [
    (
        OracleLang::Rust,
        metric("graph.impact_ref_precision.rust", Direction::HigherBetter),
    ),
    (
        OracleLang::Python,
        metric("graph.impact_ref_precision.python", Direction::HigherBetter),
    ),
    (
        OracleLang::TypeScript,
        metric(
            "graph.impact_ref_precision.typescript",
            Direction::HigherBetter,
        ),
    ),
    (
        OracleLang::Tsx,
        metric("graph.impact_ref_precision.tsx", Direction::HigherBetter),
    ),
    (
        OracleLang::JavaScript,
        metric(
            "graph.impact_ref_precision.javascript",
            Direction::HigherBetter,
        ),
    ),
    (
        OracleLang::Go,
        metric("graph.impact_ref_precision.go", Direction::HigherBetter),
    ),
];
const PATH_REF_PRECISION: [(OracleLang, MetricDef); 6] = [
    (
        OracleLang::Rust,
        metric(
            "graph.impact_path_ref_precision.rust",
            Direction::HigherBetter,
        ),
    ),
    (
        OracleLang::Python,
        metric(
            "graph.impact_path_ref_precision.python",
            Direction::HigherBetter,
        ),
    ),
    (
        OracleLang::TypeScript,
        metric(
            "graph.impact_path_ref_precision.typescript",
            Direction::HigherBetter,
        ),
    ),
    (
        OracleLang::Tsx,
        metric(
            "graph.impact_path_ref_precision.tsx",
            Direction::HigherBetter,
        ),
    ),
    (
        OracleLang::JavaScript,
        metric(
            "graph.impact_path_ref_precision.javascript",
            Direction::HigherBetter,
        ),
    ),
    (
        OracleLang::Go,
        metric(
            "graph.impact_path_ref_precision.go",
            Direction::HigherBetter,
        ),
    ),
];
const IMPACT_FILES: MetricDef = metric("cost.impact_files_parsed", Direction::LowerBetter);
const IMPACT_BYTES: MetricDef = metric("cost.impact_bytes_parsed", Direction::LowerBetter);
const IMPACT_PATH_FILES: MetricDef =
    metric("cost.impact_path_files_parsed", Direction::LowerBetter);
const IMPACT_PATH_BYTES: MetricDef =
    metric("cost.impact_path_bytes_parsed", Direction::LowerBetter);
const TRUE_PRECISION: MetricDef = metric("graph.true_precision", Direction::HigherBetter);
const ASSIGNED: MetricDef = metric("graph.assigned_share", Direction::HigherBetter);
const FILES: MetricDef = metric("cost.graph_files_parsed", Direction::LowerBetter);
const BYTES: MetricDef = metric("cost.graph_bytes_parsed", Direction::LowerBetter);

const CYCLES_RESOLVED: MetricDef = metric("graph.cycles_resolved_share", Direction::HigherBetter);
const CYCLES_FILES: MetricDef = metric("cost.cycles_files_parsed", Direction::LowerBetter);
const CYCLES_BYTES: MetricDef = metric("cost.cycles_bytes_parsed", Direction::LowerBetter);

pub(crate) fn metric_def(name: &str) -> Option<&'static MetricDef> {
    PRECISION
        .iter()
        .chain(REF_PRECISION.iter())
        .chain(PATH_REF_PRECISION.iter())
        .map(|(_, def)| def)
        .chain([
            &TRUE_PRECISION,
            &ASSIGNED,
            &FILES,
            &BYTES,
            &IMPACT_FILES,
            &IMPACT_BYTES,
            &IMPACT_PATH_FILES,
            &IMPACT_PATH_BYTES,
            &CYCLES_RESOLVED,
            &CYCLES_FILES,
            &CYCLES_BYTES,
        ])
        .find(|def| def.name == name)
}

#[derive(Default)]
struct ImpactSamples {
    refs: BTreeMap<OracleLang, Tally>,
    files: Vec<u64>,
    bytes: Vec<u64>,
}

impl ImpactSamples {
    fn add(&mut self, sample: &GraphSample, refs: &BTreeMap<OracleLang, Tally>) {
        for (&lang, &tally) in refs {
            self.refs.entry(lang).or_default().add(tally);
        }
        self.files.push(sample.files);
        self.bytes.push(sample.bytes);
    }

    fn emit(self, mode: ImpactMode, mut put: impl FnMut(MetricDef, Option<f64>)) {
        let (refs, files, bytes) = match mode {
            ImpactMode::Name => (REF_PRECISION, IMPACT_FILES, IMPACT_BYTES),
            ImpactMode::Path => (PATH_REF_PRECISION, IMPACT_PATH_FILES, IMPACT_PATH_BYTES),
        };
        for (lang, def) in refs {
            put(def, self.refs.get(&lang).and_then(|tally| tally.share()));
        }
        put(files, percentile(&self.files, 0.5));
        put(bytes, percentile(&self.bytes, 0.5));
    }
}

pub(crate) fn add_ratchets<'a>(
    out: &mut BTreeMap<String, f64>,
    samples: impl Iterator<Item = &'a GraphSample>,
) {
    let mut precision = BTreeMap::<OracleLang, Tally>::new();
    let mut truth = Tally::default();
    let mut assigned = Tally::default();
    let mut files = Vec::new();
    let mut bytes = Vec::new();
    let mut impact_name = ImpactSamples::default();
    let mut impact_path = ImpactSamples::default();
    let mut cycle_files = Vec::new();
    let mut cycle_bytes = Vec::new();
    // A u128 holds the sum of u64 counters over any addressable sample set.
    let mut resolved = 0u128;
    let mut specifiers = 0u128;
    for sample in samples {
        match &sample.precision {
            GraphPrecision::Callers {
                edge,
                truth: t,
                assigned: a,
            } => {
                for (&lang, &tally) in edge {
                    precision.entry(lang).or_default().add(tally);
                }
                truth.add(*t);
                assigned.add(*a);
            }
            GraphPrecision::Path => {}
            GraphPrecision::Cycles(tally) => {
                resolved += u128::from(tally.good);
                specifiers += u128::from(tally.all);
                cycle_files.push(sample.files);
                cycle_bytes.push(sample.bytes);
                continue;
            }
            GraphPrecision::Impact { mode, refs } => {
                match mode {
                    ImpactMode::Name => &mut impact_name,
                    ImpactMode::Path => &mut impact_path,
                }
                .add(sample, refs);
                continue;
            }
        }
        files.push(sample.files);
        bytes.push(sample.bytes);
    }
    let mut put = |def: MetricDef, value: Option<f64>| {
        if let Some(value) = value {
            out.insert(def.name.into(), round4(value));
        }
    };
    for (lang, def) in PRECISION {
        put(def, precision.get(&lang).and_then(|tally| tally.share()));
    }
    impact_name.emit(ImpactMode::Name, &mut put);
    impact_path.emit(ImpactMode::Path, &mut put);
    put(
        CYCLES_RESOLVED,
        (specifiers != 0).then(|| resolved as f64 / specifiers as f64),
    );
    put(CYCLES_FILES, percentile(&cycle_files, 0.5));
    put(CYCLES_BYTES, percentile(&cycle_bytes, 0.5));
    put(TRUE_PRECISION, truth.share());
    put(ASSIGNED, assigned.share());
    put(FILES, percentile(&files, 0.5));
    put(BYTES, percentile(&bytes, 0.5));
}

fn measure_impact(
    page: &ImpactPage,
    text: &TextUniverse,
) -> anyhow::Result<BTreeMap<OracleLang, Tally>> {
    let refs = || {
        page.layers
            .edges
            .iter()
            .filter(|edge| edge.role == ImpactRole::Ref)
    };
    let roles = pinned_roles(
        text,
        refs()
            .filter(|edge| !edge.path_lossy)
            .map(|edge| edge.key.impact_coord()),
    )?;
    let mut precision: BTreeMap<OracleLang, Tally> = BTreeMap::new();
    for edge in refs() {
        let (_, path, line, column, name) = edge.key.impact_coord();
        let LangClass::Oracle(lang) = classify(path) else {
            continue;
        };
        let confirmed = !edge.path_lossy
            && edge.key.family == Family::from(lang)
            && roles.get(path).is_some_and(|(_, rows)| {
                rows.iter().any(|row| {
                    matches_role_site(row, line, column, name, ImpactRole::Ref)
                        && match (&edge.holder, &row.holder) {
                            (None, None) => true,
                            (Some(got), Some(want)) => {
                                got.name == want.name && got.first_line == want.first_line
                            }
                            _ => false,
                        }
                })
            });
        precision.entry(lang).or_default().record(confirmed);
    }
    Ok(precision)
}
