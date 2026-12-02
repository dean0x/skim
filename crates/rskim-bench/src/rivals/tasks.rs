//! Load the frozen task definitions. Verify them before any arm runs.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use rskim_oracle::roles::{RoleSites, role_sites};
use serde::Deserialize;

use crate::scoreboard::corpus::CorpusSpec;
use crate::scoreboard::golden::{
    CallDef, ClashCall, ClashSplit, DefSite, GoldenFile, LoadedGolden, LookupDef, RefSite, SiteRole,
};
use crate::scoreboard::golden_gen::{oracle_language, order_key};
use crate::scoreboard::oracle::{LineQuery, line_truth};
use crate::scoreboard::universe::TextUniverse;

const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_TASKS: usize = 128;
const MAX_TRUTH_SITES: usize = 2048;
const MAX_QUERY_BYTES: usize = 128;
const MAX_PATH_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    Seen,
    HeldOut,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NearMiss {
    CommentOrDoc,
    OneLetterVariant,
    OtherCorpus,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Holder {
    Module(Module),
    Span(HolderSpan),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Module {
    Module,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HolderSpan {
    pub name: String,
    pub line: u32,
    pub first_line: u32,
    pub end_line: u32,
}

type SiteKey = (String, u32);
type SiteSet = BTreeSet<SiteKey>;

#[derive(Debug)]
pub enum Truth<'g> {
    Lookup {
        def: Cow<'g, LookupDef>,
        sites: Option<SiteSet>,
    },
    Multi {
        sites: Cow<'g, [RefSite]>,
    },
    Clash {
        defs: Cow<'g, [DefSite]>,
        calls: Cow<'g, [ClashCall]>,
        split: ClashSplit,
        sites: Option<SiteSet>,
    },
    NoAnswer(NearMiss),
}

/// One row in the common count table. Values are (seen, held-out).
#[derive(Debug, PartialEq, Eq)]
pub struct TaskCounts {
    pub corpus: &'static str,
    pub lookup: (usize, usize),
    pub multi: (usize, usize),
    pub clash: (usize, usize),
    pub noanswer: (usize, usize),
}

/// Expected per-corpus counts. Update this table in the same commit as a freeze.
pub const TASK_COUNTS: &[TaskCounts] = &[
    TaskCounts {
        corpus: "skim",
        lookup: (10, 3),
        multi: (3, 2),
        clash: (1, 1),
        noanswer: (4, 1),
    },
    TaskCounts {
        corpus: "ripgrep",
        lookup: (10, 3),
        multi: (3, 2),
        clash: (1, 1),
        noanswer: (4, 1),
    },
    TaskCounts {
        corpus: "flask",
        lookup: (10, 3),
        multi: (3, 2),
        clash: (1, 1),
        noanswer: (4, 1),
    },
    TaskCounts {
        corpus: "zod",
        lookup: (10, 0),
        multi: (3, 0),
        clash: (1, 0),
        noanswer: (0, 0),
    },
];

#[derive(Debug)]
pub struct Task<'g> {
    golden_id: Option<&'g str>,
    query: Cow<'g, str>,
    truth: Truth<'g>,
    split: Split,
    holders: BTreeMap<SiteKey, Holder>,
}

impl<'g> Task<'g> {
    fn new(golden_id: Option<&'g str>, query: impl Into<Cow<'g, str>>, truth: Truth<'g>) -> Self {
        let split = if golden_id.is_some() || matches!(truth, Truth::NoAnswer(_)) {
            Split::Seen
        } else {
            Split::HeldOut
        };
        Self {
            golden_id,
            query: query.into(),
            truth,
            split,
            holders: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn id(&self) -> &str {
        self.golden_id.unwrap_or(&self.query)
    }

    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    #[must_use]
    pub fn truth(&self) -> &Truth<'g> {
        &self.truth
    }

    #[must_use]
    pub fn split(&self) -> Split {
        self.split
    }

    #[must_use]
    pub fn holders(&self) -> &BTreeMap<SiteKey, Holder> {
        &self.holders
    }

    fn calls(&self) -> SiteSet {
        match &self.truth {
            Truth::Multi { sites } => sites
                .iter()
                .filter(|s| s.role == SiteRole::Call)
                .map(|s| (s.path.clone(), s.line))
                .collect(),
            Truth::Clash { calls, .. } => calls.iter().map(|s| (s.path.clone(), s.line)).collect(),
            _ => SiteSet::new(),
        }
    }
}

#[derive(Debug)]
pub struct TaskFile<'g> {
    tasks: Vec<Task<'g>>,
}

impl<'g> TaskFile<'g> {
    /// Load one task file and borrow the seen truth from `load_golden`'s result.
    ///
    /// # Errors
    /// Refuses invalid input, pin drift, invalid truth shape or holder keys.
    pub fn load(path: &Path, spec: &CorpusSpec, golden: &'g LoadedGolden) -> Result<Self> {
        let raw = read_task_file(path)
            .with_context(|| format!("reading task file {}", path.display()))?;
        let file: RawFile = toml::from_str(&raw).context("invalid task TOML")?;
        ensure!(file.corpus == spec.name, "task corpus differs from pin");
        ensure!(file.commit == spec.commit, "task commit differs from pin");
        ensure!(
            golden.file.corpus == spec.name && golden.file.commit == spec.commit,
            "golden header differs from pin"
        );
        resolve(file, &golden.file).with_context(|| format!("{} task file", spec.name))
    }

    #[must_use]
    pub fn tasks(&self) -> &[Task<'g>] {
        &self.tasks
    }

    /// Compare this file with the common count table.
    ///
    /// # Errors
    /// Returns an error if the corpus has no row or any class count differs.
    pub fn check_counts(&self, corpus: &str) -> Result<()> {
        let row = TASK_COUNTS
            .iter()
            .find(|row| row.corpus == corpus)
            .context("no task count row for corpus")?;
        let mut counts = [(0, 0); 4];
        for task in &self.tasks {
            let count = match task.truth {
                Truth::Lookup { .. } => &mut counts[0],
                Truth::Multi { .. } => &mut counts[1],
                Truth::Clash { .. } => &mut counts[2],
                Truth::NoAnswer(_) => &mut counts[3],
            };
            match task.split {
                Split::Seen => count.0 += 1,
                Split::HeldOut => count.1 += 1,
            }
        }
        ensure!(
            counts == [row.lookup, row.multi, row.clash, row.noanswer],
            "task counts differ for {corpus}: {counts:?}"
        );
        Ok(())
    }

    /// Check frozen truth against the text universe of a verified pinned clone.
    ///
    /// # Errors
    /// Returns the task ID and the reason if any truth or holder check fails.
    pub fn verify(&self, universe: &TextUniverse) -> Result<()> {
        for task in &self.tasks {
            verify(task, universe).with_context(|| format!("task {:?}", task.id()))?;
        }
        Ok(())
    }
}

fn read_task_file(path: &Path) -> Result<String> {
    #[cfg(unix)]
    let file = super::tools::open_regular(path, MAX_FILE_BYTES)
        .context("task file exceeds size cap or is not a regular file")?;
    #[cfg(not(unix))]
    let file = {
        let metadata = path.symlink_metadata()?;
        ensure!(metadata.is_file(), "expected regular task file");
        ensure!(
            metadata.len() <= MAX_FILE_BYTES,
            "task file exceeds size cap"
        );
        std::fs::File::open(path)?
    };
    let mut raw = String::new();
    file.take(MAX_FILE_BYTES + 1).read_to_string(&mut raw)?;
    ensure!(
        raw.len() as u64 <= MAX_FILE_BYTES,
        "task file exceeds size cap"
    );
    Ok(raw)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    corpus: String,
    commit: String,
    #[serde(default)]
    lookup: Vec<Entry<NewLookup>>,
    #[serde(default)]
    multi: Vec<Entry<NewMulti>>,
    #[serde(default)]
    clash: Vec<Entry<NewClash>>,
    #[serde(default)]
    noanswer: Vec<NewNoAnswer>,
    #[serde(default)]
    holder: Vec<RawHolder>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Entry<T> {
    Seen(Seen),
    New(T),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    from: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewLookup {
    query: String,
    def: LookupDef,
    sites: Vec<DefSite>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewMulti {
    query: String,
    sites: Vec<RefSite>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewClash {
    query: String,
    defs: Vec<DefSite>,
    calls: Vec<ClashCall>,
    split: ClashSplit,
    sites: Vec<DefSite>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewNoAnswer {
    query: String,
    kind: NearMiss,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawHolder {
    task: String,
    path: String,
    line: u32,
    value: Holder,
}

fn resolve<'g>(file: RawFile, golden: &'g GoldenFile) -> Result<TaskFile<'g>> {
    let count = file.lookup.len() + file.multi.len() + file.clash.len() + file.noanswer.len();
    ensure!(count <= MAX_TASKS, "task count exceeds cap");
    ensure!(
        file.holder.len() <= MAX_TRUTH_SITES,
        "holder count exceeds cap"
    );
    let mut tasks = Vec::with_capacity(count);
    for entry in file.lookup {
        tasks.push(match entry {
            Entry::Seen(s) => {
                let e = golden
                    .lookups
                    .iter()
                    .find(|e| e.id == s.from)
                    .context("unknown lookup golden id")?;
                Task::new(
                    Some(&e.id),
                    e.query.as_str(),
                    Truth::Lookup {
                        def: Cow::Borrowed(&e.def),
                        sites: None,
                    },
                )
            }
            Entry::New(e) => Task::new(
                None,
                e.query,
                Truth::Lookup {
                    def: Cow::Owned(e.def),
                    sites: Some(def_sites(&e.sites)?),
                },
            ),
        });
    }
    for entry in file.multi {
        tasks.push(match entry {
            Entry::Seen(s) => {
                let e = golden
                    .refs
                    .iter()
                    .find(|e| e.id == s.from)
                    .context("unknown multi golden id")?;
                Task::new(
                    Some(&e.id),
                    e.query.as_str(),
                    Truth::Multi {
                        sites: Cow::Borrowed(&e.sites),
                    },
                )
            }
            Entry::New(e) => Task::new(
                None,
                e.query,
                Truth::Multi {
                    sites: Cow::Owned(e.sites),
                },
            ),
        });
    }
    for entry in file.clash {
        tasks.push(match entry {
            Entry::Seen(s) => {
                let e = golden
                    .clashes
                    .iter()
                    .find(|e| e.id == s.from)
                    .context("unknown clash golden id")?;
                Task::new(
                    Some(&e.id),
                    e.query.as_str(),
                    Truth::Clash {
                        defs: Cow::Borrowed(&e.defs),
                        calls: Cow::Borrowed(&e.calls),
                        split: e.split,
                        sites: None,
                    },
                )
            }
            Entry::New(e) => Task::new(
                None,
                e.query,
                Truth::Clash {
                    defs: Cow::Owned(e.defs),
                    calls: Cow::Owned(e.calls),
                    split: e.split,
                    sites: Some(def_sites(&e.sites)?),
                },
            ),
        });
    }
    tasks.extend(
        file.noanswer
            .into_iter()
            .map(|e| Task::new(None, e.query, Truth::NoAnswer(e.kind))),
    );
    let mut ids = BTreeSet::new();
    for task in &tasks {
        check_task(task, golden).with_context(|| format!("task {:?}", task.id()))?;
        ensure!(ids.insert(task.id()), "duplicate task id {:?}", task.id());
    }
    if let Some(task) = tasks
        .iter_mut()
        .filter(|t| matches!(t.truth, Truth::NoAnswer(_)))
        .min_by_key(|t| order_key(&file.corpus, t.id()))
    {
        task.split = Split::HeldOut;
    }
    attach_holders(&mut tasks, file.holder)?;
    Ok(TaskFile { tasks })
}

fn check_task(task: &Task<'_>, golden: &GoldenFile) -> Result<()> {
    ensure!(identifier(task.query()), "invalid task query");
    if task.golden_id.is_none() {
        ensure!(
            !golden_names(golden).any(|name| name == task.id()),
            "new task name occurs in golden data"
        );
    }
    match &task.truth {
        Truth::Lookup { def, .. } => span_key(&def.path, def.first_line, def.line, def.end_line),
        Truth::Multi { sites } => {
            ensure!(!sites.is_empty(), "empty multi truth");
            site_set(sites.iter().map(|s| (s.path.as_str(), s.line)))?;
            Ok(())
        }
        Truth::Clash {
            defs, calls, split, ..
        } => {
            ensure!(
                defs.len() >= 2 && !calls.is_empty(),
                "clash needs at least two definitions and one call"
            );
            def_sites(defs)?;
            site_set(calls.iter().map(|s| (s.path.as_str(), s.line)))?;
            ensure!(
                calls.iter().all(|call| match (split, call.def) {
                    (ClashSplit::Exact, CallDef::Index(i)) => i < defs.len(),
                    (ClashSplit::None, CallDef::Unassigned(_)) => true,
                    _ => false,
                }),
                "invalid clash assignment for split"
            );
            Ok(())
        }
        Truth::NoAnswer(_) => Ok(()),
    }
}

fn golden_names(golden: &GoldenFile) -> impl Iterator<Item = &str> {
    let queries = golden
        .idents
        .iter()
        .map(|e| e.query.as_str())
        .chain(golden.lookups.iter().map(|e| e.query.as_str()))
        .chain(golden.refs.iter().map(|e| e.query.as_str()))
        .chain(golden.clashes.iter().map(|e| e.query.as_str()))
        .chain(golden.concepts.iter().map(|e| e.query.as_str()))
        .chain(golden.lexicals.iter().map(|e| e.query.as_str()))
        .chain(golden.paginations.iter().map(|e| e.query.as_str()))
        .chain(golden.prefixes.iter().map(|e| e.query.as_str()))
        .chain(golden.stakes.iter().map(|e| e.query.as_str()));
    golden
        .ids()
        .map(|(id, _)| id)
        .chain(queries)
        .flat_map(|s| s.split(|c: char| !c.is_ascii_alphanumeric() && c != '_'))
}

pub(super) fn identifier(s: &str) -> bool {
    s.len() <= MAX_QUERY_BYTES
        && s.as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

// TypeScript holder names can contain `$`, as in `$ZodCheckIncludes`.
fn holder_name(s: &str) -> bool {
    s.len() <= MAX_QUERY_BYTES
        && s.as_bytes()
            .first()
            .is_some_and(|&b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'$'))
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
}

fn site_key(path: &str, line: u32) -> Result<()> {
    ensure!(
        path.len() <= MAX_PATH_BYTES
            && !path.starts_with('/')
            && !path.contains(['\\', ':'])
            && !path.chars().any(char::is_control)
            && path.split('/').all(|p| !matches!(p, "" | "." | "..")),
        "invalid relative path"
    );
    ensure!(line > 0, "site line must be positive");
    Ok(())
}

fn span_key(path: &str, first: u32, line: u32, last: u32) -> Result<()> {
    site_key(path, line)?;
    ensure!(
        first > 0 && first <= line && line <= last,
        "invalid span line range"
    );
    Ok(())
}

fn def_sites(sites: &[DefSite]) -> Result<SiteSet> {
    site_set(sites.iter().map(|s| (s.path.as_str(), s.line)))
}

fn site_set<'a>(sites: impl ExactSizeIterator<Item = (&'a str, u32)>) -> Result<SiteSet> {
    ensure!(sites.len() <= MAX_TRUTH_SITES, "truth size exceeds cap");
    let mut set = SiteSet::new();
    for (path, line) in sites {
        site_key(path, line)?;
        ensure!(set.insert((path.to_owned(), line)), "duplicate site");
    }
    Ok(set)
}

fn attach_holders(tasks: &mut [Task<'_>], holders: Vec<RawHolder>) -> Result<()> {
    for row in holders {
        site_key(&row.path, row.line)?;
        if let Holder::Span(span) = &row.value {
            span_key(&row.path, span.first_line, span.line, span.end_line)?;
            ensure!(holder_name(&span.name), "invalid holder name");
            ensure!(
                (span.first_line..=span.end_line).contains(&row.line),
                "holder span does not contain call"
            );
        }
        let task = tasks
            .iter_mut()
            .find(|t| t.id() == row.task)
            .context("orphan holder task")?;
        ensure!(
            task.holders
                .insert((row.path, row.line), row.value)
                .is_none(),
            "duplicate holder"
        );
    }
    for task in tasks.iter().filter(|t| !t.holders.is_empty()) {
        let calls = task.calls();
        let files: BTreeSet<_> = task.holders.keys().map(|(path, _)| path.as_str()).collect();
        ensure!(
            task.holders.keys().all(|k| calls.contains(k)),
            "orphan holder site"
        );
        ensure!(
            calls
                .iter()
                .filter(|(path, _)| files.contains(path.as_str()))
                .all(|k| task.holders.contains_key(k)),
            "missing holder for call in file with holder truth"
        );
    }
    Ok(())
}

fn verify(task: &Task<'_>, universe: &TextUniverse) -> Result<()> {
    let query = LineQuery::whole_word(task.query())?;
    match &task.truth {
        Truth::Lookup { def, sites } => {
            check_span(def, universe)?;
            let source = word_line(universe, &query, &def.path, def.line)?;
            if let Some(sites) = sites {
                whole_word_set(universe, &query, sites)?;
                ensure!(
                    roles(&def.path, source, task.query())?
                        .defs
                        .contains(&def.line),
                    "definition differs from oracle"
                );
            }
        }
        Truth::Multi { sites } => {
            let keys = sites.iter().map(|s| (s.path.clone(), s.line)).collect();
            whole_word_set(universe, &query, &keys)?;
            if task.golden_id.is_none() {
                check_multi_roles(sites, universe, task.query())?;
            }
        }
        Truth::Clash {
            defs, calls, sites, ..
        } => {
            if let Some(sites) = sites {
                whole_word_set(universe, &query, sites)?;
            }
            for (path, line, role) in defs
                .iter()
                .map(|s| (&s.path, s.line, SiteRole::Def))
                .chain(calls.iter().map(|s| (&s.path, s.line, SiteRole::Call)))
            {
                let source = word_line(universe, &query, path, line)?;
                if sites.is_some() {
                    check_role(&roles(path, source, task.query())?, line, role)?;
                }
            }
        }
        Truth::NoAnswer(kind) => check_empty(universe, &query, *kind)?,
    }
    for ((path, _), value) in &task.holders {
        // The freeze hand-checks the exact span and `module` against the pin.
        // The role oracle checks the name line, not the scope of a declaration.
        if let Holder::Span(span) = value {
            check_span(
                &LookupDef {
                    path: path.clone(),
                    line: span.line,
                    first_line: span.first_line,
                    end_line: span.end_line,
                },
                universe,
            )?;
            let source = source_at(universe, path)?;
            ensure!(
                roles(path, source, &span.name)?.defs.contains(&span.line),
                "holder name line is not a definition"
            );
        }
    }
    Ok(())
}

fn check_span(span: &LookupDef, universe: &TextUniverse) -> Result<()> {
    source_at(universe, &span.path)?;
    span.source(universe)?;
    Ok(())
}

fn source_at<'a>(universe: &'a TextUniverse, path: &str) -> Result<&'a str> {
    universe.text(path).context("path not in text universe")
}

fn word_line<'a>(
    universe: &'a TextUniverse,
    query: &LineQuery,
    path: &str,
    line: u32,
) -> Result<&'a str> {
    let source = source_at(universe, path)?;
    ensure!(
        source
            .split_terminator('\n')
            .nth((line - 1) as usize)
            .is_some_and(|s| query.matches_line(s)),
        "name line does not hold query"
    );
    Ok(source)
}

fn whole_word_set(universe: &TextUniverse, query: &LineQuery, frozen: &SiteSet) -> Result<()> {
    for (path, _) in frozen {
        source_at(universe, path)?;
    }
    ensure!(
        &line_truth(universe.files(), query) == frozen,
        "whole-word site set differs from oracle"
    );
    Ok(())
}

pub(super) fn roles(path: &str, source: &str, query: &str) -> Result<RoleSites> {
    let lang = oracle_language(path).context("path has no role-oracle language")?;
    role_sites(lang, source, query)
}

fn check_role(roles: &RoleSites, line: u32, role: SiteRole) -> Result<()> {
    let lines = match role {
        SiteRole::Def => &roles.defs,
        SiteRole::Call => &roles.calls,
        SiteRole::Import => &roles.imports,
        _ => return Ok(()),
    };
    ensure!(lines.contains(&line), "site role differs from oracle");
    Ok(())
}

fn check_multi_roles(sites: &[RefSite], universe: &TextUniverse, query: &str) -> Result<()> {
    let mut by_file = BTreeMap::new();
    for site in sites
        .iter()
        .filter(|s| matches!(s.role, SiteRole::Def | SiteRole::Call | SiteRole::Import))
    {
        let roles = match by_file.entry(site.path.as_str()) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                e.insert(roles(&site.path, source_at(universe, &site.path)?, query)?)
            }
        };
        check_role(roles, site.line, site.role)?;
    }
    Ok(())
}

fn check_empty(universe: &TextUniverse, query: &LineQuery, kind: NearMiss) -> Result<()> {
    let hits = line_truth(universe.files(), query);
    if kind != NearMiss::CommentOrDoc {
        ensure!(hits.is_empty(), "no-answer oracle is not empty");
        return Ok(());
    }
    // The selection includes comment and doc hits. Only code roles count here.
    let files: BTreeSet<_> = hits.iter().map(|(path, _)| path.as_str()).collect();
    for path in files {
        if let Some(lang) = oracle_language(path) {
            let roles = role_sites(lang, source_at(universe, path)?, query.raw())?;
            ensure!(
                roles.defs.is_empty() && roles.calls.is_empty() && roles.imports.is_empty(),
                "no-answer oracle is not empty"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
