//! Canonical output types for structured command results (#42)
//!
//! Provides strongly-typed output representations for test results, git operations,
//! and build results. Each type carries a pre-rendered `String` field computed in
//! constructors, with `Display` implementations that are compact on success and
//! verbose on failure.

use super::escape_text;
use serde::{Deserialize, Serialize};
use std::fmt;

/// A summary of a run that can say whether the run failed.
pub(crate) trait ReportsFailure {
    /// Whether the summary shows at least one failure.
    fn reports_failure(&self) -> bool;

    /// Whether the summary reads as a failed run. A linter and a package tool can
    /// show findings of a run that passed.
    fn reads_as_failed_run(&self) -> bool {
        false
    }

    /// Whether the parser proved that it knows each line (or field) of stdout that
    /// the view leaves out, and that none of them tells a thing that the reader can
    /// act on. The default is `false`: then the run gives the text of the tool.
    fn is_complete(&self) -> bool;

    /// Set [`ReportsFailure::is_complete`]. The proof is positive evidence, for
    /// example that the parser knows each line or each field of the report. A
    /// search for bad words is no proof.
    #[must_use]
    fn complete_if(self, proof: bool) -> Self;

    /// Whether the parser read the stderr of the run and knows each line of it,
    /// with the same proof as [`ReportsFailure::is_complete`]. The default is
    /// `false`: then the stderr shows next to the view.
    fn knows_stderr(&self) -> bool {
        false
    }
}

/// What the shared runner asks about a view before it serves it.
///
/// Each [`ReportsFailure`] summary answers with its proof. A type with no proof
/// of its own says below who checks its views.
pub(crate) trait RunView {
    /// Whether this view can go out in place of the stdout of the tool.
    ///
    /// A run that passed needs a proven view that does not read as a failed run. A
    /// failed run needs a proven view that also shows a failure.
    fn may_replace_raw(&self, failed: bool) -> bool;

    /// Whether a view of a passed run goes out without the stderr of the tool.
    fn stands_for_stderr(&self) -> bool;
}

impl<T: ReportsFailure> RunView for T {
    fn may_replace_raw(&self, failed: bool) -> bool {
        if failed {
            self.reports_failure() && self.is_complete()
        } else {
            self.is_complete() && !self.reads_as_failed_run()
        }
    }

    fn stands_for_stderr(&self) -> bool {
        self.knows_stderr()
    }
}

/// A file handler decides alone: it returns `RawPassthrough` for the text of the
/// tool. The view of `env` masks credentials, so it never gives way to raw.
impl RunView for FileResult {
    fn may_replace_raw(&self, _failed: bool) -> bool {
        true
    }

    fn stands_for_stderr(&self) -> bool {
        false
    }
}

/// `npm run` gives text: it checks the typed result of its program first.
impl RunView for String {
    fn may_replace_raw(&self, _failed: bool) -> bool {
        true
    }

    fn stands_for_stderr(&self) -> bool {
        false
    }
}

// ============================================================================
// TestResult types
// ============================================================================

/// Outcome of a single test case
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) enum TestOutcome {
    Pass,
    Fail,
    Skip,
}

impl fmt::Display for TestOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TestOutcome::Pass => write!(f, "PASS"),
            TestOutcome::Fail => write!(f, "FAIL"),
            TestOutcome::Skip => write!(f, "SKIP"),
        }
    }
}

/// A single test entry with its outcome and optional detail
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TestEntry {
    pub(crate) name: String,
    pub(crate) outcome: TestOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) detail: Option<String>,
}

/// Aggregate test summary statistics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TestSummary {
    pub(crate) pass: usize,
    pub(crate) fail: usize,
    pub(crate) skip: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) duration_ms: Option<u64>,
}

impl fmt::Display for TestSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "pass: {} fail: {} skip: {}",
            self.pass, self.fail, self.skip
        )?;
        if let Some(ms) = self.duration_ms {
            write!(f, " {}ms", format_with_commas(ms))?;
        }
        Ok(())
    }
}

/// Complete test result with summary, entries, and pre-rendered display
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct TestResult {
    pub(crate) summary: TestSummary,
    pub(crate) entries: Vec<TestEntry>,
    /// Raw failure-context block appended to the rendered output (#317).
    ///
    /// Safety net for parsers whose structured tiers cannot attach per-test
    /// `detail` (e.g. stable-toolchain `cargo test` when the `---- name
    /// stdout ----` blocks fail to parse). Rendered under a
    /// `--- failure context ---` banner so the diagnostic is never dropped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) context: Option<String>,
    #[serde(default, skip_serializing)]
    rendered: String,
    /// See [`ReportsFailure::is_complete`]. A note for skim, not a part of `--json`.
    #[serde(skip)]
    complete: bool,
    /// Whether the summary holds each failure text of the JSON reports, so the
    /// reports tell nothing more. A note for skim, not a part of `--json`.
    #[serde(skip)]
    pub(crate) replaces_reports: bool,
}

impl TestResult {
    /// Create a new TestResult with pre-computed rendered output
    pub(crate) fn new(summary: TestSummary, entries: Vec<TestEntry>) -> Self {
        Self::with_context(summary, entries, None)
    }

    /// Create a TestResult carrying a raw failure-context block (#317).
    pub(crate) fn with_context(
        summary: TestSummary,
        entries: Vec<TestEntry>,
        context: Option<String>,
    ) -> Self {
        let rendered = Self::render(&summary, &entries, context.as_deref());
        Self {
            summary,
            entries,
            context,
            rendered,
            complete: false,
            replaces_reports: false,
        }
    }

    /// Show `lines` below the summary.
    pub(crate) fn with_lines(mut self, lines: &str) -> Self {
        if !lines.is_empty() {
            self.rendered = format!("{}\n{lines}", self.rendered);
        }
        self
    }

    /// Recompute rendered field if empty (e.g., after deserialization)
    pub(crate) fn ensure_rendered(&mut self) {
        if self.rendered.is_empty() {
            self.rendered = Self::render(&self.summary, &self.entries, self.context.as_deref());
        }
    }

    fn render(summary: &TestSummary, entries: &[TestEntry], context: Option<&str>) -> String {
        use std::fmt::Write;

        let mut output = format!("{summary}");

        if summary.fail > 0 {
            for entry in entries {
                if entry.outcome == TestOutcome::Fail {
                    let _ = write!(output, "\n FAIL: {}", entry.name);
                    if let Some(detail) = &entry.detail {
                        let _ = write!(output, "\n  {detail}");
                    }
                }
            }
        }

        if let Some(ctx) = context {
            let _ = write!(output, "\n\n--- failure context ---\n{ctx}");
        }

        output
    }
}

impl ReportsFailure for TestResult {
    fn reports_failure(&self) -> bool {
        self.summary.fail > 0
    }

    fn reads_as_failed_run(&self) -> bool {
        self.reports_failure()
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn complete_if(mut self, proof: bool) -> Self {
        self.complete = proof;
        self
    }
}

impl AsRef<str> for TestResult {
    fn as_ref(&self) -> &str {
        &self.rendered
    }
}

impl fmt::Display for TestResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.rendered)
    }
}

// ============================================================================
// GitResult
// ============================================================================

/// Result of a git operation
///
/// # AD-GIT-12 (2026-04-11) — parse_tier propagation through git handlers
///
/// Git handlers (log, status, fetch) each use a single parsing strategy
/// (unlike lint handlers which have Full/Degraded/Passthrough tiers). To make
/// the analytics DB consistent with the file/lint/infra command families, we
/// add a `parse_tier` field that each parser can tag with its tier name.
///
/// The field is skipped during serialization because it is a runtime annotation,
/// not part of the persistent JSON schema. Callers that do not set it default to
/// `None`, which is stored in the analytics DB as NULL (pre-existing behaviour).
///
/// # Relationship to `ParseResult::tier_name()` (parallel mechanism, not equivalent)
///
/// Non-git command families (lint, file, infra, pkg, test) convey their parse tier
/// via [`crate::output::ParseResult`] — specifically `ParseResult::tier_name()` —
/// which wraps the entire parsed value and is consumed by the generic
/// `finalize_output` / `record_analytics` paths.  Git handlers do not use
/// `ParseResult`; they call `finalize_git_output*` directly and carry the tier
/// annotation on `GitResult::parse_tier` instead.
///
/// These two mechanisms are parallel, not equivalent.
/// TECH_DEBT: Unifying them would require git handlers to wrap `GitResult` in
/// `ParseResult`, which would change the git analytics recording path. That
/// unification is tracked separately and not attempted in this batch.
///
/// # Call sites (files that call `.with_tier(...)`)
///
/// - `crates/rskim/src/cmd/git/log.rs`
/// - `crates/rskim/src/cmd/git/status.rs` (if present)
/// - `crates/rskim/src/cmd/git/fetch.rs`
/// - `crates/rskim/src/cmd/git/diff/mod.rs`
/// - `crates/rskim/src/cmd/git/show.rs`
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct GitResult {
    pub(crate) operation: String,
    pub(crate) summary: String,
    pub(crate) details: Vec<String>,
    #[serde(default, skip_serializing)]
    rendered: String,
    /// Parse tier label (e.g., `"full"`, `"degraded"`, `"passthrough"`).
    ///
    /// Skipped in JSON serialization — this is a runtime annotation for the
    /// analytics layer, not a schema field.
    #[serde(skip)]
    pub(crate) parse_tier: Option<&'static str>,
}

impl GitResult {
    /// Create a new GitResult with pre-computed rendered output.
    ///
    /// `parse_tier` defaults to `None`. Use [`GitResult::with_tier`] to set it.
    pub(crate) fn new(operation: String, summary: String, details: Vec<String>) -> Self {
        let rendered = Self::render(&operation, &summary, &details);
        Self {
            operation,
            summary,
            details,
            rendered,
            parse_tier: None,
        }
    }

    /// Set the parse tier and return `self` for builder-style chaining.
    ///
    /// ```ignore
    /// GitResult::new("log".to_string(), summary, lines).with_tier("full")
    /// ```
    pub(crate) fn with_tier(mut self, tier: &'static str) -> Self {
        self.parse_tier = Some(tier);
        self
    }

    /// Recompute rendered field if empty (e.g., after deserialization)
    pub(crate) fn ensure_rendered(&mut self) {
        if self.rendered.is_empty() {
            self.rendered = Self::render(&self.operation, &self.summary, &self.details);
        }
    }

    fn render(operation: &str, summary: &str, details: &[String]) -> String {
        use std::fmt::Write;

        let mut output = format!("{operation} {summary}");
        for detail in details {
            let _ = write!(output, "\n {detail}");
        }
        output
    }
}

impl AsRef<str> for GitResult {
    fn as_ref(&self) -> &str {
        &self.rendered
    }
}

impl fmt::Display for GitResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.rendered)
    }
}

// ============================================================================
// BuildResult
// ============================================================================

/// Result of a build operation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct BuildResult {
    pub(crate) success: bool,
    pub(crate) warnings: usize,
    pub(crate) errors: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) duration_ms: Option<u64>,
    pub(crate) error_messages: Vec<String>,
    /// Formatted per-warning diagnostics, rendered by the same function that
    /// renders `error_messages` (see `cmd::build::cargo::format_diagnostic`).
    ///
    /// `skip_serializing_if = "Vec::is_empty"` keeps the `--json` envelope
    /// byte-identical for every builder that does not populate it: the field is
    /// absent, not `[]`. `default` is the deserialisation counterpart, so an
    /// envelope written before this field existed still round-trips.
    ///
    /// **This is the ONLY channel warnings travel on.** `error_messages` carries
    /// errors and nothing else; it does not double as a warning channel, and a
    /// consumer reading it for a warning distribution gets an empty list.
    ///
    /// Read `warnings_rolled_up` before reading these strings: above
    /// `cmd::build::cargo::WARNING_DETAIL_MAX` they are by-lint-code COUNTS,
    /// not per-warning diagnostics.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) warning_messages: Vec<String>,
    /// `true` when `warning_messages` holds the by-lint-code ROLL-UP
    /// (`"dead_code: 51 occurrence(s)"`) instead of one diagnostic per warning.
    ///
    /// Every warning is still COUNTED — the buckets sum to `warnings` by
    /// construction — but the per-warning message text and `file:line`
    /// locations are not present. That is the actionable half, so the fact has
    /// to reach two readers: a `--json` consumer (via this field) and
    /// `cmd::build::run_parsed_command`, which names the dropped class in its
    /// ADR-011 class-1 marker. Set only through
    /// [`WarningChannel::RollUp`], so it cannot disagree with the content it
    /// describes.
    ///
    /// Skipped when `false` so the envelope stays byte-identical for every
    /// builder below the bound; `default` covers envelopes written before the
    /// field existed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub(crate) warnings_rolled_up: bool,
    /// How many of the `error_messages` are the whole text of the tool. A note for
    /// skim, not a part of `--json`.
    #[serde(skip)]
    pub(crate) errors_in_full: usize,
    #[serde(default, skip_serializing)]
    rendered: String,
    /// See [`ReportsFailure::is_complete`]. A note for skim, not a part of `--json`.
    #[serde(skip)]
    complete: bool,
}

/// `skip_serializing_if` predicate for a `bool` that defaults to `false`.
///
/// Serde hands the predicate a reference, so `std::ops::Not::not` (which takes
/// `bool` by value) does not fit the slot.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(b: &bool) -> bool {
    !*b
}

/// Which representation of a build's warnings a parser chose.
///
/// The variant IS the disclosure fact, so [`BuildResult`] cannot end up
/// claiming detail while holding a roll-up: there is no way to set
/// `warnings_rolled_up` except by picking a variant, and each variant carries
/// its own strings. That is the point — the previous shape passed the messages
/// and the fact as two independent values, which is a state pair that can
/// disagree.
///
/// It also removes the transposition hazard the old six-argument constructor
/// had: `error_messages` and `warning_messages` were adjacent `Vec<String>`
/// parameters, so swapping them compiled silently and mislabelled every
/// diagnostic in the build. Warnings now arrive through their own single-slot
/// method with a distinct type.
#[derive(Debug, Clone)]
pub(crate) enum WarningChannel {
    /// One rendered diagnostic per warning: message text plus `file:line`.
    Detail(Vec<String>),
    /// By-lint-code counts, standing in for the per-warning diagnostics above
    /// `cmd::build::cargo::WARNING_DETAIL_MAX`. Complete as a count, silent on
    /// messages and locations.
    RollUp(Vec<String>),
}

impl WarningChannel {
    /// Split into the strings and the "is this the roll-up" fact.
    fn into_parts(self) -> (Vec<String>, bool) {
        match self {
            Self::Detail(messages) => (messages, false),
            Self::RollUp(buckets) => (buckets, true),
        }
    }
}

impl BuildResult {
    /// Create a new BuildResult with pre-computed rendered output.
    ///
    /// Carries no warning diagnostics. Parsers that extract them chain
    /// [`BuildResult::with_warnings`], which takes ONE argument, so builders
    /// with nothing to add are not forced to spell an empty vector and their
    /// serialized envelope is provably unchanged.
    ///
    /// `error_messages` is the only `Vec<String>` this constructor takes, and
    /// that is deliberate: it previously sat next to a same-typed
    /// `warning_messages` parameter, where a transposition compiled silently
    /// and relabelled every diagnostic in the build. See [`WarningChannel`].
    pub(crate) fn new(
        success: bool,
        warnings: usize,
        errors: usize,
        duration_ms: Option<u64>,
        error_messages: Vec<String>,
    ) -> Self {
        let mut result = Self {
            success,
            warnings,
            errors,
            duration_ms,
            error_messages,
            warning_messages: Vec::new(),
            warnings_rolled_up: false,
            errors_in_full: 0,
            rendered: String::new(),
            complete: false,
        };
        let rendered = result.render();
        result.rendered = rendered;
        result
    }

    /// Attach the build's warning diagnostics, in whichever representation the
    /// parser chose.
    ///
    /// Takes a [`WarningChannel`] rather than a bare `Vec<String>` so the
    /// strings and the `warnings_rolled_up` disclosure fact are set together
    /// from one value and cannot drift apart.
    ///
    /// Re-renders: `rendered` is computed eagerly by [`BuildResult::new`], and
    /// warnings are part of that output on success AND failure.
    #[must_use]
    pub(crate) fn with_warnings(mut self, warnings: WarningChannel) -> Self {
        let (messages, rolled_up) = warnings.into_parts();
        self.warning_messages = messages;
        self.warnings_rolled_up = rolled_up;
        let rendered = self.render();
        self.rendered = rendered;
        self
    }

    /// Set how many errors have the whole text of the tool as their entry.
    #[must_use]
    pub(crate) fn with_errors_in_full(mut self, count: usize) -> Self {
        self.errors_in_full = count;
        self
    }

    /// Recompute rendered field if empty (e.g., after deserialization)
    pub(crate) fn ensure_rendered(&mut self) {
        if self.rendered.is_empty() {
            let rendered = self.render();
            self.rendered = rendered;
        }
    }

    /// Render from `&self` rather than from six positional arguments.
    ///
    /// The argument list this replaces ended in two adjacent `&[String]`
    /// parameters — the same transposition hazard as the old constructor, one
    /// level down. Reading the fields by name removes it outright.
    fn render(&self) -> String {
        use std::fmt::Write;

        let Self {
            success,
            warnings,
            errors,
            duration_ms,
            error_messages,
            warning_messages,
            ..
        } = self;

        let status = if *success { "OK" } else { "FAILED" };
        let mut output = format!("{status} warnings: {warnings} errors: {errors}");
        if let Some(ms) = duration_ms {
            let _ = write!(output, " {}ms", format_with_commas(*ms));
        }

        if !*success {
            for msg in error_messages {
                let _ = write!(output, "\n {msg}");
            }
        }

        // Warning diagnostics render on success AND failure. Errors are gated on
        // `!success` because a green build has none; warnings are the only
        // diagnostics a green build *does* have, and suppressing them is exactly
        // what forced the grouped-code workaround this channel replaces.
        for msg in warning_messages {
            let _ = write!(output, "\n {msg}");
        }

        output
    }
}

impl ReportsFailure for BuildResult {
    /// `FAILED errors: 0` does not say why the build failed.
    fn reports_failure(&self) -> bool {
        !self.success && self.errors > 0
    }

    fn reads_as_failed_run(&self) -> bool {
        !self.success
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn complete_if(mut self, proof: bool) -> Self {
        self.complete = proof;
        self
    }
}

impl AsRef<str> for BuildResult {
    fn as_ref(&self) -> &str {
        &self.rendered
    }
}

impl fmt::Display for BuildResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.rendered)
    }
}

// ============================================================================
// LintResult types
// ============================================================================

/// Severity level for a lint issue
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum LintSeverity {
    Error,
    Warning,
    Info,
}

impl fmt::Display for LintSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LintSeverity::Error => write!(f, "error"),
            LintSeverity::Warning => write!(f, "warning"),
            LintSeverity::Info => write!(f, "info"),
        }
    }
}

/// A single lint issue from any linter
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LintIssue {
    pub(crate) file: String,
    pub(crate) line: u32,
    pub(crate) rule: String,
    pub(crate) message: String,
    pub(crate) severity: LintSeverity,
}

/// A group of lint issues sharing the same rule and severity
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LintGroup {
    pub(crate) rule: String,
    pub(crate) count: usize,
    pub(crate) severity: LintSeverity,
    pub(crate) locations: Vec<String>,
    /// The message of the issue at each place, with the same index as `locations`.
    /// Empty for a linter whose summary has no messages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) messages: Vec<String>,
}

/// Complete lint result with summary and grouped issues
///
/// # AD-LINT-22 (2026-04-15) — files_formatted field for format-mode results
///
/// Format-mode runs (e.g., `ruff format`, `prettier --write`, `cargo fmt`) do not
/// produce lint issues — they rewrite files. `files_formatted: Some(N)` signals that
/// N files were reformatted; `None` means this is a check-mode result (existing
/// behaviour unchanged).
///
/// # AD-LINT-23 (2026-04-15) — render() output for format-mode
///
/// When `files_formatted.is_some()` AND `errors == 0 && warnings == 0`:
/// → `{tool} OK ({N} files formatted)`
///
/// When `files_formatted.is_some()` AND there are issues (i.e., check mode found
/// problems while files_formatted is also set — unlikely but handled):
/// → standard issue output, `files_formatted` ignored in render.
///
/// When `files_formatted.is_none()`: existing render behaviour unchanged.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LintResult {
    pub(crate) tool: String,
    pub(crate) errors: usize,
    pub(crate) warnings: usize,
    pub(crate) groups: Vec<LintGroup>,
    /// Number of files reformatted by a format-mode run. `None` for check-mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) files_formatted: Option<usize>,
    /// Whether the tool found no file to check. That is no clean run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    no_files: bool,
    /// Facts about the run that are no finding. See [`LintResult::with_note`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
    #[serde(default, skip_serializing)]
    rendered: String,
    /// A second text form with the issues one by one, and the fact of
    /// [`LintResult::whole_list_if`]. Not a part of `--json`.
    #[serde(skip)]
    pub(crate) list: Option<(String, bool)>,
    /// See [`ReportsFailure::is_complete`]. A note for skim, not a part of `--json`.
    #[serde(skip)]
    complete: bool,
}

// ============================================================================
// PkgResult types
// ============================================================================

/// Package operation type with operation-specific data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) enum PkgOperation {
    Install {
        added: usize,
        removed: usize,
        changed: usize,
        warnings: usize,
    },
    Audit {
        critical: usize,
        high: usize,
        moderate: usize,
        low: usize,
        total: usize,
    },
    Outdated {
        count: usize,
    },
    Check {
        issues: usize,
    },
    List {
        total: usize,
        flagged: usize,
    },
}

/// Complete package manager result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PkgResult {
    pub(crate) tool: String,
    pub(crate) operation: PkgOperation,
    pub(crate) success: bool,
    pub(crate) details: Vec<String>,
    #[serde(default, skip_serializing)]
    rendered: String,
    /// See [`ReportsFailure::is_complete`]. A note for skim, not a part of `--json`.
    #[serde(skip)]
    complete: bool,
}

impl LintResult {
    /// Create a new check-mode LintResult with pre-computed rendered output.
    ///
    /// Pass `files_formatted: None` for all check-mode results. For format-mode
    /// results (where files were rewritten), use `LintResult::formatted()` instead.
    pub(crate) fn new(
        tool: String,
        errors: usize,
        warnings: usize,
        groups: Vec<LintGroup>,
    ) -> Self {
        let rendered = Self::render(&tool, errors, warnings, None, &groups);
        Self {
            tool,
            errors,
            warnings,
            groups,
            files_formatted: None,
            no_files: false,
            notes: Vec::new(),
            rendered,
            list: None,
            complete: false,
        }
    }

    /// Create a format-mode LintResult recording how many files were reformatted.
    ///
    /// # AD-LINT-22 (2026-04-15) — format-mode constructor
    ///
    /// Used by `ruff format`, `prettier --write`, and `rustfmt` (format mode) parsers
    /// to signal that N files were reformatted. Rendered as
    /// `{tool} OK ({N} files formatted)` when no issues are present.
    pub(crate) fn formatted(tool: String, files_formatted: usize) -> Self {
        let rendered = Self::render(&tool, 0, 0, Some(files_formatted), &[]);
        Self {
            files_formatted: Some(files_formatted),
            rendered,
            ..Self::new(tool, 0, 0, vec![])
        }
    }

    /// The result of a run that checked no file, with the text that says so. This text has
    /// each fact of the run, so it needs no hint about more output.
    pub(crate) fn without_files(tool: &str, text: &str) -> Self {
        let mut result = Self::new(tool.to_string(), 0, 0, vec![]).with_text(text.to_string());
        result.list = Some((text.to_string(), true));
        result.no_files = true;
        result.complete_if(true)
    }

    /// Whether the run checked no file.
    pub(crate) fn checked_no_files(&self) -> bool {
        self.no_files
    }

    /// Whether the parser proved that the report has no finding.
    pub(crate) fn is_proven_clean(&self) -> bool {
        self.complete && !self.reports_failure() && self.notes.is_empty()
    }

    /// The same result with a line about the run in each form. It is no cause of a failure.
    pub(crate) fn with_note(mut self, note: String) -> Self {
        self.rendered = format!("{}\n{note}", self.rendered);
        let list = self.list.filter(|(list, _)| !list.is_empty());
        self.list = list.map(|(list, whole)| (format!("{list}\n{note}"), whole));
        self.notes.push(note);
        self
    }

    /// Set whether the list has each fact that the plain text of the tool gives for each
    /// issue. Without this proof a failed run gets the hint about more output.
    pub(crate) fn whole_list_if(mut self, proof: bool) -> Self {
        self.list = self.list.map(|(list, _)| (list, proof));
        self
    }

    /// The same result with another text form. `--json` keeps its data.
    pub(crate) fn with_text(self, rendered: String) -> Self {
        Self { rendered, ..self }
    }

    /// Recompute rendered field if empty (e.g., after deserialization)
    pub(crate) fn ensure_rendered(&mut self) {
        if self.rendered.is_empty() {
            self.rendered = Self::render(
                &self.tool,
                self.errors,
                self.warnings,
                self.files_formatted,
                &self.groups,
            );
        }
    }

    fn render(
        tool: &str,
        errors: usize,
        warnings: usize,
        files_formatted: Option<usize>,
        groups: &[LintGroup],
    ) -> String {
        use std::fmt::Write;

        // A group of notes is a finding too, so it is never `OK 0 issues`.
        if errors + warnings == 0 && groups.is_empty() {
            // AD-LINT-23: format-mode success includes file count
            if let Some(n) = files_formatted {
                return format!("{tool} OK ({n} files formatted)");
            }
            return format!("{tool} OK 0 issues");
        }

        let mut output = format!("{tool} {errors} errors, {warnings} warnings");
        for group in groups {
            let suffix = if group.count == 1 { "" } else { "s" };
            let rule = escape_text(&group.rule);
            let _ = write!(
                output,
                "\n {} ({} {}{suffix}):",
                rule, group.count, group.severity
            );
            for (index, location) in group.locations.iter().enumerate() {
                let _ = write!(output, "\n  {}", escape_text(location));
                if let Some(message) = group.messages.get(index) {
                    let lines: Vec<_> = message.lines().map(escape_text).collect();
                    let _ = write!(output, ": {}", lines.join("\n    "));
                }
            }
        }

        output
    }
}

impl PkgResult {
    /// Create a new PkgResult with pre-computed rendered output
    pub(crate) fn new(
        tool: String,
        operation: PkgOperation,
        success: bool,
        details: Vec<String>,
    ) -> Self {
        let rendered = Self::render(&tool, &operation, &details);
        Self {
            tool,
            operation,
            success,
            details,
            rendered,
            complete: false,
        }
    }

    /// Recompute rendered field if empty (e.g., after deserialization)
    pub(crate) fn ensure_rendered(&mut self) {
        if self.rendered.is_empty() {
            self.rendered = Self::render(&self.tool, &self.operation, &self.details);
        }
    }

    fn render(tool: &str, operation: &PkgOperation, details: &[String]) -> String {
        use std::fmt::Write;

        let mut output = match operation {
            PkgOperation::Install {
                added,
                removed,
                changed,
                warnings,
            } => {
                format!(
                    "{tool} install added: {added} removed: {removed} changed: {changed} warnings: {warnings}"
                )
            }
            PkgOperation::Audit {
                critical,
                high,
                moderate,
                low,
                total,
            } => {
                format!(
                    "{tool} audit critical: {critical} high: {high} moderate: {moderate} low: {low} total: {total}"
                )
            }
            PkgOperation::Outdated { count } => {
                format!("{tool} outdated {count} packages")
            }
            PkgOperation::Check { issues } => {
                format!("{tool} check {issues} issues")
            }
            PkgOperation::List { total, flagged } => {
                format!("{tool} list {total} total {flagged} flagged")
            }
        };

        for detail in details {
            let _ = write!(output, "\n {detail}");
        }

        output
    }
}

impl ReportsFailure for LintResult {
    /// Whether there is a finding, or no file to check. For most linters warnings alone do
    /// not fail a run; their parsers say so with [`ReportsFailure::is_complete`].
    fn reports_failure(&self) -> bool {
        self.errors > 0 || self.warnings > 0 || !self.groups.is_empty() || self.no_files
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn complete_if(mut self, proof: bool) -> Self {
        self.complete = proof;
        self
    }
}

impl ReportsFailure for PkgResult {
    /// An install summary has no field for a failure, so it never shows one.
    fn reports_failure(&self) -> bool {
        match self.operation {
            PkgOperation::Install { .. } => false,
            PkgOperation::Audit { total, .. } => total > 0,
            PkgOperation::Outdated { count } => count > 0,
            PkgOperation::Check { issues } => issues > 0,
            PkgOperation::List { flagged, .. } => flagged > 0,
        }
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn complete_if(mut self, proof: bool) -> Self {
        self.complete = proof;
        self
    }
}

impl AsRef<str> for LintResult {
    fn as_ref(&self) -> &str {
        &self.rendered
    }
}

impl AsRef<str> for PkgResult {
    fn as_ref(&self) -> &str {
        &self.rendered
    }
}

impl fmt::Display for LintResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.rendered)
    }
}

impl fmt::Display for PkgResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.rendered)
    }
}

// ============================================================================
// InfraResult types
// ============================================================================

/// Result of an infrastructure tool operation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct InfraResult {
    pub(crate) tool: String,
    pub(crate) operation: String,
    pub(crate) summary: String,
    pub(crate) items: Vec<InfraItem>,
    /// See [`ReportsFailure::is_complete`]. A note for skim, not a part of `--json`.
    #[serde(skip)]
    complete: bool,
    /// See [`ReportsFailure::knows_stderr`].
    #[serde(skip)]
    knows_stderr: bool,
    #[serde(default, skip_serializing)]
    rendered: String,
}

/// An infrastructure view has no failure count of its own. A proven view holds each
/// line that can tell a cause, so the proof covers a failed run too.
impl ReportsFailure for InfraResult {
    fn reports_failure(&self) -> bool {
        self.complete
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn complete_if(mut self, proof: bool) -> Self {
        self.complete = proof;
        self
    }

    fn knows_stderr(&self) -> bool {
        self.knows_stderr
    }
}

/// A single key-value item within an infrastructure result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct InfraItem {
    pub(crate) label: String,
    pub(crate) value: String,
}

impl InfraResult {
    pub(crate) fn new(
        tool: String,
        operation: String,
        summary: String,
        items: Vec<InfraItem>,
    ) -> Self {
        let rendered = Self::render(&tool, &operation, &summary, &items);
        Self {
            tool,
            operation,
            summary,
            items,
            complete: false,
            knows_stderr: false,
            rendered,
        }
    }

    /// Set [`ReportsFailure::knows_stderr`].
    #[must_use]
    pub(crate) fn knows_stderr_if(mut self, proof: bool) -> Self {
        self.knows_stderr = proof;
        self
    }

    /// Recompute rendered field if empty (e.g., after deserialization)
    pub(crate) fn ensure_rendered(&mut self) {
        if self.rendered.is_empty() {
            self.rendered = Self::render(&self.tool, &self.operation, &self.summary, &self.items);
        }
    }

    fn render(tool: &str, operation: &str, summary: &str, items: &[InfraItem]) -> String {
        use std::fmt::Write;
        let mut output = format!("{tool} {operation} {summary}");
        for item in items {
            let _ = write!(output, "\n {}: {}", item.label, item.value);
        }
        output
    }
}

impl AsRef<str> for InfraResult {
    fn as_ref(&self) -> &str {
        &self.rendered
    }
}

impl fmt::Display for InfraResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.rendered)
    }
}

// ============================================================================
// DbResult types
// ============================================================================

/// Result of a database tool query (psql, mysql, sqlite3, etc.)
///
/// Every parsed row is rendered in full (#317): the raw tools pad but never
/// truncate, and skim must not show less than the raw tool. The only marker
/// is a loud elision note when the tool's own footer row-count exceeds the
/// rows the parser captured.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DbResult {
    pub(crate) tool: String,
    pub(crate) query_summary: String,
    pub(crate) columns: Vec<String>,
    pub(crate) rows: Vec<Vec<String>>,
    pub(crate) row_count: usize,
    /// See [`ReportsFailure::is_complete`]. A note for skim, not a part of `--json`.
    #[serde(skip)]
    complete: bool,
    #[serde(default, skip_serializing)]
    rendered: String,
}

/// As for [`InfraResult`]: a proven view holds each line that can tell a cause.
impl ReportsFailure for DbResult {
    fn reports_failure(&self) -> bool {
        self.complete
    }

    fn is_complete(&self) -> bool {
        self.complete
    }

    fn complete_if(mut self, proof: bool) -> Self {
        self.complete = proof;
        self
    }
}

impl DbResult {
    pub(crate) fn new(
        tool: String,
        query_summary: String,
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
        row_count: usize,
    ) -> Self {
        let rendered = Self::render(&tool, &columns, &rows, row_count);
        Self {
            tool,
            query_summary,
            columns,
            rows,
            row_count,
            complete: false,
            rendered,
        }
    }

    /// Recompute rendered field if empty (e.g., after deserialization).
    pub(crate) fn ensure_rendered(&mut self) {
        if self.rendered.is_empty() {
            self.rendered = Self::render(&self.tool, &self.columns, &self.rows, self.row_count);
        }
    }

    fn render(tool: &str, columns: &[String], rows: &[Vec<String>], row_count: usize) -> String {
        let mut output = format!("{tool} query {row_count} rows");

        if columns.is_empty() {
            return output;
        }

        let widths = Self::compute_column_widths(columns, rows);
        Self::render_header(&mut output, columns, &widths);
        Self::render_separator(&mut output, &widths);
        Self::render_data_rows(&mut output, rows, &widths);

        // The tool's footer claimed more rows than the parser captured —
        // say so loudly instead of silently under-reporting (#317).
        if let Some(marker) = crate::output::elision_marker(rows.len(), row_count, "rows") {
            output.push('\n');
            output.push_str(&marker);
        }

        output
    }

    /// Compute per-column display widths.
    ///
    /// Each width is `max(header_char_count, max_cell_char_count)` — natural
    /// widths, no cap: cells are rendered in full (#317).
    fn compute_column_widths(columns: &[String], display_rows: &[Vec<String>]) -> Vec<usize> {
        columns
            .iter()
            .enumerate()
            .map(|(i, col)| {
                let header_len = col.chars().count();
                let max_val = display_rows
                    .iter()
                    .map(|row| row.get(i).map(|v| v.chars().count()).unwrap_or(0))
                    .max()
                    .unwrap_or(0);
                header_len.max(max_val)
            })
            .collect()
    }

    /// Render the header row (column names) into `output`.
    ///
    /// Writes `"\n <col0> | <col1> | …"` using the pre-computed `widths`.
    fn render_header(output: &mut String, columns: &[String], widths: &[usize]) {
        use std::fmt::Write;
        let _ = write!(output, "\n ");
        for (i, col) in columns.iter().enumerate() {
            if i > 0 {
                let _ = write!(output, " | ");
            }
            let w = widths.get(i).copied().unwrap_or(0);
            let _ = write!(output, "{col:<w$}");
        }
    }

    /// Render the separator line (dashes and `+` dividers) into `output`.
    ///
    /// Writes `"\n -…-+-…-+-…"` using the pre-computed `widths`.
    ///
    /// Non-first columns add 2 extra dashes to cover the two spaces in the
    /// ` | ` separator used by the header and data rows.
    fn render_separator(output: &mut String, widths: &[usize]) {
        use std::fmt::Write;
        // Each non-first column's dash run covers the column width plus the
        // two flanking spaces from the " | " separator: "---+------".
        const PADDING: usize = 2;
        let _ = write!(output, "\n ");
        for (i, &w) in widths.iter().enumerate() {
            if i > 0 {
                let _ = write!(output, "+");
                // Use fill/width format to avoid a temporary String allocation per column.
                let dashes = w + PADDING;
                let _ = write!(output, "{:-<dashes$}", "");
            } else {
                let _ = write!(output, "{:-<w$}", "");
            }
        }
    }

    /// Render each data row into `output`.
    ///
    /// Writes `"\n <val0> | <val1> | …"` per row using the pre-computed `widths`.
    /// Missing cells (row shorter than column count) are rendered as empty strings.
    fn render_data_rows(output: &mut String, display_rows: &[Vec<String>], widths: &[usize]) {
        use std::fmt::Write;
        for row in display_rows {
            let _ = write!(output, "\n ");
            for (i, &w) in widths.iter().enumerate() {
                if i > 0 {
                    let _ = write!(output, " | ");
                }
                let val = row.get(i).map(|s| s.as_str()).unwrap_or("");
                let _ = write!(output, "{val:<w$}");
            }
        }
    }
}

impl AsRef<str> for DbResult {
    fn as_ref(&self) -> &str {
        &self.rendered
    }
}

impl fmt::Display for DbResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.rendered)
    }
}

// ============================================================================
// DiffResult types
// ============================================================================

/// Status of a file in a diff
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum DiffFileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Binary,
}

impl fmt::Display for DiffFileStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DiffFileStatus::Added => write!(f, "added"),
            DiffFileStatus::Modified => write!(f, "modified"),
            DiffFileStatus::Deleted => write!(f, "deleted"),
            DiffFileStatus::Renamed => write!(f, "renamed"),
            DiffFileStatus::Binary => write!(f, "binary"),
        }
    }
}

/// A single file entry within a diff result.
///
/// # D3 — patch body (issue #510)
///
/// The `patch` field carries the raw unified-diff hunk content for this file,
/// concatenated across all hunks (each hunk retains its `@@ … @@` header).
/// It is serialised to JSON so `skim git diff --json` consumers can reconstruct
/// the full diff without re-running git.
///
/// `patch` is optional and skipped from JSON when absent (`None`) to preserve
/// backward-compatibility with callers that construct `DiffFileEntry` for
/// display-only paths where the raw patch is not available.
///
/// # ADR-011 class-1 / Completeness::Reencoded
///
/// When `patch` is `Some`, the JSON envelope faithfully re-encodes all diff
/// content (`Completeness::Reencoded`); no disclosure marker is owed.
/// When `patch` is `None`, the JSON is metadata-only and a disclosure marker
/// is owed on the class-1 path (not currently implemented — D3 fills this).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DiffFileEntry {
    pub(crate) path: String,
    pub(crate) status: DiffFileStatus,
    pub(crate) changed_regions: usize,
    /// Raw unified-diff hunk text for this file (all hunks concatenated).
    /// Serialised to JSON; `None` on display-only paths where the patch is
    /// not available (e.g. `ensure_rendered` after JSON deserialization).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) patch: Option<String>,
}

/// Complete diff result with file entries and pre-rendered display
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DiffResult {
    #[serde(default)]
    pub(crate) files_changed: usize,
    pub(crate) files: Vec<DiffFileEntry>,
    #[serde(default, skip_serializing)]
    rendered: String,
}

impl DiffResult {
    /// Create a new DiffResult with pre-computed rendered output
    pub(crate) fn new(files: Vec<DiffFileEntry>, rendered: String) -> Self {
        let files_changed = files.len();
        Self {
            files_changed,
            files,
            rendered,
        }
    }

    /// Consume `self` and return the pre-rendered text, avoiding a clone.
    ///
    /// Prefer this over `to_string()` at call sites that own the result and do
    /// not need the other fields afterwards.  The `Display` impl re-runs a
    /// `write!` through the formatter, which allocates; this method is zero-copy.
    pub(crate) fn into_rendered(self) -> String {
        self.rendered
    }

    /// Recompute `rendered` if empty (e.g. after JSON deserialization).
    ///
    /// # D3 — patch body
    ///
    /// When `DiffFileEntry.patch` is `Some`, `ensure_rendered` appends the raw
    /// hunk content so the text view is rebuilt faithfully, not just as a lossy
    /// file-list summary.  This restores the house convention that serialised
    /// types can be round-tripped without losing content.
    pub(crate) fn ensure_rendered(&mut self) {
        if self.rendered.is_empty() {
            use std::fmt::Write;
            let mut output = format!("{} files changed", self.files_changed);
            for file in &self.files {
                let _ = write!(
                    output,
                    "\n {} ({}, {} regions)",
                    file.path, file.status, file.changed_regions
                );
                // D3: if the patch body is present, append it so the rendered
                // view is a faithful reconstruction, not just a stat summary.
                if let Some(patch) = &file.patch
                    && !patch.is_empty()
                {
                    let _ = write!(output, "\n{patch}");
                }
            }
            self.rendered = output;
        }
    }
}

impl AsRef<str> for DiffResult {
    fn as_ref(&self) -> &str {
        &self.rendered
    }
}

impl fmt::Display for DiffResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.rendered)
    }
}

// ============================================================================
// FileResult types
// ============================================================================

/// Result of a file operations tool (find, ls, tree, grep, rg)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FileResult {
    pub(crate) tool: String,
    pub(crate) total_count: usize,
    pub(crate) shown_count: usize,
    pub(crate) entries: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) footer: Option<String>,
    #[serde(default, skip_serializing)]
    rendered: String,
}

impl FileResult {
    /// Create a new FileResult with pre-computed rendered output.
    pub(crate) fn new(
        tool: String,
        total_count: usize,
        shown_count: usize,
        entries: Vec<String>,
        footer: Option<String>,
    ) -> Self {
        let rendered = Self::render(&tool, total_count, shown_count, &entries, footer.as_deref());
        Self {
            tool,
            total_count,
            shown_count,
            entries,
            footer,
            rendered,
        }
    }

    /// Recompute rendered field if empty (e.g., after deserialization).
    pub(crate) fn ensure_rendered(&mut self) {
        if self.rendered.is_empty() {
            self.rendered = Self::render(
                &self.tool,
                self.total_count,
                self.shown_count,
                &self.entries,
                self.footer.as_deref(),
            );
        }
    }

    fn render(
        tool: &str,
        total_count: usize,
        shown_count: usize,
        entries: &[String],
        footer: Option<&str>,
    ) -> String {
        use std::fmt::Write;

        // Fix F (fix/rewrite-hook-falseneg): only emit a ratio header when
        // truncation actually occurred (shown_count < total_count).  When all
        // results fit in the output, `N/N` is a tautology that adds no
        // information — show just the count instead.  When truncation did
        // occur, `shown/total` communicates what was omitted.
        let header = if shown_count < total_count {
            format!("{tool} {shown_count}/{total_count}")
        } else {
            format!("{tool} {total_count}")
        };
        let mut output = header;
        for entry in entries {
            let _ = write!(output, "\n {entry}");
        }
        if let Some(f) = footer {
            let _ = write!(output, "\n {f}");
        }
        output
    }
}

impl AsRef<str> for FileResult {
    fn as_ref(&self) -> &str {
        &self.rendered
    }
}

impl fmt::Display for FileResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.rendered)
    }
}

// ============================================================================
// LogResult types
// ============================================================================

/// A single log entry with optional level and deduplication count
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct LogEntry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) level: Option<String>,
    pub(crate) message: String,
    pub(crate) count: usize,
    /// Lossless mode: earliest timestamp seen for this dedup group (ISO-8601 prefix, trimmed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) min_timestamp: Option<String>,
    /// Lossless mode: latest timestamp seen for this dedup group (ISO-8601 prefix, trimmed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) max_timestamp: Option<String>,
}

/// Result of log compression
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LogResult {
    pub(crate) total_lines: usize,
    pub(crate) unique_messages: usize,
    pub(crate) debug_hidden: usize,
    pub(crate) deduplicated_count: usize,
    pub(crate) entries: Vec<LogEntry>,
    /// True when --debug-only mode was requested.
    #[serde(default)]
    pub(crate) debug_only: bool,
    /// True when the view left out the time of at least one line.
    #[serde(default)]
    pub(crate) times_left_out: bool,
    /// Number of stack frames left out of long traces (the first and last frames stay).
    ///
    /// # AD-LOG-10 (2026-04-11)
    /// When non-zero, the text render has a footer with the total and the
    /// `SKIM_PASSTHROUGH=1` hint.
    #[serde(default)]
    pub(crate) stack_frames_elided: usize,
    #[serde(default, skip_serializing)]
    rendered: String,
}

impl LogResult {
    /// Create a new LogResult with pre-computed rendered output.
    ///
    /// `stack_frames_elided` is the total number of stack frames dropped across
    /// all captured traces (0 when no elision occurred). See AD-LOG-10.
    pub(crate) fn new(
        total_lines: usize,
        unique_messages: usize,
        debug_hidden: usize,
        deduplicated_count: usize,
        entries: Vec<LogEntry>,
        debug_only: bool,
    ) -> Self {
        Self::new_with_stack(
            total_lines,
            unique_messages,
            debug_hidden,
            deduplicated_count,
            entries,
            debug_only,
            0,
        )
    }

    /// Create a new LogResult with stack frame elision count.
    pub(crate) fn new_with_stack(
        total_lines: usize,
        unique_messages: usize,
        debug_hidden: usize,
        deduplicated_count: usize,
        entries: Vec<LogEntry>,
        debug_only: bool,
        stack_frames_elided: usize,
    ) -> Self {
        let rendered = Self::render(
            total_lines,
            unique_messages,
            debug_hidden,
            deduplicated_count,
            &entries,
            debug_only,
            stack_frames_elided,
        );
        Self {
            total_lines,
            unique_messages,
            debug_hidden,
            deduplicated_count,
            entries,
            debug_only,
            times_left_out: false,
            stack_frames_elided,
            rendered,
        }
    }

    /// If the view left out a time, say so on its first line, with `remedy`, the
    /// way to keep the times.
    pub(crate) fn name_left_out_times(&mut self, remedy: &str) {
        if self.times_left_out {
            let end = self.rendered.find('\n').unwrap_or(self.rendered.len());
            self.rendered
                .insert_str(end, &format!("; times left out ({remedy})"));
        }
    }

    /// Recompute rendered field if empty (e.g., after deserialization).
    pub(crate) fn ensure_rendered(&mut self) {
        if self.rendered.is_empty() {
            self.rendered = Self::render(
                self.total_lines,
                self.unique_messages,
                self.debug_hidden,
                self.deduplicated_count,
                &self.entries,
                self.debug_only,
                self.stack_frames_elided,
            );
        }
    }

    fn render(
        total_lines: usize,
        unique_messages: usize,
        debug_hidden: usize,
        deduplicated_count: usize,
        entries: &[LogEntry],
        debug_only: bool,
        stack_frames_elided: usize,
    ) -> String {
        use std::fmt::Write;

        let mut output = if debug_only {
            format!("debug: {debug_hidden} lines")
        } else {
            format!(
                "{total_lines} lines \u{2192} {unique_messages} unique ({deduplicated_count} duplicates removed)"
            )
        };

        if !debug_only && debug_hidden > 0 {
            let _ = write!(
                output,
                "\n{debug_hidden} debug lines hidden (skim log --debug-only)"
            );
        }

        for entry in entries {
            // Lossless mode: when count > 1 and timestamps were captured, append range.
            let count_annotation = if entry.count > 1 {
                match (&entry.min_timestamp, &entry.max_timestamp) {
                    (Some(min_ts), Some(max_ts)) => {
                        format!(" (\u{d7}{}, [{min_ts}..{max_ts}])", entry.count)
                    }
                    _ => format!(" (\u{d7}{})", entry.count),
                }
            } else {
                String::new()
            };

            match &entry.level {
                Some(level) => {
                    let _ = write!(output, "\n {level}: {}{count_annotation}", entry.message);
                }
                None => {
                    let _ = write!(output, "\n {}{count_annotation}", entry.message);
                }
            }
        }

        // AD-LOG-10: append elision footer when frames were truncated.
        if stack_frames_elided > 0 {
            let _ = write!(
                output,
                "\n(+{stack_frames_elided} frames elided \u{2014} SKIM_PASSTHROUGH=1 for full output)"
            );
        }

        output
    }
}

impl AsRef<str> for LogResult {
    fn as_ref(&self) -> &str {
        &self.rendered
    }
}

impl fmt::Display for LogResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.rendered)
    }
}

// ============================================================================
// Helpers
// ============================================================================

/// Format a u64 with comma-separated thousands.
///
/// Delegates to [`crate::tokens::format_number`] to avoid duplication.
fn format_with_commas(n: u64) -> String {
    crate::tokens::format_number(n as usize)
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // TestSummary Display tests
    // ========================================================================

    #[test]
    fn test_summary_display_without_duration() {
        let summary = TestSummary {
            pass: 42,
            fail: 0,
            skip: 3,
            duration_ms: None,
        };
        assert_eq!(format!("{summary}"), "pass: 42 fail: 0 skip: 3");
    }

    #[test]
    fn test_summary_display_with_duration() {
        let summary = TestSummary {
            pass: 42,
            fail: 0,
            skip: 3,
            duration_ms: Some(1234),
        };
        assert_eq!(format!("{summary}"), "pass: 42 fail: 0 skip: 3 1,234ms");
    }

    // ========================================================================
    // TestResult Display tests
    // ========================================================================

    #[test]
    fn test_result_display_all_passing() {
        let summary = TestSummary {
            pass: 3,
            fail: 0,
            skip: 0,
            duration_ms: Some(100),
        };
        let entries = vec![
            TestEntry {
                name: "test_a".to_string(),
                outcome: TestOutcome::Pass,
                detail: None,
            },
            TestEntry {
                name: "test_b".to_string(),
                outcome: TestOutcome::Pass,
                detail: None,
            },
            TestEntry {
                name: "test_c".to_string(),
                outcome: TestOutcome::Pass,
                detail: None,
            },
        ];
        let result = TestResult::new(summary, entries);
        // Compact on success: summary only
        assert_eq!(format!("{result}"), "pass: 3 fail: 0 skip: 0 100ms");
    }

    #[test]
    fn test_result_display_with_failures() {
        let summary = TestSummary {
            pass: 1,
            fail: 2,
            skip: 0,
            duration_ms: None,
        };
        let entries = vec![
            TestEntry {
                name: "test_a".to_string(),
                outcome: TestOutcome::Pass,
                detail: None,
            },
            TestEntry {
                name: "test_b".to_string(),
                outcome: TestOutcome::Fail,
                detail: Some("expected 2, got 3".to_string()),
            },
            TestEntry {
                name: "test_c".to_string(),
                outcome: TestOutcome::Fail,
                detail: None,
            },
        ];
        let result = TestResult::new(summary, entries);
        let display = format!("{result}");
        assert!(display.contains("pass: 1 fail: 2 skip: 0"));
        assert!(display.contains("FAIL: test_b"));
        assert!(display.contains("expected 2, got 3"));
        assert!(display.contains("FAIL: test_c"));
    }

    // ========================================================================
    // Serde round-trip tests
    // ========================================================================

    #[test]
    fn test_result_serde_roundtrip() {
        let summary = TestSummary {
            pass: 5,
            fail: 1,
            skip: 2,
            duration_ms: Some(500),
        };
        let entries = vec![TestEntry {
            name: "test_x".to_string(),
            outcome: TestOutcome::Fail,
            detail: Some("boom".to_string()),
        }];
        let original = TestResult::new(summary, entries);
        let json = serde_json::to_string(&original).unwrap();
        let mut deserialized: TestResult = serde_json::from_str(&json).unwrap();
        // rendered may be empty after deserialization if not serialized fully
        deserialized.ensure_rendered();
        assert_eq!(format!("{original}"), format!("{deserialized}"));
    }

    #[test]
    fn test_git_result_serde_roundtrip() {
        let original = GitResult::new(
            "commit".to_string(),
            "3 files changed".to_string(),
            vec!["main.rs".to_string(), "lib.rs".to_string()],
        );
        let json = serde_json::to_string(&original).unwrap();
        let mut deserialized: GitResult = serde_json::from_str(&json).unwrap();
        deserialized.ensure_rendered();
        assert_eq!(format!("{original}"), format!("{deserialized}"));
    }

    #[test]
    fn test_build_result_serde_roundtrip() {
        let original = BuildResult::new(
            false,
            3,
            1,
            Some(2500),
            vec!["error[E0308]: mismatched types".to_string()],
        );
        let json = serde_json::to_string(&original).unwrap();
        let mut deserialized: BuildResult = serde_json::from_str(&json).unwrap();
        deserialized.ensure_rendered();
        assert_eq!(format!("{original}"), format!("{deserialized}"));
    }

    /// The `--json` shape stays byte-identical for every builder that carries no
    /// warning diagnostics: `skip_serializing_if = "Vec::is_empty"` means the key
    /// is ABSENT, not `"warning_messages":[]`.
    #[test]
    fn test_build_result_json_omits_empty_warning_messages() {
        let result = BuildResult::new(false, 0, 1, None, vec!["error: boom".to_string()]);
        let json = serde_json::to_string(&result).unwrap();
        assert!(
            !json.contains("warning_messages"),
            "empty warning_messages must not appear in the envelope: {json}"
        );
    }

    #[test]
    fn test_build_result_json_includes_populated_warning_messages() {
        let result =
            BuildResult::new(true, 1, 0, None, vec![]).with_warnings(WarningChannel::Detail(vec![
                "warning[dead_code]: unused variable: `x` in src/lib.rs:3".to_string(),
            ]));
        let json = serde_json::to_string(&result).unwrap();
        assert!(
            json.contains("warning_messages"),
            "populated warning_messages must serialize: {json}"
        );

        let mut deserialized: BuildResult = serde_json::from_str(&json).unwrap();
        deserialized.ensure_rendered();
        assert_eq!(format!("{result}"), format!("{deserialized}"));
    }

    /// An envelope written before the field existed must still deserialize —
    /// that is what `#[serde(default)]` buys.
    #[test]
    fn test_build_result_deserializes_legacy_envelope_without_warning_messages() {
        let legacy = r#"{"success":true,"warnings":0,"errors":0,"error_messages":[]}"#;
        let mut result: BuildResult = serde_json::from_str(legacy).unwrap();
        result.ensure_rendered();
        assert!(result.warning_messages.is_empty());
        assert!(
            !result.warnings_rolled_up,
            "an envelope with no disclosure flag must read as 'not rolled up'"
        );
        assert_eq!(format!("{result}"), "OK warnings: 0 errors: 0");
    }

    /// The disclosure flag is skipped while false, so every builder below the
    /// bound keeps a byte-identical envelope — the same contract
    /// `warning_messages` has.
    #[test]
    fn test_build_result_json_omits_warnings_rolled_up_when_false() {
        let result =
            BuildResult::new(true, 1, 0, None, vec![]).with_warnings(WarningChannel::Detail(vec![
                "warning: unused import in src/lib.rs:1".to_string(),
            ]));
        let json = serde_json::to_string(&result).unwrap();
        assert!(
            !json.contains("warnings_rolled_up"),
            "a detail-channel result must not carry the flag: {json}"
        );
    }

    /// Picking [`WarningChannel::RollUp`] is the ONLY way to set the flag, and
    /// it sets it — the content and the claim about the content come from one
    /// value, so they cannot disagree.
    #[test]
    fn test_build_result_rollup_channel_sets_the_disclosure_flag() {
        let result = BuildResult::new(true, 51, 0, None, vec![]).with_warnings(
            WarningChannel::RollUp(vec!["dead_code: 51 occurrence(s)".to_string()]),
        );
        assert!(result.warnings_rolled_up);

        let json = serde_json::to_string(&result).unwrap();
        assert!(
            json.contains("\"warnings_rolled_up\":true"),
            "a roll-up must announce itself to --json consumers: {json}"
        );

        let mut deserialized: BuildResult = serde_json::from_str(&json).unwrap();
        deserialized.ensure_rendered();
        assert_eq!(format!("{result}"), format!("{deserialized}"));
    }

    /// Warning diagnostics render on a GREEN build — they are the only
    /// diagnostics a green build has, and suppressing them is what forced the
    /// grouped-code workaround this channel replaces.
    #[test]
    fn test_build_result_renders_warning_messages_on_success() {
        let result =
            BuildResult::new(true, 2, 0, None, vec![]).with_warnings(WarningChannel::Detail(vec![
                "warning[dead_code]: unused variable: `x` in src/main.rs:5".to_string(),
                "warning[dead_code]: unused variable: `y` in src/lib.rs:3".to_string(),
            ]));
        let display = format!("{result}");
        assert_eq!(
            display,
            "OK warnings: 2 errors: 0\n \
             warning[dead_code]: unused variable: `x` in src/main.rs:5\n \
             warning[dead_code]: unused variable: `y` in src/lib.rs:3"
        );
    }

    /// On a failing build both channels render, errors first.
    #[test]
    fn test_build_result_renders_errors_before_warnings_on_failure() {
        let result = BuildResult::new(
            false,
            1,
            1,
            None,
            vec!["error[E0499]: cannot borrow `s` in src/main.rs:5".to_string()],
        )
        .with_warnings(WarningChannel::Detail(vec![
            "warning: unused import in src/main.rs:1".to_string(),
        ]));
        let display = format!("{result}");
        let err_at = display.find("error[E0499]").expect("error rendered");
        let warn_at = display.find("warning: unused").expect("warning rendered");
        assert!(err_at < warn_at, "errors must render first: {display:?}");
    }

    // ========================================================================
    // ensure_rendered tests
    // ========================================================================

    #[test]
    fn test_ensure_rendered_recomputes_when_empty() {
        // Simulate deserialization with empty rendered field
        let mut result = TestResult {
            summary: TestSummary {
                pass: 1,
                fail: 0,
                skip: 0,
                duration_ms: None,
            },
            entries: vec![],
            context: None,
            rendered: String::new(),
            complete: false,
            replaces_reports: false,
        };
        assert_eq!(result.as_ref(), "");
        result.ensure_rendered();
        assert_eq!(result.as_ref(), "pass: 1 fail: 0 skip: 0");
    }

    // ========================================================================
    // GitResult Display tests
    // ========================================================================

    #[test]
    fn test_git_result_display() {
        let result = GitResult::new(
            "push".to_string(),
            "pushed to origin/main".to_string(),
            vec!["abc123 feat: add feature".to_string()],
        );
        let display = format!("{result}");
        assert!(display.contains("push"));
        assert!(display.contains("pushed to origin/main"));
        assert!(display.contains("abc123 feat: add feature"));
    }

    /// AD-GIT-12: `GitResult::new` must default `parse_tier` to `None` so callers
    /// that do not set a tier do not crash and the analytics DB records NULL.
    #[test]
    fn test_git_result_parse_tier_defaults_to_none() {
        let result = GitResult::new("op".to_string(), "summary".to_string(), vec![]);
        assert_eq!(
            result.parse_tier, None,
            "parse_tier must default to None for backwards-compat callers"
        );
    }

    /// AD-GIT-12: `GitResult::with_tier` must set the parse tier without affecting
    /// other fields or the rendered output.
    #[test]
    fn test_git_result_with_tier_sets_tier() {
        let result =
            GitResult::new("log".to_string(), "5 commits".to_string(), vec![]).with_tier("full");
        assert_eq!(
            result.parse_tier,
            Some("full"),
            "with_tier must store the tier name"
        );
        // Other fields must not be disturbed.
        assert_eq!(result.operation, "log");
        assert_eq!(result.summary, "5 commits");
    }

    /// AD-GIT-12: `parse_tier` must be skipped during JSON serialization because it
    /// is a runtime annotation, not a persistent schema field.
    #[test]
    fn test_git_result_parse_tier_skipped_in_json() {
        let result =
            GitResult::new("log".to_string(), "3 commits".to_string(), vec![]).with_tier("full");
        let json = serde_json::to_string(&result).unwrap();
        assert!(
            !json.contains("parse_tier"),
            "parse_tier must not appear in JSON serialization: {json}"
        );
    }

    // ========================================================================
    // BuildResult Display tests
    // ========================================================================

    #[test]
    fn test_build_result_display_success() {
        let result = BuildResult::new(true, 2, 0, Some(1500), vec![]);
        let display = format!("{result}");
        assert!(display.contains("OK"));
        assert!(display.contains("warnings: 2"));
        assert!(display.contains("errors: 0"));
        assert!(display.contains("1,500ms"));
        // Success: no error messages listed
        assert!(!display.contains('\n'));
    }

    #[test]
    fn test_build_result_display_failure() {
        let result = BuildResult::new(
            false,
            0,
            2,
            None,
            vec![
                "error: type mismatch".to_string(),
                "error: unused variable".to_string(),
            ],
        );
        let display = format!("{result}");
        assert!(display.contains("FAILED"));
        assert!(display.contains("error: type mismatch"));
        assert!(display.contains("error: unused variable"));
    }

    // ========================================================================
    // format_with_commas tests
    // ========================================================================

    #[test]
    fn test_format_with_commas() {
        assert_eq!(format_with_commas(0), "0");
        assert_eq!(format_with_commas(999), "999");
        assert_eq!(format_with_commas(1000), "1,000");
        assert_eq!(format_with_commas(1234567), "1,234,567");
    }

    // ========================================================================
    // TestOutcome Display tests
    // ========================================================================

    #[test]
    fn test_outcome_display() {
        assert_eq!(format!("{}", TestOutcome::Pass), "PASS");
        assert_eq!(format!("{}", TestOutcome::Fail), "FAIL");
        assert_eq!(format!("{}", TestOutcome::Skip), "SKIP");
    }

    // ========================================================================
    // LintResult Display tests
    // ========================================================================

    #[test]
    fn test_lint_result_display_clean() {
        let result = LintResult::new("eslint".to_string(), 0, 0, vec![]);
        assert_eq!(format!("{result}"), "eslint OK 0 issues");
    }

    #[test]
    fn test_lint_result_display_with_issues() {
        let groups = vec![
            LintGroup {
                rule: "no-unused-vars".to_string(),
                count: 3,
                severity: LintSeverity::Warning,
                locations: vec![
                    "src/api/auth.ts:12".to_string(),
                    "src/api/users.ts:34".to_string(),
                    "src/utils/format.ts:8".to_string(),
                ],
                messages: vec![],
            },
            LintGroup {
                rule: "@typescript-eslint/no-explicit-any".to_string(),
                count: 2,
                severity: LintSeverity::Error,
                locations: vec![
                    "src/types.ts:45".to_string(),
                    "src/api/client.ts:89".to_string(),
                ],
                messages: vec![],
            },
        ];
        let result = LintResult::new("eslint".to_string(), 2, 3, groups);
        let display = format!("{result}");
        assert!(display.contains("eslint 2 errors, 3 warnings"));
        assert!(display.contains("no-unused-vars (3 warnings):"));
        assert!(display.contains("src/api/auth.ts:12"));
        assert!(display.contains("@typescript-eslint/no-explicit-any (2 errors):"));
        assert!(display.contains("src/types.ts:45"));
    }

    #[test]
    fn test_lint_result_serde_roundtrip() {
        let groups = vec![LintGroup {
            rule: "F401".to_string(),
            count: 2,
            severity: LintSeverity::Error,
            locations: vec!["src/main.py:1".to_string(), "src/main.py:2".to_string()],
            messages: vec![],
        }];
        let original = LintResult::new("ruff".to_string(), 2, 0, groups);
        let json = serde_json::to_string(&original).unwrap();
        assert!(!json.contains("messages"), "{json}");
        let mut deserialized: LintResult = serde_json::from_str(&json).unwrap();
        deserialized.ensure_rendered();
        assert_eq!(format!("{original}"), format!("{deserialized}"));
    }

    // ========================================================================
    // PkgResult Display tests
    // ========================================================================

    #[test]
    fn test_pkg_install_display() {
        let result = PkgResult::new(
            "npm".to_string(),
            PkgOperation::Install {
                added: 5,
                removed: 1,
                changed: 2,
                warnings: 3,
            },
            true,
            vec![],
        );
        let display = format!("{result}");
        assert!(display.contains("npm install"));
        assert!(display.contains("added: 5"));
        assert!(display.contains("removed: 1"));
        assert!(display.contains("changed: 2"));
        assert!(display.contains("warnings: 3"));
    }

    #[test]
    fn test_pkg_audit_display() {
        let result = PkgResult::new(
            "npm".to_string(),
            PkgOperation::Audit {
                critical: 0,
                high: 2,
                moderate: 3,
                low: 1,
                total: 6,
            },
            true,
            vec!["lodash: Prototype Pollution (high)".to_string()],
        );
        let display = format!("{result}");
        assert!(display.contains("npm audit"));
        assert!(display.contains("critical: 0"));
        assert!(display.contains("high: 2"));
        assert!(display.contains("total: 6"));
        assert!(display.contains("lodash: Prototype Pollution (high)"));
    }

    #[test]
    fn test_pkg_outdated_display() {
        let result = PkgResult::new(
            "npm".to_string(),
            PkgOperation::Outdated { count: 4 },
            true,
            vec!["lodash 4.17.20 -> 4.17.21".to_string()],
        );
        let display = format!("{result}");
        assert!(display.contains("npm outdated 4 packages"));
        assert!(display.contains("lodash 4.17.20 -> 4.17.21"));
    }

    #[test]
    fn test_pkg_check_display() {
        let result = PkgResult::new(
            "pip".to_string(),
            PkgOperation::Check { issues: 3 },
            false,
            vec!["flask requires werkzeug>=3.0.1".to_string()],
        );
        let display = format!("{result}");
        assert!(display.contains("pip check 3 issues"));
        assert!(display.contains("flask requires werkzeug>=3.0.1"));
    }

    #[test]
    fn test_pkg_list_display() {
        let result = PkgResult::new(
            "npm".to_string(),
            PkgOperation::List {
                total: 42,
                flagged: 2,
            },
            true,
            vec!["debug@4.3.4: invalid".to_string()],
        );
        let display = format!("{result}");
        assert!(display.contains("npm list 42 total 2 flagged"));
        assert!(display.contains("debug@4.3.4: invalid"));
    }

    #[test]
    fn test_pkg_result_serde_roundtrip() {
        let original = PkgResult::new(
            "npm".to_string(),
            PkgOperation::Audit {
                critical: 1,
                high: 2,
                moderate: 0,
                low: 0,
                total: 3,
            },
            true,
            vec!["advisory detail".to_string()],
        );
        let json = serde_json::to_string(&original).unwrap();
        let mut deserialized: PkgResult = serde_json::from_str(&json).unwrap();
        deserialized.ensure_rendered();
        assert_eq!(format!("{original}"), format!("{deserialized}"));
    }

    #[test]
    fn the_completeness_note_is_not_a_part_of_the_json_output() {
        fn check<T: ReportsFailure + Serialize>(result: T) {
            assert!(!result.is_complete(), "the default is not complete");
            let without = serde_json::to_string(&result).unwrap();
            let result = result.complete_if(true);
            assert!(result.is_complete());
            assert_eq!(serde_json::to_string(&result).unwrap(), without);
        }
        let summary = TestSummary {
            pass: 1,
            fail: 1,
            skip: 0,
            duration_ms: None,
        };
        check(TestResult::new(summary, vec![]));
        check(InfraResult::new(
            "docker".into(),
            "ps".into(),
            "1".into(),
            vec![],
        ));
        check(DbResult::new("psql".into(), "q".into(), vec![], vec![], 0));
        check(BuildResult::new(false, 0, 1, None, vec![]));
        check(LintResult::new("eslint".into(), 1, 0, vec![]));
        check(PkgResult::new(
            "npm".into(),
            PkgOperation::Outdated { count: 1 },
            false,
            vec![],
        ));
    }

    #[test]
    fn test_lint_result_ensure_rendered_recomputes_when_empty() {
        let result = LintResult::new("mypy".to_string(), 0, 0, vec![]);
        let mut result = result.with_text(String::new());
        assert_eq!(result.as_ref(), "");
        result.ensure_rendered();
        assert_eq!(result.as_ref(), "mypy OK 0 issues");
    }

    /// Most runs have no such fact, and their JSON view has no field for it.
    #[test]
    fn test_lint_result_json_omits_the_facts_that_a_run_does_not_have() {
        let result = LintResult::new("biome".to_string(), 0, 0, vec![]);
        let json = serde_json::to_string(&result).unwrap();
        let known = r#"{"tool":"biome","errors":0,"warnings":0,"groups":[]}"#;
        assert_eq!(json, known);
    }

    /// AD-LINT-22/AD-LINT-23 (2026-04-15) — LintResult::formatted() and format-mode render.
    #[test]
    fn test_lint_result_formatted_zero_files() {
        let result = LintResult::formatted("rustfmt".to_string(), 0);
        assert_eq!(
            format!("{result}"),
            "rustfmt OK (0 files formatted)",
            "Zero-file format run should render with count"
        );
    }

    #[test]
    fn test_lint_result_formatted_multiple_files() {
        let result = LintResult::formatted("ruff".to_string(), 5);
        assert_eq!(format!("{result}"), "ruff OK (5 files formatted)",);
        assert_eq!(result.files_formatted, Some(5));
        assert_eq!(result.errors, 0);
        assert_eq!(result.warnings, 0);
    }

    #[test]
    fn test_lint_result_check_mode_unaffected() {
        // Existing check-mode callers using LintResult::new() should produce
        // the same output as before (no files_formatted suffix).
        let result = LintResult::new("prettier".to_string(), 0, 0, vec![]);
        assert_eq!(format!("{result}"), "prettier OK 0 issues");
        assert_eq!(result.files_formatted, None);
    }

    #[test]
    fn test_lint_result_formatted_serde_roundtrip() {
        let original = LintResult::formatted("prettier".to_string(), 3);
        let json = serde_json::to_string(&original).unwrap();
        let mut deserialized: LintResult = serde_json::from_str(&json).unwrap();
        deserialized.ensure_rendered();
        assert_eq!(format!("{original}"), format!("{deserialized}"));
        assert_eq!(deserialized.files_formatted, Some(3));
    }

    #[test]
    fn test_lint_severity_display() {
        assert_eq!(format!("{}", LintSeverity::Error), "error");
        assert_eq!(format!("{}", LintSeverity::Warning), "warning");
        assert_eq!(format!("{}", LintSeverity::Info), "info");
    }

    #[test]
    fn test_pkg_ensure_rendered_recomputes_when_empty() {
        let mut result = PkgResult {
            tool: "pip".to_string(),
            operation: PkgOperation::Check { issues: 0 },
            success: true,
            details: vec![],
            rendered: String::new(),
            complete: false,
        };
        assert_eq!(result.as_ref(), "");
        result.ensure_rendered();
        assert_eq!(result.as_ref(), "pip check 0 issues");
    }

    // ========================================================================
    // DiffResult ensure_rendered lossy fallback (#103 review batch-7)
    // ========================================================================

    // ========================================================================
    // InfraResult tests
    // ========================================================================

    #[test]
    fn test_infra_result_display() {
        let items = vec![
            InfraItem {
                label: "#1".to_string(),
                value: "fix: update deps (open)".to_string(),
            },
            InfraItem {
                label: "#2".to_string(),
                value: "feat: add feature (merged)".to_string(),
            },
        ];
        let result = InfraResult::new(
            "gh".to_string(),
            "pr list".to_string(),
            "2 items".to_string(),
            items,
        );
        let display = format!("{result}");
        assert!(display.contains("gh pr list 2 items"));
        assert!(display.contains("#1: fix: update deps (open)"));
        assert!(display.contains("#2: feat: add feature (merged)"));
    }

    #[test]
    fn test_infra_result_serde_roundtrip() {
        let items = vec![InfraItem {
            label: "bucket".to_string(),
            value: "my-bucket".to_string(),
        }];
        let original = InfraResult::new(
            "aws".to_string(),
            "s3 ls".to_string(),
            "1 bucket".to_string(),
            items,
        );
        let json = serde_json::to_string(&original).unwrap();
        let mut deserialized: InfraResult = serde_json::from_str(&json).unwrap();
        deserialized.ensure_rendered();
        assert_eq!(format!("{original}"), format!("{deserialized}"));
    }

    #[test]
    fn test_infra_result_ensure_rendered_recomputes_when_empty() {
        let mut result = InfraResult {
            tool: "curl".to_string(),
            operation: "GET".to_string(),
            summary: "200 OK".to_string(),
            items: vec![],
            complete: false,
            knows_stderr: false,
            rendered: String::new(),
        };
        assert_eq!(result.as_ref(), "");
        result.ensure_rendered();
        assert!(result.as_ref().contains("curl GET 200 OK"));
    }

    // ========================================================================
    // DbResult tests
    // ========================================================================

    #[test]
    fn test_db_result_header_line() {
        let result = DbResult::new(
            "psql".to_string(),
            "SELECT * FROM users".to_string(),
            vec!["id".to_string(), "name".to_string()],
            vec![vec!["1".to_string(), "Alice".to_string()]],
            1,
        );
        let display = format!("{result}");
        assert!(display.starts_with("psql query 1 rows\n"));
        assert!(display.contains("id"));
        assert!(display.contains("name"));
        assert!(display.contains("Alice"));
    }

    #[test]
    fn test_db_result_no_columns_no_separator() {
        let result = DbResult::new(
            "sqlite3".to_string(),
            "UPDATE".to_string(),
            vec![],
            vec![],
            0,
        );
        let display = format!("{result}");
        assert_eq!(display, "sqlite3 query 0 rows");
    }

    #[test]
    fn test_db_result_all_rows_and_full_cells_rendered() {
        // #317: every row, full cell content — raw psql pads, never truncates.
        let long_val = "a".repeat(50);
        let rows: Vec<Vec<String>> = (0..120)
            .map(|i| vec![format!("row{i}-{long_val}")])
            .collect();
        let result = DbResult::new(
            "psql".to_string(),
            "SELECT".to_string(),
            vec!["col".to_string()],
            rows,
            120,
        );
        let display = format!("{result}");
        assert!(display.contains(&format!("row0-{long_val}")), "full cell");
        assert!(display.contains("row119-"), "all 120 rows rendered");
        assert!(
            !display.contains('…'),
            "no cell-chop ellipsis: {display:.200}"
        );
        assert!(
            !display.contains("omitted"),
            "no elision when rows == footer count"
        );
    }

    #[test]
    fn test_db_result_loud_marker_when_parser_captured_fewer_rows() {
        // Footer claimed 10 rows but only 3 parsed — must say so loudly (#317).
        let rows: Vec<Vec<String>> = (0..3).map(|i| vec![i.to_string()]).collect();
        let result = DbResult::new(
            "psql".to_string(),
            "SELECT".to_string(),
            vec!["n".to_string()],
            rows,
            10,
        );
        let display = format!("{result}");
        assert!(
            display.contains("7 rows omitted (3 of 10 shown)"),
            "exact loud marker required: {display}"
        );
        assert!(display.contains("SKIM_PASSTHROUGH=1"), "{display}");
    }

    #[test]
    fn test_db_result_serde_roundtrip() {
        let original = DbResult::new(
            "psql".to_string(),
            "SELECT 1".to_string(),
            vec!["n".to_string()],
            vec![vec!["1".to_string()]],
            1,
        );
        let json = serde_json::to_string(&original).unwrap();
        let mut deserialized: DbResult = serde_json::from_str(&json).unwrap();
        deserialized.ensure_rendered();
        assert_eq!(format!("{original}"), format!("{deserialized}"));
    }

    #[test]
    fn test_db_result_ensure_rendered_recomputes() {
        let mut result = DbResult {
            tool: "psql".to_string(),
            query_summary: "SELECT 1".to_string(),
            columns: vec!["n".to_string()],
            rows: vec![vec!["42".to_string()]],
            row_count: 1,
            complete: false,
            rendered: String::new(),
        };
        assert_eq!(result.as_ref(), "");
        result.ensure_rendered();
        assert!(result.as_ref().contains("psql query 1 rows"));
    }

    #[test]
    fn test_compute_column_widths_uses_header_when_wider() {
        // Header "long_header" (11 chars) wider than data "x" (1 char).
        let columns = vec!["long_header".to_string()];
        let display_rows = vec![vec!["x".to_string()]];
        let widths = DbResult::compute_column_widths(&columns, &display_rows);
        assert_eq!(widths[0], 11);
    }

    #[test]
    fn test_compute_column_widths_uses_data_when_wider() {
        // Header "id" (2 chars) narrower than data "hello_world" (11 chars).
        let columns = vec!["id".to_string()];
        let display_rows = vec![vec!["hello_world".to_string()]];
        let widths = DbResult::compute_column_widths(&columns, &display_rows);
        assert_eq!(widths[0], 11);
    }

    #[test]
    fn test_render_header_formats_columns_with_pipe_separators() {
        let mut output = String::new();
        let columns = vec!["id".to_string(), "name".to_string()];
        let widths = vec![2, 5];
        DbResult::render_header(&mut output, &columns, &widths);
        // Exact contract: "\n " prefix, columns left-padded to their widths, separated by " | ".
        // "id" already fills width 2; "name" gets 1 trailing space to fill width 5.
        assert_eq!(output, "\n id | name ");
    }

    #[test]
    fn test_render_separator_uses_dashes_and_plus() {
        let mut output = String::new();
        let widths = vec![3, 4];
        DbResult::render_separator(&mut output, &widths);
        // Exact contract: "\n " prefix, first column = 3 dashes, subsequent columns =
        // "+" followed by (width + 2) dashes to cover the " | " separator spacing.
        assert_eq!(output, "\n ---+------");
    }

    #[test]
    fn test_render_data_rows_writes_each_row() {
        let mut output = String::new();
        let display_rows = vec![
            vec!["1".to_string(), "Alice".to_string()],
            vec!["2".to_string(), "Bob".to_string()],
        ];
        let widths = vec![2, 5];
        DbResult::render_data_rows(&mut output, &display_rows, &widths);
        // Exact contract: each row prefixed by "\n ", cells left-padded to their widths,
        // separated by " | ". "1" pads to "1 ", "Alice" fills width 5 exactly.
        // "2" pads to "2 ", "Bob" pads to "Bob  ".
        assert_eq!(output, "\n 1  | Alice\n 2  | Bob  ");
    }

    #[test]
    fn test_diff_result_ensure_rendered_produces_summary_fallback() {
        // When `rendered` is empty (e.g., after deserialization that strips the
        // rendered field), `ensure_rendered` produces a *lossy* summary: only
        // file paths, statuses, and region counts -- not the full diff content.
        // This is intentional: the rendered field is the source of truth; the
        // fallback exists solely to provide a human-readable overview.
        let mut result = DiffResult::new(
            vec![
                DiffFileEntry {
                    path: "src/main.rs".to_string(),
                    status: DiffFileStatus::Modified,
                    changed_regions: 3,
                    patch: None,
                },
                DiffFileEntry {
                    path: "src/lib.rs".to_string(),
                    status: DiffFileStatus::Added,
                    changed_regions: 1,
                    patch: None,
                },
            ],
            String::new(), // simulate empty rendered field
        );

        result.ensure_rendered();
        let output = result.as_ref();

        // Summary header
        assert!(
            output.starts_with("2 files changed"),
            "expected summary header, got: {output}"
        );
        // Per-file entries with status and region counts
        assert!(
            output.contains("src/main.rs (modified, 3 regions)"),
            "expected main.rs entry, got: {output}"
        );
        assert!(
            output.contains("src/lib.rs (added, 1 regions)"),
            "expected lib.rs entry, got: {output}"
        );
        // Intentionally does NOT contain actual diff hunks -- this is the lossy
        // nature of the fallback.
        assert!(
            !output.contains('+') && !output.contains('-'),
            "fallback should not contain diff markers"
        );
    }

    // ========================================================================
    // FileResult tests
    // ========================================================================

    #[test]
    fn test_file_result_display_basic() {
        let result = FileResult::new(
            "find".to_string(),
            5,
            5,
            vec![
                "./src/main.rs".to_string(),
                "./src/lib.rs".to_string(),
                "./Cargo.toml".to_string(),
                "./README.md".to_string(),
                "./Makefile".to_string(),
            ],
            None,
        );
        let output = format!("{result}");
        // Fix F: no truncation (shown==total) → plain count, not ratio.
        assert!(
            output.starts_with("find 5"),
            "header must be 'find 5': {output:?}"
        );
        assert!(
            !output.starts_with("find 5/5"),
            "N/N tautology header must be gone (Fix F): {output:?}"
        );
        assert!(output.contains(" ./src/main.rs"));
        assert!(output.contains(" ./Cargo.toml"));
    }

    #[test]
    fn test_file_result_display_with_footer() {
        let result = FileResult::new(
            "find".to_string(),
            200,
            100,
            (0..100).map(|i| format!("./path/file{i}.rs")).collect(),
            Some("... and 100 more".to_string()),
        );
        let output = format!("{result}");
        assert!(output.contains("find 100/200"));
        assert!(output.contains("... and 100 more"));
    }

    #[test]
    fn test_file_result_serde_roundtrip() {
        let original = FileResult::new(
            "ls".to_string(),
            3,
            3,
            vec![
                "a.txt".to_string(),
                "b.txt".to_string(),
                "c.txt".to_string(),
            ],
            None,
        );
        let json = serde_json::to_string(&original).unwrap();
        let mut deserialized: FileResult = serde_json::from_str(&json).unwrap();
        deserialized.ensure_rendered();
        assert_eq!(deserialized.tool, "ls");
        assert_eq!(deserialized.total_count, 3);
        assert!(!deserialized.as_ref().is_empty());
    }

    #[test]
    fn test_file_result_ensure_rendered() {
        let mut result = FileResult {
            tool: "rg".to_string(),
            total_count: 2,
            shown_count: 2,
            entries: vec!["src/a.rs".to_string(), "src/b.rs".to_string()],
            footer: None,
            rendered: String::new(),
        };
        result.ensure_rendered();
        assert!(!result.rendered.is_empty());
        // Fix F: shown_count==total_count → plain count header.
        assert!(
            result.rendered.contains("rg 2"),
            "header must contain 'rg 2': {:?}",
            result.rendered
        );
        assert!(
            !result.rendered.contains("rg 2/2"),
            "N/N tautology must be gone (Fix F): {:?}",
            result.rendered
        );
    }

    #[test]
    fn test_file_result_empty_entries() {
        let result = FileResult::new("find".to_string(), 0, 0, vec![], None);
        let output = format!("{result}");
        // Fix F: 0/0 is a tautology → plain count "find 0".
        assert!(
            output.contains("find 0"),
            "header must be 'find 0': {output:?}"
        );
        assert!(
            !output.contains("find 0/0"),
            "N/N tautology must be gone (Fix F): {output:?}"
        );
    }

    // ========================================================================
    // Fix F: header format — no ratio when not truncated
    // ========================================================================

    /// Fix F (fix/rewrite-hook-falseneg): when all results are shown
    /// (shown_count == total_count), the header must NOT emit `N/N` —
    /// show just `N` instead.  `N/N` is a tautology that adds noise.
    #[test]
    fn fix_f_no_ratio_header_when_not_truncated() {
        let result = FileResult::new("grep".to_string(), 7, 7, vec!["entry".to_string()], None);
        let output = format!("{result}");
        assert!(
            output.starts_with("grep 7"),
            "header must start with 'grep 7': {output:?}"
        );
        assert!(
            !output.starts_with("grep 7/7"),
            "N/N ratio header must be absent (Fix F): {output:?}"
        );
    }

    /// Fix F: when truncation DID occur (shown_count < total_count),
    /// the ratio header MUST still be emitted so the agent knows output
    /// was capped.
    #[test]
    fn fix_f_ratio_header_present_when_truncated() {
        let result = FileResult::new(
            "ls".to_string(),
            342, // total
            50,  // shown
            (0..50).map(|i| format!("file{i}")).collect(),
            Some("... and 292 more".to_string()),
        );
        let output = format!("{result}");
        assert!(
            output.starts_with("ls 50/342"),
            "truncated header must show ratio 50/342: {output:?}"
        );
    }

    // ========================================================================
    // LogResult tests
    // ========================================================================

    #[test]
    fn test_log_result_display_default() {
        let entries = vec![
            LogEntry {
                level: Some("ERROR".to_string()),
                message: "connection refused".to_string(),
                count: 47,
                ..Default::default()
            },
            LogEntry {
                level: Some("INFO".to_string()),
                message: "request completed".to_string(),
                count: 312,
                ..Default::default()
            },
        ];
        let result = LogResult::new(4281, 87, 0, 3194, entries, false);
        let output = format!("{result}");
        assert!(output.contains("4281 lines"));
        assert!(output.contains("87 unique"));
        assert!(output.contains("3194 duplicates removed"));
        assert!(output.contains("ERROR: connection refused (\u{d7}47)"));
        assert!(output.contains("INFO: request completed (\u{d7}312)"));
    }

    #[test]
    fn test_log_result_display_debug_hidden() {
        let entries = vec![LogEntry {
            level: Some("ERROR".to_string()),
            message: "connection refused".to_string(),
            count: 47,
            ..Default::default()
        }];
        let result = LogResult::new(4281, 87, 847, 3194, entries, false);
        let output = format!("{result}");
        assert!(output.contains("847 debug lines hidden"));
        assert!(output.contains("skim log --debug-only"));
    }

    #[test]
    fn test_log_result_display_debug_only() {
        let entries = vec![LogEntry {
            level: Some("DEBUG".to_string()),
            message: "cache miss for key=user:123".to_string(),
            count: 203,
            ..Default::default()
        }];
        let result = LogResult::new(847, 1, 847, 846, entries, true);
        let output = format!("{result}");
        assert!(output.starts_with("debug: 847 lines"));
        assert!(!output.contains("debug lines hidden"));
        assert!(output.contains("DEBUG: cache miss for key=user:123 (\u{d7}203)"));
    }

    #[test]
    fn test_log_result_serde_roundtrip() {
        let entries = vec![LogEntry {
            level: Some("WARN".to_string()),
            message: "retrying".to_string(),
            count: 5,
            ..Default::default()
        }];
        let original = LogResult::new(100, 10, 0, 90, entries, false);
        let json = serde_json::to_string(&original).unwrap();
        let mut deserialized: LogResult = serde_json::from_str(&json).unwrap();
        deserialized.ensure_rendered();
        assert_eq!(deserialized.total_lines, 100);
        assert!(!deserialized.as_ref().is_empty());
    }

    #[test]
    fn test_log_result_ensure_rendered() {
        let mut result = LogResult {
            total_lines: 50,
            unique_messages: 5,
            debug_hidden: 0,
            deduplicated_count: 45,
            entries: vec![],
            debug_only: false,
            times_left_out: false,
            stack_frames_elided: 0,
            rendered: String::new(),
        };
        result.ensure_rendered();
        assert!(!result.rendered.is_empty());
        assert!(result.rendered.contains("50 lines"));
    }

    #[test]
    fn test_log_result_no_level_entry() {
        let entries = vec![LogEntry {
            level: None,
            message: "plain message".to_string(),
            count: 1,
            ..Default::default()
        }];
        let result = LogResult::new(1, 1, 0, 0, entries, false);
        let output = format!("{result}");
        assert!(output.contains(" plain message"));
        assert!(!output.contains('['));
    }

    // ========================================================================
    // ShowCommitResult tests (#132)
    // ========================================================================

    #[test]
    fn test_show_commit_result_display_basic() {
        let files = vec![DiffFileEntry {
            path: "src/main.rs".to_string(),
            status: DiffFileStatus::Modified,
            changed_regions: 2,
            patch: None,
        }];
        let result = ShowCommitResult::new(
            "abc1234567".to_string(),
            "Alice <alice@example.com>".to_string(),
            "2024-01-15 10:00:00 +0000".to_string(),
            "feat: add feature".to_string(),
            String::new(),
            None,
            files,
            "diff content here",
        );
        let output = format!("{result}");
        // Hash is truncated to 7 chars
        assert!(output.contains("abc1234"), "hash must appear: {output}");
        assert!(
            output.contains("Alice <alice@example.com>"),
            "author must appear: {output}"
        );
        assert!(
            output.contains("feat: add feature"),
            "subject must appear: {output}"
        );
        assert!(
            output.contains("diff content here"),
            "diff must appear: {output}"
        );
    }

    #[test]
    fn test_show_commit_result_short_hash() {
        // Hash shorter than 7 chars must not panic; used as-is.
        let result = ShowCommitResult::new(
            "abc".to_string(),
            "Bob".to_string(),
            "2024-01-15".to_string(),
            "short hash commit".to_string(),
            String::new(),
            None,
            vec![],
            "",
        );
        let output = format!("{result}");
        assert!(output.contains("abc"), "short hash must appear: {output}");
    }

    #[test]
    fn test_show_commit_result_files_changed_field() {
        let files = vec![
            DiffFileEntry {
                path: "a.rs".to_string(),
                status: DiffFileStatus::Added,
                changed_regions: 1,
                patch: None,
            },
            DiffFileEntry {
                path: "b.rs".to_string(),
                status: DiffFileStatus::Deleted,
                changed_regions: 3,
                patch: None,
            },
        ];
        let result = ShowCommitResult::new(
            "deadbeef".to_string(),
            "Carol".to_string(),
            "2024-01-16".to_string(),
            "fix: remove b".to_string(),
            String::new(),
            None,
            files,
            "",
        );
        assert_eq!(
            result.files_changed, 2,
            "files_changed must equal files.len()"
        );
    }

    #[test]
    fn test_show_commit_result_serialize_deserialize() {
        let files = vec![DiffFileEntry {
            path: "src/lib.rs".to_string(),
            status: DiffFileStatus::Modified,
            changed_regions: 5,
            patch: None,
        }];
        let original = ShowCommitResult::new(
            "cafebabe".to_string(),
            "Dave <dave@example.com>".to_string(),
            "2024-02-01 12:00:00 +0000".to_string(),
            "refactor: clean up".to_string(),
            String::new(),
            None,
            files,
            "the diff body",
        );
        let json = serde_json::to_string(&original).unwrap();
        let mut deserialized: ShowCommitResult = serde_json::from_str(&json).unwrap();

        // Scalar fields survive round-trip.
        assert_eq!(deserialized.hash, original.hash);
        assert_eq!(deserialized.author, original.author);
        assert_eq!(deserialized.date, original.date);
        assert_eq!(deserialized.subject, original.subject);
        assert_eq!(deserialized.files_changed, original.files_changed);
        assert_eq!(deserialized.files.len(), original.files.len());
        // rendered is not serialized; ensure_rendered produces a lossy summary
        // (no diff body since diff_output is not stored in the struct).
        deserialized.ensure_rendered();
        assert!(
            !deserialized.as_ref().is_empty(),
            "rendered must be populated after ensure_rendered"
        );
        assert!(
            deserialized.as_ref().contains("cafebab"),
            "short hash must appear"
        );
        assert!(deserialized.as_ref().contains("Dave"), "author must appear");
        assert!(
            deserialized.as_ref().contains("refactor: clean up"),
            "subject must appear"
        );
    }

    #[test]
    fn test_show_commit_result_ensure_rendered_recomputes_when_empty() {
        // Simulate deserialization that strips `rendered` (e.g., consumer
        // writes their own JSON without that private field).
        let mut result = ShowCommitResult {
            hash: "1234567890ab".to_string(),
            author: "Eve".to_string(),
            date: "2024-03-01".to_string(),
            subject: "chore: cleanup".to_string(),
            body: String::new(),
            parents: None,
            files_changed: 1,
            files: vec![DiffFileEntry {
                path: "src/foo.rs".to_string(),
                status: DiffFileStatus::Modified,
                changed_regions: 4,
                patch: None,
            }],
            rendered: String::new(),
        };
        assert_eq!(result.as_ref(), "", "rendered must start empty");

        result.ensure_rendered();

        let output = result.as_ref();
        assert!(!output.is_empty(), "ensure_rendered must populate rendered");
        assert!(
            output.contains("1234567"),
            "short hash must appear: {output}"
        );
        assert!(output.contains("Eve"), "author must appear: {output}");
        assert!(
            output.contains("chore: cleanup"),
            "subject must appear: {output}"
        );
        assert!(
            output.contains("src/foo.rs"),
            "file path must appear: {output}"
        );
    }

    #[test]
    fn test_show_commit_result_ensure_rendered_empty_diff() {
        // Empty diff and files list — no panic, minimal output.
        let mut result = ShowCommitResult::new(
            "aabbccd".to_string(),
            "Frank".to_string(),
            "2024-04-01".to_string(),
            "docs: update readme".to_string(),
            String::new(),
            None,
            vec![],
            "",
        );
        // rendered is set by new() even with empty diff.
        assert!(!result.as_ref().is_empty(), "non-empty diff still renders");
        // Calling ensure_rendered when already populated is a no-op.
        let before = result.as_ref().to_string();
        result.ensure_rendered();
        assert_eq!(
            result.as_ref(),
            before,
            "ensure_rendered must not overwrite existing rendered"
        );
    }

    #[test]
    fn test_show_commit_result_date_is_json_only() {
        // date must appear in JSON but not in the text render.
        let result = ShowCommitResult::new(
            "fedcba9".to_string(),
            "Grace".to_string(),
            "2024-05-15 09:30:00 +0000".to_string(),
            "test: add coverage".to_string(),
            String::new(),
            None,
            vec![],
            "",
        );
        let text = result.to_string();
        assert!(
            !text.contains("2024-05-15"),
            "date must NOT appear in text render (JSON-only): {text}"
        );
        let json = serde_json::to_string(&result).unwrap();
        assert!(
            json.contains("2024-05-15"),
            "date MUST appear in JSON output: {json}"
        );
    }

    // AD-GIT-8 tests: body and parents preservation
    #[test]
    fn test_show_commit_result_body_in_render() {
        let result = ShowCommitResult::new(
            "abc1234567".to_string(),
            "Alice".to_string(),
            "2026-04-11".to_string(),
            "feat: multi-paragraph".to_string(),
            "Paragraph 1 of body.\n\nParagraph 2 of body.".to_string(),
            None,
            vec![],
            "",
        );
        let text = result.to_string();
        assert!(
            text.contains("Paragraph 1 of body."),
            "body paragraph 1 must appear: {text}"
        );
        assert!(
            text.contains("Paragraph 2 of body."),
            "body paragraph 2 must appear: {text}"
        );
    }

    #[test]
    fn test_show_commit_result_empty_body_no_trailing_newlines() {
        let result = ShowCommitResult::new(
            "abc1234".to_string(),
            "Bob".to_string(),
            "2026-04-11".to_string(),
            "fix: subject only".to_string(),
            String::new(),
            None,
            vec![],
            "",
        );
        let text = result.to_string();
        // Subject-only commits must not have trailing blank lines (compact output).
        assert!(!text.ends_with("\n\n"), "no trailing blank lines: {text:?}");
    }

    #[test]
    fn test_show_commit_result_parents_in_render() {
        let result = ShowCommitResult::new(
            "fedcba9".to_string(),
            "Merger".to_string(),
            "2026-04-11".to_string(),
            "Merge pull request #42".to_string(),
            String::new(),
            Some("abc123 def456 fed321".to_string()),
            vec![],
            "",
        );
        let text = result.to_string();
        assert!(
            text.contains("Merge: abc123 def456 fed321"),
            "parents must appear as Merge: line: {text}"
        );
    }

    #[test]
    fn test_show_commit_result_parents_before_summary() {
        let result = ShowCommitResult::new(
            "cafebabe".to_string(),
            "Merger".to_string(),
            "2026-04-11".to_string(),
            "Merge feature branch".to_string(),
            String::new(),
            Some("aaa111 bbb222".to_string()),
            vec![],
            "",
        );
        let text = result.to_string();
        let merge_pos = text.find("Merge:").unwrap();
        let summary_pos = text.find('\u{2014}').unwrap();
        assert!(
            merge_pos < summary_pos,
            "Merge: line must appear before summary em-dash: {text}"
        );
    }
}

// ============================================================================
// ShowCommitResult types (#132)
// ============================================================================

/// Result of `skim git show <hash>` (commit mode).
///
/// Follows the same pattern as `DiffResult`: a pre-rendered `String` is stored
/// so JSON and text consumers share the same rendering logic. Files are
/// represented as [`DiffFileEntry`] — the same type used by `DiffResult` — to
/// keep the JSON shape consistent across all diff-bearing results.
///
/// # Field visibility
///
/// The `date` field is serialized to JSON but intentionally omitted from the
/// text render: the single-line summary (`<hash> <author> — <subject>`) is
/// already compact; callers that need the full date should use `--json`.
///
/// # AD-GIT-8 (2026-04-11) — body and parents
///
/// `body` stores the full multi-paragraph commit message below the subject
/// line. It is appended to the text render only when non-empty, keeping
/// subject-only commits compact. `parents` captures the tail of `Merge: `
/// header lines; when present it is rendered as `Merge: {parents}` on a
/// dedicated line before the summary, matching `git show` output order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ShowCommitResult {
    /// Short commit hash (first 7 characters).
    pub(crate) hash: String,
    /// Author string (name + email).
    pub(crate) author: String,
    /// Commit date (JSON-only; omitted from text render for terseness).
    pub(crate) date: String,
    /// Commit subject (first line of commit message).
    pub(crate) subject: String,
    /// Full commit message body below the subject line (empty for subject-only commits).
    ///
    /// # AD-GIT-8 (2026-04-11)
    /// Preserved verbatim with 4-space indent stripped. Appended to text render
    /// as `\n{body}` only when non-empty.
    #[serde(default)]
    pub(crate) body: String,
    /// Merge parent hashes, when present (e.g. `"abc123 def456"`).
    ///
    /// # AD-GIT-8 (2026-04-11)
    /// Rendered as `Merge: {parents}\n` before the summary line in text output.
    /// Octopus merges store all parent hashes space-separated in one string.
    #[serde(default)]
    pub(crate) parents: Option<String>,
    /// Number of files changed (mirrors `files.len()` for quick JSON access).
    #[serde(default)]
    pub(crate) files_changed: usize,
    /// Files changed in this commit.
    pub(crate) files: Vec<DiffFileEntry>,
    #[serde(default, skip_serializing)]
    rendered: String,
}

impl ShowCommitResult {
    /// Create a new `ShowCommitResult` with pre-computed rendered output.
    ///
    /// # AD-GIT-8 (2026-04-11)
    /// `body` and `parents` are new required parameters. `parents` renders as
    /// `Merge: {parents}\n` before the summary line. `body` renders as
    /// `\n{body}` after the summary only when non-empty.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        hash: String,
        author: String,
        date: String,
        subject: String,
        body: String,
        parents: Option<String>,
        files: Vec<DiffFileEntry>,
        diff_output: &str,
    ) -> Self {
        let files_changed = files.len();
        let rendered = Self::render(
            &hash,
            &author,
            &subject,
            &body,
            parents.as_deref(),
            diff_output,
        );
        Self {
            hash,
            author,
            date,
            subject,
            body,
            parents,
            files_changed,
            files,
            rendered,
        }
    }

    /// Render the commit result to a human-readable string.
    ///
    /// # AD-GIT-8 (2026-04-11)
    /// - `parents` (when `Some`) is prepended as `Merge: {parents}\n` before the summary.
    /// - `body` (when non-empty) is appended as `\n{body}` after the summary.
    /// - Empty body produces no trailing newlines, keeping subject-only commits compact.
    fn render(
        hash: &str,
        author: &str,
        subject: &str,
        body: &str,
        parents: Option<&str>,
        diff_output: &str,
    ) -> String {
        use std::fmt::Write;
        let short = hash.get(..7).unwrap_or(hash);
        let mut output = String::new();
        if let Some(p) = parents {
            let _ = writeln!(output, "Merge: {p}");
        }
        let _ = write!(output, "{short} {author} \u{2014} {subject}");
        if !body.is_empty() {
            let _ = write!(output, "\n{body}");
        }
        if !diff_output.is_empty() {
            let _ = write!(output, "\n{diff_output}");
        }
        output
    }

    /// Consume `self` and return the pre-rendered text, avoiding a clone.
    ///
    /// Prefer this over `to_string()` at call sites that own the result and do
    /// not need the other fields afterwards.  The `Display` impl re-runs a
    /// `write!` through the formatter, which allocates; this method is zero-copy.
    pub(crate) fn into_rendered(self) -> String {
        self.rendered
    }

    /// Recompute `rendered` if empty (e.g. after JSON deserialization that
    /// stripped the field).  Produces a lossy summary — file paths, statuses,
    /// and region counts — because the original diff body is not stored.
    ///
    /// # AD-GIT-8 (2026-04-11)
    /// Respects `parents` (prepends `Merge: {parents}\n`) and `body` (appends
    /// when non-empty) for consistency with `render()`.
    pub(crate) fn ensure_rendered(&mut self) {
        if self.rendered.is_empty() {
            use std::fmt::Write;
            let short = self.hash.get(..7).unwrap_or(&self.hash);
            let mut output = String::new();
            if let Some(p) = &self.parents {
                let _ = writeln!(output, "Merge: {p}");
            }
            let _ = write!(
                output,
                "{short} {} \u{2014} {} [{} files]",
                self.author, self.subject, self.files_changed
            );
            for file in &self.files {
                let _ = write!(
                    output,
                    "\n {} ({}, {} regions)",
                    file.path, file.status, file.changed_regions
                );
                // D3 (issue #510): if the patch body is present, append it so
                // the rendered view is a faithful reconstruction, not just a
                // stat summary.
                if let Some(patch) = &file.patch
                    && !patch.is_empty()
                {
                    let _ = write!(output, "\n{patch}");
                }
            }
            if !self.body.is_empty() {
                let _ = write!(output, "\n{}", self.body);
            }
            self.rendered = output;
        }
    }
}

impl AsRef<str> for ShowCommitResult {
    fn as_ref(&self) -> &str {
        &self.rendered
    }
}

impl fmt::Display for ShowCommitResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.rendered)
    }
}
