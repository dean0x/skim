//! Stable reports from scored trials. Scope notes list corpus-relative paths.
//! Reports omit machine paths and raw command output.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fs,
    path::Path,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde::Serialize;

use super::{
    arms::{Arm, Class, Invocation, Language},
    parse::ArmError,
    score::{Assignments, AtCuts, HolderScore, Retrieval, Score, SiteScores, Sites},
    tasks::{Split, TASK_COUNTS, Task, TaskFile},
    tokens::{CRATE_VERSION, ENCODING},
    tools::{ToolPin, VerifiedSkim},
};
use crate::scoreboard::{corpus::CorpusSpec, fmt::round4};

pub const REPORT_JSON: &str = "rivals.json";
pub const REPORT_MD: &str = "rivals.md";
const SEEN: &str = "seen";
const HELD_OUT: &str = "held-out";
const NO_TRUTH: &str = "no holder truth";
const AMBIGUOUS: &str = "ambiguous top label";
const NA: &str = "NA";
const RIPGREP_LIMIT: &str = "The ripgrep corpus has a tracked link at HomebrewFormula. Paths through this link are outside the text universe.";

fn class_name(class: Class) -> &'static str {
    match class {
        Class::Lookup => "lookup",
        Class::Multi => "multi-location",
        Class::Clash => "clash",
        Class::NoAnswer => "no-answer",
    }
}

fn serialize_class<S: serde::Serializer>(class: &Class, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(class_name(*class))
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Case {
    split: &'static str,
    #[serde(serialize_with = "serialize_class")]
    class: Class,
    corpus: String,
    query: String,
}

impl Case {
    #[must_use]
    pub fn for_task(corpus: &CorpusSpec, task: &Task<'_>) -> Self {
        Self {
            split: match task.split() {
                Split::Seen => SEEN,
                Split::HeldOut => HELD_OUT,
            },
            class: Class::from(task.truth()),
            corpus: corpus.name.clone(),
            query: task.query().to_owned(),
        }
    }
}

#[derive(Serialize)]
struct Version {
    version_line: String,
    binary_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    archive_sha256: Option<String>,
}

impl Version {
    fn skim(version: &str, sha256: &str) -> Self {
        Self {
            version_line: version.to_owned(),
            binary_sha256: sha256.to_owned(),
            archive_sha256: None,
        }
    }
}

/// Record only fields from checked pins, task data, and verified tool copies.
#[derive(Default)]
pub struct Provenance {
    arms: BTreeMap<Arm, Version>,
    corpora: BTreeMap<String, String>,
    cases: BTreeSet<Case>,
}

impl Provenance {
    pub fn record_skim(&mut self, skim: &VerifiedSkim<'_>) {
        self.arms
            .insert(Arm::Skim, Version::skim(skim.version(), skim.sha256()));
    }

    /// Call after the matching private copy passes its pin checks.
    /// Return an error if the pin has no report arm.
    pub fn record_rival(&mut self, pin: &ToolPin) -> Result<()> {
        let arm = Arm::ALL
            .into_iter()
            .find(|arm| arm.name() == pin.arm().name())
            .context("rival pin has no report arm")?;
        self.arms.insert(
            arm,
            Version {
                version_line: pin.version_line().to_owned(),
                binary_sha256: pin.binary_hash().to_owned(),
                archive_sha256: Some(pin.archive_hash().to_owned()),
            },
        );
        Ok(())
    }

    /// Register the loaded task set, even when a local run omits arms.
    ///
    /// # Errors
    /// Returns an error if a corpus is unknown, repeated, or has an invalid pin or task count.
    pub fn record_corpus(&mut self, corpus: &CorpusSpec, tasks: &TaskFile<'_>) -> Result<()> {
        ensure!(
            TASK_COUNTS.iter().any(|row| row.corpus == corpus.name),
            "unknown report corpus"
        );
        ensure!(
            corpus.commit.len() == 40
                && corpus
                    .commit
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "invalid report corpus pin"
        );
        ensure!(
            !self.corpora.contains_key(&corpus.name),
            "duplicate report corpus"
        );
        tasks.check_counts(&corpus.name)?;
        self.corpora
            .insert(corpus.name.clone(), corpus.commit.clone());
        self.cases.extend(
            tasks
                .tasks()
                .iter()
                .map(|task| Case::for_task(corpus, task)),
        );
        Ok(())
    }
}

pub struct Trial {
    case: Case,
    arm: Arm,
    outcome: Result<(Score, usize), ArmError>,
    duration: Duration,
    rg_scope_check: Option<RgScopeCheck>,
}

#[derive(Serialize)]
pub(super) struct RgScopeCheck {
    pub(super) missing: usize,
    pub(super) extra: usize,
    #[serde(skip)]
    pub(super) excluded: Vec<(String, u32)>,
}

impl Trial {
    /// An error has no score. The integer on a scored row is the stderr token count.
    #[must_use]
    pub fn new(
        case: Case,
        arm: Arm,
        outcome: Result<(Score, usize), ArmError>,
        duration: Duration,
    ) -> Self {
        Self {
            case,
            arm,
            outcome,
            duration,
            rg_scope_check: None,
        }
    }

    pub(super) fn with_rg_scope(mut self, check: Option<RgScopeCheck>) -> Self {
        self.rg_scope_check = check;
        self
    }
}

#[derive(Serialize)]
struct ArmHeader {
    status: &'static str,
    #[serde(flatten)]
    version: Option<Version>,
    order: &'static str,
    notes: Vec<String>,
    arm_errors: usize,
}

#[derive(Serialize)]
struct Counter {
    encoding: &'static str,
    tiktoken_rs_version: &'static str,
}

const COUNTER: Counter = Counter {
    encoding: ENCODING,
    tiktoken_rs_version: CRATE_VERSION,
};

const UNITS: [(&str, &str); 4] = [
    (
        "lookup",
        "Located and delivered declarations. Full file and line scores use the name site for seen tasks and frozen sites for held-out tasks.",
    ),
    (
        "multi-location",
        "Lines against all whole-word sites and, separately, definitions, calls, and imports.",
    ),
    (
        "clash",
        "Definition and call lines for seen tasks; frozen whole-word lines for held-out tasks. Split coverage counts assigned frozen calls. Split errors count wrong or extra claims.",
    ),
    (
        "no-answer",
        "Correctly empty tasks. No recall, precision, or token cut applies.",
    ),
];

#[derive(Default, Serialize)]
struct Cell {
    #[serde(skip_serializing_if = "Option::is_none")]
    mean: Option<f64>,
    n: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'static str>,
}

impl Cell {
    fn label(&self) -> String {
        match (self.mean, self.note) {
            (Some(mean), Some(note)) => format!("{mean:.4} (n {}; {note})", self.n),
            (Some(mean), None) => format!("{mean:.4} (n {})", self.n),
            (None, Some(note)) => format!("{note} (n {})", self.n),
            (None, None) => format!("(n {})", self.n),
        }
    }
}

#[derive(Default)]
struct Sample {
    sum: f64,
    n: usize,
    note: Option<&'static str>,
}

impl Sample {
    fn cell(&self) -> Cell {
        if self.n == 0 {
            return Cell {
                note: self.note,
                ..Cell::default()
            };
        }
        Cell {
            mean: Some(round4(self.sum / self.n as f64)),
            n: self.n,
            note: (self.n < 3).then_some("low n"),
        }
    }
}

#[derive(Default)]
struct Pool {
    metrics: BTreeMap<String, Sample>,
    stderr: Sample,
    n: usize,
    ambiguous: usize,
}

#[derive(Serialize)]
struct Panel {
    n: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'static str>,
    metrics: BTreeMap<String, Cell>,
    ambiguous_top_label: usize,
    stderr_tokens_info: Cell,
}

impl Pool {
    fn panel(&self, note: Option<&'static str>) -> Panel {
        Panel {
            n: self.n,
            note,
            metrics: self
                .metrics
                .iter()
                .map(|(name, sample)| (name.clone(), sample.cell()))
                .collect(),
            ambiguous_top_label: self.ambiguous,
            stderr_tokens_info: self.stderr.cell(),
        }
    }

    fn add(&mut self, score: &Score, stderr: usize) {
        self.n += 1;
        self.stderr.sum += stderr as f64;
        self.stderr.n += 1;
        score_cells(self, score);
    }

    fn value(&mut self, name: impl Into<String>, value: f64) {
        let sample = self.metrics.entry(name.into()).or_default();
        sample.sum += value;
        sample.n += 1;
    }

    fn note(&mut self, name: &str, note: &'static str) {
        let sample = self.metrics.entry(name.to_owned()).or_default();
        // An ambiguous-only task still has frozen truth.
        if sample.note != Some(AMBIGUOUS) {
            sample.note = Some(note);
        }
    }
}

fn site_cells(pool: &mut Pool, prefix: &str, scores: &SiteScores) {
    for (name, value) in [
        ("file recall", scores.file_recall),
        ("file precision", scores.file_precision),
        ("line recall", scores.line_recall),
        ("line precision", scores.line_precision),
    ] {
        pool.value(format!("{prefix}{name}"), value);
    }
}

fn budget_cells(pool: &mut Pool, prefix: &str, scores: &Sites) {
    site_cells(pool, prefix, &scores.full);
    pool.value(
        format!("{prefix}line recall at 2000"),
        scores.recall.at_2000,
    );
    pool.value(
        format!("{prefix}line recall at 8000"),
        scores.recall.at_8000,
    );
}

fn declaration_cells(pool: &mut Pool, name: &str, scores: Option<&AtCuts<bool>>) {
    for (suffix, read) in [
        ("", (|s: &AtCuts<bool>| s.full) as fn(&AtCuts<bool>) -> bool),
        (" at 2000", |s| s.at_2000),
        (" at 8000", |s| s.at_8000),
    ] {
        let key = format!("{name}{suffix}");
        if let Some(scores) = scores {
            pool.value(key, f64::from(read(scores)));
        } else {
            pool.note(&key, NA);
        }
    }
}

fn score_cells(pool: &mut Pool, score: &Score) {
    match &score.retrieval {
        Retrieval::Lookup {
            sites,
            located,
            delivered,
        } => {
            site_cells(pool, "", sites);
            declaration_cells(pool, "located", Some(located));
            declaration_cells(pool, "delivered", delivered.as_ref());
        }
        Retrieval::Multi {
            all_sites,
            code_sites,
        } => {
            budget_cells(pool, "all sites ", all_sites);
            budget_cells(pool, "code sites ", code_sites);
        }
        Retrieval::Clash { sites, assignments } => {
            budget_cells(pool, "", sites);
            match assignments {
                Some(Assignments::Exact { coverage, errors }) => {
                    pool.value("split coverage", *coverage);
                    pool.value("split errors", *errors as f64);
                }
                Some(Assignments::None { correctly_unsplit }) => {
                    pool.value("correctly unsplit", f64::from(*correctly_unsplit))
                }
                None => pool.note("assignment", NA),
            }
        }
        Retrieval::NoAnswer { correctly_empty } => {
            pool.value("correctly empty", f64::from(*correctly_empty))
        }
    }
    match score.holder {
        HolderScore::Unavailable => pool.note("holder right", NA),
        HolderScore::NoTruth => pool.note("holder right", NO_TRUTH),
        HolderScore::Measured {
            right,
            n,
            ambiguous_top_label,
        } => {
            pool.ambiguous += ambiguous_top_label;
            if n == 0 {
                pool.note("holder right", AMBIGUOUS);
            } else {
                let sample = pool.metrics.entry("holder right".to_owned()).or_default();
                sample.sum += right as f64;
                sample.n += n;
            }
        }
    }
}

#[derive(Serialize)]
struct TaskRow {
    #[serde(flatten)]
    case: Case,
    arm: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    arm_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scores: Option<Panel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rg_scope_check: Option<RgScopeCheck>,
}

#[derive(Serialize)]
struct Latency {
    #[serde(flatten)]
    case: Case,
    arm: &'static str,
    milliseconds: f64,
}

type Tables = BTreeMap<&'static str, BTreeMap<&'static str, Panel>>;
type Pools = BTreeMap<(&'static str, Class, Arm), Pool>;

#[derive(Serialize)]
pub struct Report {
    schema: u8,
    counter: Counter,
    budget_units: BTreeMap<&'static str, &'static str>,
    arms: BTreeMap<&'static str, ArmHeader>,
    corpora: BTreeMap<String, String>,
    known_limits: BTreeMap<&'static str, &'static str>,
    templates: BTreeMap<String, String>,
    seen: Tables,
    held_out: Tables,
    rows: Vec<TaskRow>,
    latency_info: Vec<Latency>,
}

impl Report {
    /// Pool task scores over corpora, separately for each class and split.
    /// Holder means pool holder sites, not tasks. Error rows do not enter either mean.
    ///
    /// # Errors
    /// Refuses missing, duplicate, unregistered, or unsupported trials, or invalid templates.
    pub fn new(mut provenance: Provenance, trials: Vec<Trial>) -> Result<Self> {
        let ordered = order_trials(&provenance, trials)?;
        let mut pools = Pools::new();
        let mut rows = Vec::with_capacity(ordered.len());
        let mut latency_info = Vec::with_capacity(ordered.len());
        let mut errors = BTreeMap::<Arm, usize>::new();
        let mut rg_exclusions = Vec::new();
        for ((case, arm), (outcome, duration, rg_scope_check)) in ordered {
            if let Some(check) = &rg_scope_check {
                for (path, line) in &check.excluded {
                    rg_exclusions.push(format!(
                        "Excluded truth site: {} / {} / {path}:{line}",
                        case.corpus, case.query
                    ));
                }
            }
            latency_info.push(Latency {
                case: case.clone(),
                arm: arm.name(),
                milliseconds: round4(duration.as_secs_f64() * 1000.0),
            });
            let (arm_error, scores) = match outcome {
                Err(error) => {
                    *errors.entry(arm).or_default() += 1;
                    (Some(error.to_string()), None)
                }
                Ok((score, stderr)) => {
                    pools
                        .entry((case.split, case.class, arm))
                        .or_default()
                        .add(&score, stderr);
                    let mut panel = Pool::default();
                    panel.add(&score, stderr);
                    (None, Some(panel.panel(None)))
                }
            };
            rows.push(TaskRow {
                case,
                arm: arm.name(),
                arm_error,
                scores,
                rg_scope_check,
            });
        }
        let seen = tables(SEEN, &provenance, &pools);
        let held_out = tables(HELD_OUT, &provenance, &pools);
        let mut known_limits = BTreeMap::new();
        if provenance.corpora.contains_key("ripgrep") {
            known_limits.insert("ripgrep", RIPGREP_LIMIT);
        }
        if provenance.arms.contains_key(&Arm::Skim) {
            known_limits.insert("skim holder", super::arms::SKIM_HOLDER_LIMIT);
        }
        let arms = Arm::ALL
            .into_iter()
            .map(|arm| {
                let version = provenance.arms.remove(&arm);
                let mut notes: Vec<_> = arm.notes().iter().map(|s| (*s).to_owned()).collect();
                if arm == Arm::Rg && version.is_some() {
                    notes.push("The scope check uses git check-ignore --no-index. Native scores retain all truth sites.".into());
                    let n = rg_exclusions.len();
                    let noun = if n == 1 { "site" } else { "sites" };
                    notes.push(format!("Scope check excludes {n} truth {noun}."));
                    notes.append(&mut rg_exclusions);
                }
                (
                    arm.name(),
                    ArmHeader {
                        status: if version.is_some() { "run" } else { "not run" },
                        version,
                        order: arm.order(),
                        notes,
                        arm_errors: errors.get(&arm).copied().unwrap_or(0),
                    },
                )
            })
            .collect();
        Ok(Self {
            schema: 1,
            counter: COUNTER,
            budget_units: UNITS.into_iter().collect(),
            arms,
            corpora: provenance.corpora,
            known_limits,
            templates: templates()?,
            seen,
            held_out,
            rows,
            latency_info,
        })
    }

    /// # Errors
    /// Returns a JSON serialization error.
    #[must_use = "report serialization can fail"]
    pub fn to_json(&self) -> Result<String> {
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        Ok(text)
    }

    #[must_use]
    pub fn to_markdown(&self) -> String {
        render(self)
    }
}

type TrialOutcome = (
    Result<(Score, usize), ArmError>,
    Duration,
    Option<RgScopeCheck>,
);
type Trials = BTreeMap<(Case, Arm), TrialOutcome>;

fn order_trials(provenance: &Provenance, trials: Vec<Trial>) -> Result<Trials> {
    let mut ordered = BTreeMap::new();
    for Trial {
        case,
        arm,
        outcome,
        duration,
        rg_scope_check,
    } in trials
    {
        ensure!(
            provenance.arms.contains_key(&arm) && provenance.cases.contains(&case),
            "trial for unregistered arm or task"
        );
        ensure!(arm.supports(case.class), "trial for unsupported arm class");
        match ordered.entry((case, arm)) {
            Entry::Vacant(entry) => {
                entry.insert((outcome, duration, rg_scope_check));
            }
            Entry::Occupied(_) => anyhow::bail!("duplicate rival trial"),
        }
    }
    let expected: usize = provenance
        .arms
        .keys()
        .map(|arm| {
            provenance
                .cases
                .iter()
                .filter(|case| arm.supports(case.class))
                .count()
        })
        .sum();
    ensure!(ordered.len() == expected, "missing rival trial");
    Ok(ordered)
}

fn tables(split: &'static str, provenance: &Provenance, pools: &Pools) -> Tables {
    Class::ALL
        .into_iter()
        .map(|class| {
            let frozen = provenance
                .cases
                .iter()
                .any(|case| case.split == split && case.class == class);
            let rows = Arm::ALL
                .into_iter()
                .map(|arm| {
                    let key = (split, class, arm);
                    let panel = match pools.get(&key) {
                        Some(pool) => pool.panel(None),
                        None => {
                            let note = if !arm.supports(class) {
                                "not supported"
                            } else if !provenance.arms.contains_key(&arm) {
                                "not run"
                            } else if !frozen {
                                "none frozen"
                            } else {
                                "no scored tasks"
                            };
                            Pool::default().panel(Some(note))
                        }
                    };
                    (arm.name(), panel)
                })
                .collect();
            (class_name(class), rows)
        })
        .collect()
}

fn templates() -> Result<BTreeMap<String, String>> {
    let mut hashes = BTreeMap::new();
    for arm in Arm::ALL {
        for class in Class::ALL.into_iter().filter(|&class| arm.supports(class)) {
            for language in Language::ALL {
                let key = format!(
                    "{} / {} / {}",
                    arm.name(),
                    class_name(class),
                    language.name()
                );
                hashes.insert(
                    key,
                    Invocation::new(arm, class, language, "RIVALS_NAME")?.template_sha256(),
                );
            }
        }
    }
    Ok(hashes)
}

fn escape(input: &str) -> String {
    let mut text = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_control()
            || "&|`<>[]()\\*_~{}".contains(ch)
            || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            text.push_str(&format!("&#{};", u32::from(ch)));
        } else {
            text.push(ch);
        }
    }
    text
}

fn render(report: &Report) -> String {
    let mut md = format!(
        "# Search rivals report\n\nCounter: {} (tiktoken-rs {}).\n\n",
        ENCODING, CRATE_VERSION
    );
    md.push_str("Count each stdout line with its newline, then add the counts. Keep the longest prefix at each token budget. Stderr tokens are INFO only.\n\n");
    md.push_str("| Arm | Status | Version | Binary SHA-256 | Archive SHA-256 | Order | Arm errors |\n|---|---|---|---|---|---|---:|\n");
    for (arm, header) in &report.arms {
        let (version, binary, archive) =
            header.version.as_ref().map_or(("—", "—", "—"), |v| {
                (
                    v.version_line.as_str(),
                    v.binary_sha256.as_str(),
                    v.archive_sha256.as_deref().unwrap_or("—"),
                )
            });
        md.push_str(&format!(
            "| {arm} | {} | {} | {binary} | {archive} | {} | {} |\n",
            header.status,
            escape(version),
            escape(header.order),
            header.arm_errors
        ));
    }
    md.push_str("\n## Arm notes\n");
    for (arm, header) in &report.arms {
        for note in &header.notes {
            md.push_str(&format!("\n- {arm}: {}\n", escape(note)));
        }
    }
    if !report.known_limits.is_empty() {
        md.push_str("\n## Known limits\n\n");
        for note in report.known_limits.values() {
            md.push_str(&format!("- {}\n", escape(note)));
        }
    }
    md.push_str("\n## Corpus pins\n\n");
    for (name, pin) in &report.corpora {
        md.push_str(&format!("- {}: {pin}\n", escape(name)));
    }
    md.push_str("\n## Template hashes\n\n");
    for (name, hash) in &report.templates {
        md.push_str(&format!("- {}: {hash}\n", escape(name)));
    }
    for (heading, tables) in [("Seen", &report.seen), ("Held-out", &report.held_out)] {
        md.push_str(&format!("\n## {heading}\n"));
        for (class, arms) in tables {
            md.push_str(&format!("\n### {class}\n\n"));
            if let Some(units) = report.budget_units.get(class) {
                md.push_str(&format!("{units}\n\n"));
            }
            render_panels(&mut md, arms);
        }
    }
    md.push_str("\n## Arm errors\n\n");
    for row in &report.rows {
        if let Some(error) = &row.arm_error {
            md.push_str(&format!(
                "- {}: {}\n",
                case_label(&row.case, row.arm),
                escape(error)
            ));
        }
    }
    md.push_str("\n## Latency (INFO)\n\n");
    for row in &report.latency_info {
        md.push_str(&format!(
            "- {}: {:.4} ms\n",
            case_label(&row.case, row.arm),
            row.milliseconds
        ));
    }
    md
}

fn case_label(case: &Case, arm: &str) -> String {
    format!(
        "{} / {} / {} / {} / {arm}",
        case.split,
        class_name(case.class),
        escape(&case.corpus),
        escape(&case.query)
    )
}

fn render_panels(md: &mut String, arms: &BTreeMap<&str, Panel>) {
    let names: BTreeSet<_> = arms
        .values()
        .flat_map(|panel| panel.metrics.keys())
        .collect();
    md.push_str("| Arm | Scored tasks | Ambiguous top label | Stderr tokens (INFO) |");
    for name in &names {
        md.push_str(&format!(" {name} |"));
    }
    md.push_str("\n|---|---|---:|---|");
    for _ in &names {
        md.push_str("---|");
    }
    md.push('\n');
    for (arm, panel) in arms {
        let n = if let Some(note) = panel.note {
            format!("{note} (n {})", panel.n)
        } else if panel.n < 3 {
            format!("n {} (low n)", panel.n)
        } else {
            format!("n {}", panel.n)
        };
        md.push_str(&format!(
            "| {arm} | {n} | {} | {} |",
            panel.ambiguous_top_label,
            panel.stderr_tokens_info.label()
        ));
        for name in &names {
            let label = panel
                .metrics
                .get(*name)
                .map_or_else(|| "—".to_owned(), Cell::label);
            md.push_str(&format!(" {label} |"));
        }
        md.push('\n');
    }
}

/// Remove only previous report files before a run. A missing file is fine.
///
/// # Errors
/// Returns an error if a previous report cannot be removed.
pub fn clear_outputs(out_dir: &Path) -> Result<()> {
    for name in [REPORT_JSON, REPORT_MD] {
        match fs::remove_file(out_dir.join(name)) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e).with_context(|| format!("remove previous {name}")),
        }
    }
    Ok(())
}

/// # Errors
/// Returns an error if the report cannot be rendered or saved.
pub fn write_outputs(report: &Report, out_dir: &Path) -> Result<()> {
    use std::io::Write;

    fs::create_dir_all(out_dir).context("create report directory")?;
    let mut json = tempfile::NamedTempFile::new_in(out_dir)?;
    let mut md = tempfile::NamedTempFile::new_in(out_dir)?;
    json.write_all(report.to_json()?.as_bytes())?;
    md.write_all(report.to_markdown().as_bytes())?;
    json.persist_noclobber(out_dir.join(REPORT_JSON))
        .map_err(|err| err.error)
        .context("publish rivals.json")?;
    if let Err(err) = md.persist_noclobber(out_dir.join(REPORT_MD)) {
        fs::remove_file(out_dir.join(REPORT_JSON)).context("remove incomplete rivals.json")?;
        return Err(err.error).context("publish rivals.md");
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#[path = "report_tests.rs"]
mod tests;
