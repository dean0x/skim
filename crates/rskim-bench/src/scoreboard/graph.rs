//! Score frozen graph answers without a dependency on skim's graph or search code.

use std::collections::{BTreeMap, btree_map::Entry};
use std::sync::LazyLock;

use anyhow::Context;
use rskim_oracle::roles::{CallSite, call_sites};
use rskim_oracle::structural::{LangClass, OracleLang, classify};
use serde::{Deserialize, Deserializer};

use super::fmt::round4;
use super::metrics::{Direction, MetricDef, Tolerance, percentile};
use super::types::{CheckId, CheckOutcome, EntryKind};
use super::universe::{LEFT_OUT_REASONS, TextUniverse};

/// A hand-frozen answer at the corpus pin. An empty answer is an explicit
/// empty `edges` or `chains` array, not a missing answer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GraphEntry {
    pub id: String,
    pub query: String,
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
}

impl GraphEntry {
    pub fn op(&self) -> GraphOp {
        match self.answer {
            GraphAnswer::Callers { .. } => GraphOp::Callers,
            GraphAnswer::Path { .. } => GraphOp::Path,
        }
    }

    pub(crate) fn kind(&self) -> EntryKind {
        match self.op() {
            GraphOp::Callers => EntryKind::Graph,
            GraphOp::Path => EntryKind::GraphPath,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphOp {
    Callers,
    Path,
}

impl GraphOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Callers => "callers",
            Self::Path => "path",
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
struct CallersQuery {
    name: String,
    depth: u32,
    limit: u32,
    offset: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct CallersPage {
    query: CallersQuery,
    edges: Vec<PageEdge>,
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
#[serde(tag = "op", rename_all = "snake_case")]
enum GraphPage {
    Callers(CallersPage),
    Path(PathPage),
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
                (GraphPage::Callers(_), GraphOp::Callers) | (GraphPage::Path(_), GraphOp::Path)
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

/// Reject table entries that would make the checks vacuous or ambiguous.
pub(crate) fn validate_entry(entry: &GraphEntry) -> anyhow::Result<()> {
    static NAME: LazyLock<Result<regex::Regex, regex::Error>> =
        LazyLock::new(|| regex::Regex::new(r"^[\p{XID_Start}_$][\p{XID_Continue}$]*$"));
    let name = NAME.as_ref().context("invalid graph identifier rule")?;
    let valid_name = |value: &str| value.len() <= 256 && name.is_match(value);
    anyhow::ensure!(
        valid_name(&entry.query),
        "graph query is not a bounded bare identifier"
    );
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
                    key.hop != 1 || key.callee == entry.query,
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
                valid_name(target) && *target != entry.query,
                "invalid graph path target"
            );
            validate_chains(chains, &entry.query, target, &valid_name)?;
            chains.is_empty()
        }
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
    }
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
    fn new(edges: &'a [FrozenEdge], page: &'a CallersPage) -> Self {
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

    fn kind_right(&self, page: &CallersPage) -> CheckOutcome {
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
            CheckId::GraphAccounted => accounted(entry, *depth, envelope, page, text),
            CheckId::GraphExit => outcome(observed.exit_code == entry.exit, || {
                format!("graph exit {}, expected {}", observed.exit_code, entry.exit)
            }),
            _ => anyhow::bail!("not a graph callers check: {check}"),
        }),
        (GraphAnswer::Path { target, chains }, GraphPage::Path(page))
            if check == CheckId::GraphPathValid =>
        {
            Ok(path_valid(entry, target, chains, observed, page, text))
        }
        _ => anyhow::bail!("graph check {check} does not match the entry and page"),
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
    if page.query.from != entry.query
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

fn accounted(
    entry: &GraphEntry,
    depth: u32,
    envelope: &GraphEnvelope,
    page: &CallersPage,
    text: &TextUniverse,
) -> CheckOutcome {
    if envelope.complete != entry.complete {
        return CheckOutcome::fail(format!(
            "graph complete {}, expected {}",
            envelope.complete, entry.complete
        ));
    }
    if page.query.name != entry.query
        || page.query.depth != depth
        || page.query.offset != 0
        || page.query.limit != super::runner::FULL_LIST_LIMIT
    {
        return CheckOutcome::fail("graph page does not describe the planned query");
    }
    if !hops_accounted(page) {
        return CheckOutcome::fail("graph hop counts do not account for the edge rows");
    }
    let parse = &envelope.parse;
    if sum(parse.unparsed.values().copied().chain([parse.files])) != Some(parse.admitted) {
        return CheckOutcome::fail("graph parsed plus unparsed does not equal admitted");
    }
    let candidates = sum(text.left_out().values().copied().chain([text.len() as u64]));
    let reported = sum(page
        .left_out
        .values()
        .copied()
        .chain([parse.admitted, parse.not_code]));
    outcome(
        candidates.is_some()
            && candidates == reported
            && LEFT_OUT_REASONS
                .iter()
                .all(|r| page.left_out.contains_key(*r))
            && page.left_out.len() == LEFT_OUT_REASONS.len(),
        || "graph admitted, not-code and left-out counts do not account for the corpus".into(),
    )
}

fn hops_accounted(page: &CallersPage) -> bool {
    let mut listed = BTreeMap::<u32, u64>::new();
    let mut keys = BTreeMap::new();
    for edge in &page.edges {
        if keys.insert(&edge.key, ()).is_some() {
            return false;
        }
        *listed.entry(edge.key.hop).or_default() += 1;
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
    edge_precision: BTreeMap<OracleLang, Tally>,
    true_precision: Tally,
    assigned: Tally,
    files: u64,
    bytes: u64,
}

pub(crate) fn measure(
    entry: &GraphEntry,
    observed: &GraphObservation,
    text: &TextUniverse,
) -> anyhow::Result<GraphSample> {
    let envelope = &observed.page;
    let mut sample = GraphSample {
        edge_precision: BTreeMap::new(),
        true_precision: Tally::default(),
        assigned: Tally::default(),
        files: envelope.parse.files,
        bytes: envelope.parse.bytes,
    };
    // Path reports one selected chain, not a page of callers. Only its
    // parse costs belong in the shared graph ratchets.
    let (GraphAnswer::Callers { edges, .. }, GraphPage::Callers(page)) =
        (&entry.answer, &envelope.page)
    else {
        return Ok(sample);
    };
    let oracle = GraphOracle::new(edges, page);
    let mut calls = BTreeMap::new();
    for edge in &page.edges {
        sample.true_precision.record(
            !edge.path_lossy
                && oracle
                    .frozen
                    .get(&edge.key)
                    .is_some_and(|want| edge.holder_matches(want)),
        );
        sample.assigned.record(edge.kind == Kind::Assigned);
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
        sample
            .edge_precision
            .entry(lang)
            .or_default()
            .record(confirmed);
    }
    Ok(sample)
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
const TRUE_PRECISION: MetricDef = metric("graph.true_precision", Direction::HigherBetter);
const ASSIGNED: MetricDef = metric("graph.assigned_share", Direction::HigherBetter);
const FILES: MetricDef = metric("cost.graph_files_parsed", Direction::LowerBetter);
const BYTES: MetricDef = metric("cost.graph_bytes_parsed", Direction::LowerBetter);

pub(crate) fn metric_def(name: &str) -> Option<&'static MetricDef> {
    PRECISION
        .iter()
        .map(|(_, def)| def)
        .chain([&TRUE_PRECISION, &ASSIGNED, &FILES, &BYTES])
        .find(|def| def.name == name)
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
    for sample in samples {
        for (&lang, &tally) in &sample.edge_precision {
            precision.entry(lang).or_default().add(tally);
        }
        truth.add(sample.true_precision);
        assigned.add(sample.assigned);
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
    put(TRUE_PRECISION, truth.share());
    put(ASSIGNED, assigned.share());
    put(FILES, percentile(&files, 0.5));
    put(BYTES, percentile(&bytes, 0.5));
}
