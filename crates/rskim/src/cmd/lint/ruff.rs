//! Ruff linter parser with three-tier degradation (#104).
//!
//! Executes `ruff check` and parses the output into a structured `LintResult`.
//!
//! Three tiers:
//! - **Tier 1 (Full)**: the text of ruff with only known lines, or the JSON array of a
//!   caller or a config file that asks for it (`--output-format json`)
//! - **Tier 2 (Degraded)**: findings next to lines that skim does not know
//! - **Tier 3 (Passthrough)**: Raw stdout+stderr concatenation
//!
//! # AD-LINT-20 (2026-04-15) — check/format split for ruff
//!
//! `ruff check` and `ruff format --check` produce structured check output.
//! `ruff format` (without `--check`) reformats files and emits `Would reformat: <path>`
//! lines followed by a summary. These are handled by separate `run_check` and
//! `run_format` paths dispatched via `is_format_mode`.

use std::sync::LazyLock;

use regex::Regex;

use crate::output::ParseResult;
use crate::output::canonical::{LintIssue, LintResult, LintSeverity, ReportsFailure};
use crate::runner::CommandOutput;

use super::run_linter;
use super::{Finding, combine_stdout_stderr, group_issues, group_report, report_of_findings};
use crate::analytics::CommandType;
use crate::cmd::ToolRunConfig;

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "ruff",
    env_overrides: &[("NO_COLOR", "1")],
    install_hint: "Install ruff: pip install ruff",
    family: "lint",
    skip_ansi_strip: false,
    command_type: CommandType::Lint,
    expected_exit_codes: &[1],
    forward_stderr: false,
    skip_net_savings_guard: false,
    // A clean run of ruff check prints one short line, and skim the same line.
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

// Static regex patterns compiled once via LazyLock.
/// `a.py:1:8: F401 [*] ...`
static RE_RUFF_CONCISE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+?):(\d+):(\d+): ([A-Z]+\d+) (.+)$").unwrap());

/// `F401 [*] ...`: a finding of the format `full`.
static RE_RUFF_TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([A-Z]+\d+) (.+)$").unwrap());

/// ` --> a.py:1:8`
static RE_RUFF_PLACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ *--> (.+):(\d+):(\d+)$").unwrap());

/// The lines of the format `full` that a view leaves out: `1 | import os`, `  | ^^` and
/// `help: Remove unused import`.
static RE_RUFF_SOURCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?: *(\d*) \|(?: .*)?|help: .*)$").unwrap());

/// ` ::: a.py:1:5`: a second place of a finding. Its source lines follow.
static RE_RUFF_SECOND_PLACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ *::: (.+):(\d+):\d+$").unwrap());

/// `  |      -  ^`: the mark of a second place, and then the mark of the finding.
static RE_RUFF_BOTH_MARKS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ *\| +-+ +\^").unwrap());

/// `  |     ^^ label`: the marks below the line of a finding.
static RE_RUFF_MARKS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ *\| +\^+(?: .*)?$").unwrap());

static RE_RUFF_TOTAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Found (\d+) errors?\.$").unwrap());

/// What `--fix` can change.
static RE_RUFF_FIXES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:\[\*\] \d+ fixable with|No fixes available \().*").unwrap());

/// AD-LINT-20 (2026-04-15) — check/format split: `ruff format` "Would reformat: <path>" line.
static RE_RUFF_FORMAT_WOULD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Would reformat:\s+(.+)$").unwrap());

/// AD-LINT-20 (2026-04-15) — check/format split: `ruff format` pass summary line.
///
/// Matches both `"5 files already formatted"` and `"3 files left unchanged"`.
static RE_RUFF_FORMAT_UNCHANGED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+) files? (?:already formatted|left unchanged)").unwrap());

/// `2 files would be reformatted, 3 files already formatted`
static RE_RUFF_FORMAT_TOTALS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\d+ files? would be reformatted(?:, \d+ files? (?:already formatted|left unchanged))?$",
    )
    .unwrap()
});

/// Returns true when the first user argument is `"format"`.
///
/// This distinguishes `ruff format [--check] ...` from `ruff check ...`.
fn is_format_mode(args: &[String]) -> bool {
    args.first().is_some_and(|a| a == "format")
}

pub(crate) const PARSED_SUBCOMMANDS: &[&str] = &["check", "format"];
pub(crate) const UNPARSED_SUBCOMMANDS: &[&str] = &[
    "analyze", "clean", "config", "help", "linter", "rule", "server", "version",
];

/// Run `skim ruff [args...]`.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    if super::needs_raw_subcommand(args, PARSED_SUBCOMMANDS, UNPARSED_SUBCOMMANDS) {
        crate::cmd::run_raw_passthrough(CONFIG.program, args, &[])
    } else if is_format_mode(args) {
        run_format(args, ctx)
    } else {
        run_check(args, ctx)
    }
}

// ============================================================================
// Check mode (existing behaviour, unchanged)
// ============================================================================

fn run_check(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    // Strip the consumed "check" subcommand so that stdin is detected when no
    // file args remain (e.g., `cat output.txt | skim ruff check`).
    // `prepare_check_args` re-injects "check" unconditionally when absent.
    let starts_with_check = args.first().is_some_and(|a| a == "check");
    let remaining: Vec<String> = args
        .iter()
        .skip(if starts_with_check { 1 } else { 0 })
        .cloned()
        .collect();
    run_linter(
        CONFIG,
        &remaining,
        ctx,
        prepare_check_args,
        parse_check_impl,
    )
}

/// Ensure "check" subcommand is present. Ruff runs with no other argument than the typed
/// ones, so its text is there if the view is not clearly shorter.
fn prepare_check_args(cmd_args: &mut Vec<String>) {
    if cmd_args.first().is_none_or(|a| a != "check") {
        cmd_args.insert(0, "check".to_string());
    }
}

/// Three-tier parse function for ruff check output.
pub(crate) fn parse_check_impl(output: &CommandOutput) -> ParseResult<LintResult> {
    if let Some(result) = try_parse_json(&output.stdout) {
        return ParseResult::Full(result);
    }

    // The stderr of the run shows next to the view, so the view has no part of it.
    if let Some(result) = try_parse_text(&output.stdout) {
        return if result.is_complete() {
            ParseResult::Full(result)
        } else {
            let reason = "ruff: the text has lines that skim does not know";
            ParseResult::Degraded(result, vec![reason.to_string()])
        };
    }

    ParseResult::Passthrough(combine_stdout_stderr(output).into_owned())
}

// ============================================================================
// Format mode (AD-LINT-20)
// ============================================================================

fn run_format(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    // Strip the consumed "format" subcommand so that stdin is detected when no
    // file args remain (e.g., `cat output.txt | skim ruff format`).
    // `prepare_format_args` re-injects "format" for binary execution.
    let remaining: Vec<String> = args.iter().skip(1).cloned().collect();
    run_linter(
        CONFIG,
        &remaining,
        ctx,
        prepare_format_args,
        parse_format_impl,
    )
}

/// Re-inject the `format` subcommand stripped by `run_format`.
///
/// When `ruff format` is executed as a binary, `format` must be the first
/// argument. We strip it before `run_linter` to allow stdin detection, then
/// restore it here.
fn prepare_format_args(cmd_args: &mut Vec<String>) {
    if cmd_args.first().is_none_or(|a| a != "format") {
        cmd_args.insert(0, "format".to_string());
    }
}

/// Three-tier parse for `ruff format [--check]` output.
///
/// # AD-LINT-20 (2026-04-15) — ruff format output parsing
///
/// `ruff format --check` prints:
/// ```text
/// Would reformat: src/main.py
/// 2 files would be reformatted, 3 files left unchanged
/// ```
///
/// `ruff format` (apply mode) may print the same lines on a dry-run check but
/// in apply mode it just reformats silently. Either way we parse the output.
///
/// Exit 0 with empty stdout = all files already formatted → `{tool} OK (N files formatted)`.
fn parse_format_impl(output: &CommandOutput) -> ParseResult<LintResult> {
    let combined = combine_stdout_stderr(output);

    // Tier 1: look for "Would reformat:" lines or well-known summary patterns
    if let Some(result) = try_parse_format_structured(&combined) {
        return ParseResult::Full(result);
    }

    // Empty output on exit 0 = already formatted, nothing to do
    if output.exit_code == Some(0) && combined.trim().is_empty() {
        return ParseResult::Full(LintResult::formatted("ruff".to_string(), 0));
    }

    // Tier 2: regex on the combined text
    if let Some(result) = try_parse_format_regex(&combined) {
        return ParseResult::Degraded(
            result,
            vec!["ruff: format structured parse failed, using regex".to_string()],
        );
    }

    ParseResult::Passthrough(combined.into_owned())
}

// ============================================================================
// Shared helper (format mode)
// ============================================================================

/// Collect `Would reformat: <path>` issues from `ruff format [--check]` output.
///
/// Shared by both Tier 1 and Tier 2 format parsers. Tier 1 guards entry with
/// sentinel-string checks; Tier 2 calls this directly.
fn collect_format_issues(text: &str) -> Vec<LintIssue> {
    text.lines()
        .filter_map(|line| RE_RUFF_FORMAT_WOULD.captures(line))
        .map(|caps| LintIssue {
            file: caps[1].trim().to_string(),
            line: 0,
            rule: "formatting".to_string(),
            message: "would be reformatted".to_string(),
            severity: LintSeverity::Warning,
        })
        .collect()
}

// ============================================================================
// Format mode parsers
// ============================================================================

/// Tier 1: structured parse of `ruff format [--check]` output.
fn try_parse_format_structured(text: &str) -> Option<LintResult> {
    // If there's no recognisable ruff format output, bail
    let has_would = text.contains("Would reformat:");
    let has_summary = text.contains("already formatted")
        || text.contains("reformatted")
        || text.contains("left unchanged");

    if !has_would && !has_summary {
        return None;
    }

    let issues = collect_format_issues(text);

    // Check if this is a pure "all already formatted" pass
    if issues.is_empty() {
        // Try to extract file count from summary
        for line in text.lines() {
            if let Some(caps) = RE_RUFF_FORMAT_UNCHANGED.captures(line) {
                let n: usize = caps[1].parse().unwrap_or(0);
                return Some(LintResult::formatted("ruff".to_string(), n));
            }
        }
        // Summary but no count found — still a pass
        if has_summary {
            return Some(LintResult::formatted("ruff".to_string(), 0));
        }
        return None;
    }

    let knows_each_line = text.lines().all(|line| {
        line.trim().is_empty()
            || RE_RUFF_FORMAT_WOULD.is_match(line)
            || RE_RUFF_FORMAT_TOTALS.is_match(line)
    });
    Some(group_report("ruff", issues, knows_each_line))
}

/// Tier 2: regex fallback for `ruff format` output.
///
/// Defense-in-depth path: invoked only when Tier 1 sentinels are absent but
/// `Would reformat:` lines exist (e.g., partial/truncated output). Returns 0
/// unchanged files on a bare summary line rather than the full count, because
/// without sentinels we cannot reliably distinguish unchanged from reformatted.
fn try_parse_format_regex(text: &str) -> Option<LintResult> {
    let issues = collect_format_issues(text);

    if issues.is_empty() {
        // Check for standalone unchanged summary
        for line in text.lines() {
            if RE_RUFF_FORMAT_UNCHANGED.is_match(line) {
                return Some(LintResult::formatted("ruff".to_string(), 0));
            }
        }
        return None;
    }

    Some(group_issues("ruff", issues))
}

// ============================================================================
// Tier 1: JSON parsing (check mode)
// ============================================================================

/// Parse ruff JSON output format.
///
/// Ruff `--output-format json` produces an array:
/// ```json
/// [{"code": "F401", "message": "...", "filename": "...", "location": {"row": 1}}]
/// ```
fn try_parse_json(stdout: &str) -> Option<LintResult> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(stdout.trim()).ok()?;

    // An empty array is valid — means clean run
    let mut findings: Vec<Finding> = Vec::new();

    for entry in &arr {
        // Older versions give a syntax error the code `null`.
        let code = entry
            .get("code")
            .and_then(|v| v.as_str())
            .unwrap_or("invalid-syntax");
        let Some(message) = entry.get("message").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(filename) = entry.get("filename").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(location) = entry.get("location") else {
            continue;
        };
        let Some(row) = location.get("row").and_then(|v| v.as_u64()) else {
            continue;
        };

        let issue = LintIssue {
            file: filename.to_string(),
            line: u32::try_from(row).unwrap_or(u32::MAX),
            rule: code.to_string(),
            message: message.to_string(),
            // Ruff issues are all errors by default (no severity field)
            severity: LintSeverity::Error,
        };
        let column = location.get("column").and_then(|v| v.as_u64());
        findings.push(Finding {
            issue,
            column: column.unwrap_or(0),
        });
    }

    let reads_all = findings.len() == arr.len();
    // The report also has the changes that `--fix` makes.
    Some(report_of_findings("ruff", findings, reads_all).whole_list_if(false))
}

// ============================================================================
// The text of the formats `full` and `concise` (check mode)
// ============================================================================

/// Parse the text of ruff. The default format `full` has the place below the message:
///
/// ```text
/// F401 [*] `os` imported but unused
///  --> a.py:1:8
///   |
/// 1 | import os
///   |        ^^
///   |
/// help: Remove unused import: `os`
/// ```
///
/// The format `concise` has one line: `a.py:1:8: F401 [*] ...`. The report is complete if
/// each line has a known form at its place and ruff counts the same findings. A message can
/// have more lines, and each of them can look like another part of the report. So source
/// lines and `help:` are known only below the place of a finding, and the notes about `--fix`
/// only below the total.
///
/// A file that ruff can not parse gives a finding without a code. That line is not a known
/// form, because the source line below it shows the error.
fn try_parse_text(text: &str) -> Option<LintResult> {
    let mut findings: Vec<Finding> = Vec::new();
    let mut notes = Vec::new();
    let mut total = None;
    let mut title: Option<(&str, &str)> = None;
    let mut source: Option<SourceLines> = None;
    let mut knows_each_line = true;
    let mut hides_a_line = false;

    let finding = |code: &str, message: &str, place: [&str; 3]| {
        let [file, line, column] = place;
        let issue = LintIssue {
            file: file.to_string(),
            line: line.parse().unwrap_or(0),
            rule: code.to_string(),
            message: message.to_string(),
            // Ruff issues are all errors by default (no severity field)
            severity: LintSeverity::Error,
        };
        let column = column.parse().unwrap_or(0);
        Finding { issue, column }
    };
    for line in text.lines().map(str::trim_end) {
        let place = RE_RUFF_PLACE.captures(line).map(|caps| caps.extract().1);
        if let (Some((code, message)), Some(place)) = (title, place) {
            findings.push(finding(code, message, place));
            title = None;
            source = Some(SourceLines::default());
            continue;
        }
        // The place comes in the next line after a title.
        knows_each_line &= title.is_none();
        title = None;
        if line.is_empty() {
            knows_each_line &= source.take().is_none_or(|source| source.has_the_place());
        } else if let (Some(source), Some(finding)) = (&mut source, findings.last_mut()) {
            knows_each_line &= source.read(line, finding);
            hides_a_line = true;
        } else if total.is_some() {
            knows_each_line &= RE_RUFF_FIXES.is_match(line);
            notes.push(line.to_string());
        } else if let Some(caps) = RE_RUFF_TITLE.captures(line) {
            let (_, [code, message]) = caps.extract();
            title = Some((code, message));
        } else if let Some(caps) = RE_RUFF_CONCISE.captures(line) {
            let (_, [file, row, column, code, message]) = caps.extract();
            findings.push(finding(code, message, [file, row, column]));
        } else if let Some(caps) = RE_RUFF_TOTAL.captures(line) {
            total = caps[1].parse::<usize>().ok();
        } else {
            knows_each_line = false;
        }
    }
    if findings.is_empty() {
        return None;
    }

    // The total comes after the last title and the last source line.
    let reads_all = knows_each_line && total == Some(findings.len());
    let report = report_of_findings("ruff", findings, reads_all).whole_list_if(!hides_a_line);
    Some(notes.into_iter().fold(report, LintResult::with_note))
}

/// The source lines below the place of a finding, up to the next blank line.
///
/// ```text
///  --> a.py:1:5
///   |
/// 1 | def g():
///   |     - previous definition of `g` here
/// 2 |     pass
/// 3 | def g():
///   |     ^ `g` redefined here
/// ```
///
/// Ruff gives the place of the first mark, also if that mark is only for a second place.
/// Then the finding is in the line with the marks `^`, and the view gives no column.
#[derive(Default)]
struct SourceLines {
    /// The number of the last source line.
    row: Option<u32>,
    marks: Marks,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Marks {
    #[default]
    None,
    /// Only the mark of a second place.
    SecondPlace,
    Finding,
}

impl SourceLines {
    /// Read a line, and correct the place of `finding`. Returns whether the line is known.
    fn read(&mut self, line: &str, finding: &mut Finding) -> bool {
        if let Some(caps) = RE_RUFF_SECOND_PLACE.captures(line) {
            // The view has this place only if the message has it.
            let issue = &finding.issue;
            return caps[1] == *issue.file && names_the_line(&issue.message, &caps[2]);
        }
        let Some(caps) = RE_RUFF_SOURCE.captures(line) else {
            return false;
        };
        let number = caps.get(1).map(|number| number.as_str());
        if number != Some("") || line.ends_with('|') {
            self.row = number.and_then(|number| number.parse().ok()).or(self.row);
            return true;
        }
        match (self.marks, self.row) {
            (Marks::None, _) if !line.contains('^') => self.marks = Marks::SecondPlace,
            (Marks::None, _) if RE_RUFF_BOTH_MARKS.is_match(line) => {
                finding.column = 0;
                self.marks = Marks::Finding;
            }
            (Marks::SecondPlace, Some(row)) if RE_RUFF_MARKS.is_match(line) => {
                finding.issue.line = row;
                finding.column = 0;
                self.marks = Marks::Finding;
            }
            (Marks::SecondPlace, _) => {}
            (Marks::None | Marks::Finding, _) => self.marks = Marks::Finding,
        }
        true
    }

    /// Whether the marks prove the place of the finding.
    fn has_the_place(&self) -> bool {
        self.marks != Marks::SecondPlace
    }
}

/// Whether a message has the words `line <row>`.
fn names_the_line(message: &str, row: &str) -> bool {
    let mut numbers = message.split("line ").skip(1);
    numbers.any(|rest| rest.split(|c: char| !c.is_ascii_digit()).next() == Some(row))
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use crate::cmd::lint::load_lint_fixture as load_fixture;
    use crate::cmd::test_utils::{make_output, make_output_full};

    // -------------------------------------------------------------------------
    // Check mode (existing tests, unchanged)
    // -------------------------------------------------------------------------

    #[test]
    fn test_tier1_ruff_fail() {
        let input = load_fixture("ruff_fail.json");
        let result = try_parse_json(&input);
        assert!(result.is_some(), "Expected Tier 1 JSON parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.errors, 3);
        assert_eq!(result.warnings, 0);
    }

    #[test]
    fn test_tier1_ruff_clean() {
        let result = try_parse_json("[]");
        assert!(result.is_some());
        let result = result.unwrap();
        assert_eq!(result.errors, 0);
        assert_eq!(result.warnings, 0);
        assert!(result.as_ref().contains(" OK"));
    }

    #[test]
    fn test_tier2_ruff_regex() {
        let input = load_fixture("ruff_text.txt");
        let result = try_parse_text(&input);
        assert!(result.is_some(), "Expected Tier 2 regex parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.errors, 3);
    }

    #[test]
    fn test_parse_impl_json_produces_full() {
        let input = load_fixture("ruff_fail.json");
        let output = make_output_full(&input, "", Some(1));
        let result = parse_check_impl(&output);
        assert!(result.is_full());
    }

    #[test]
    fn test_parse_impl_text_produces_full() {
        let input = load_fixture("ruff_text.txt");
        let output = make_output_full(&input, "", Some(1));
        let result = parse_check_impl(&output);
        assert!(
            result.is_full(),
            "Expected Full parse result, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_impl_garbage_produces_passthrough() {
        let output = make_output_full("random garbage", "", Some(1));
        let result = parse_check_impl(&output);
        assert!(result.is_passthrough());
    }

    // -------------------------------------------------------------------------
    // Format mode (AD-LINT-20)
    // -------------------------------------------------------------------------

    /// AD-LINT-20: `ruff format --check` failure — files would be reformatted.
    #[test]
    fn test_ruff_format_check_fail_structured() {
        let input = load_fixture("ruff_format_check_fail.txt");
        let result = try_parse_format_structured(&input);
        assert!(
            result.is_some(),
            "Expected structured parse to succeed on format --check failure"
        );
        let result = result.unwrap();
        assert_eq!(
            result.warnings, 2,
            "Expected 2 warnings for 2 files to reformat"
        );
        assert_eq!(result.errors, 0);
        assert!(result.groups.iter().any(|g| g.rule == "formatting"));
    }

    /// AD-LINT-20: `ruff format` pass — all files already formatted.
    #[test]
    fn test_ruff_format_pass_structured() {
        let input = load_fixture("ruff_format_pass.txt");
        let result = try_parse_format_structured(&input);
        assert!(
            result.is_some(),
            "Expected structured parse to succeed on format pass"
        );
        let result = result.unwrap();
        assert_eq!(result.errors, 0);
        assert_eq!(result.warnings, 0);
        assert!(result.as_ref().contains(" OK"));
        assert!(
            result.as_ref().contains("files formatted"),
            "Expected format-mode render, got: {}",
            result.as_ref()
        );
    }

    /// AD-LINT-20: empty output on exit 0 = no files reformatted.
    #[test]
    fn test_ruff_format_empty_output_is_pass() {
        let output = make_output("");
        let result = parse_format_impl(&output);
        assert!(
            result.is_full(),
            "Expected Full for empty output on exit 0, got {}",
            result.tier_name()
        );
        if let ParseResult::Full(r) = result {
            assert!(r.as_ref().contains(" OK"));
        }
    }

    /// AD-LINT-20: is_format_mode dispatches correctly.
    #[test]
    fn test_is_format_mode_true() {
        let args: Vec<String> = vec!["format".to_string(), "--check".to_string()];
        assert!(is_format_mode(&args));
    }

    #[test]
    fn test_is_format_mode_false_for_check() {
        let args: Vec<String> = vec!["check".to_string(), ".".to_string()];
        assert!(!is_format_mode(&args));
    }

    #[test]
    fn test_is_format_mode_false_for_empty() {
        let args: Vec<String> = vec![];
        assert!(!is_format_mode(&args));
    }

    /// AD-LINT-20: parse_format_impl on fixture produces Full tier.
    #[test]
    fn test_parse_format_impl_fail_fixture_is_full() {
        let input = load_fixture("ruff_format_check_fail.txt");
        let output = make_output_full(&input, "", Some(1));
        let result = parse_format_impl(&output);
        assert!(
            result.is_full(),
            "Expected Full parse, got {}",
            result.tier_name()
        );
    }

    /// AD-LINT-20: parse_format_impl on pass fixture produces Full tier.
    #[test]
    fn test_parse_format_impl_pass_fixture_is_full() {
        let input = load_fixture("ruff_format_pass.txt");
        let output = make_output(&input);
        let result = parse_format_impl(&output);
        assert!(
            result.is_full(),
            "Expected Full parse, got {}",
            result.tier_name()
        );
        if let ParseResult::Full(r) = result {
            assert!(r.as_ref().contains(" OK"));
            assert!(r.as_ref().contains("files formatted"));
        }
    }

    // -------------------------------------------------------------------------
    // AD-LINT-26: stdin detection — subcommand arg stripping
    // -------------------------------------------------------------------------

    /// AD-LINT-26: `prepare_format_args` re-injects "format" when absent.
    #[test]
    fn test_prepare_format_args_injects_format() {
        let mut cmd_args: Vec<String> = vec![];
        prepare_format_args(&mut cmd_args);
        assert_eq!(cmd_args, vec!["format".to_string()]);
    }

    /// AD-LINT-26: `prepare_format_args` does not duplicate "format" when already present.
    #[test]
    fn test_prepare_format_args_no_duplicate_format() {
        let mut cmd_args: Vec<String> = vec!["format".to_string(), "--check".to_string()];
        prepare_format_args(&mut cmd_args);
        assert_eq!(cmd_args[0], "format");
        assert_eq!(cmd_args.iter().filter(|a| *a == "format").count(), 1);
    }

    /// AD-LINT-26: `prepare_format_args` re-injects "format" when only file args remain.
    #[test]
    fn test_prepare_format_args_with_file_arg() {
        let mut cmd_args: Vec<String> = vec!["src/".to_string()];
        prepare_format_args(&mut cmd_args);
        assert_eq!(cmd_args[0], "format");
        assert_eq!(cmd_args[1], "src/");
    }

    /// AD-LINT-26: `prepare_check_args` re-injects "check" when absent.
    #[test]
    fn test_prepare_check_args_injects_check() {
        let mut cmd_args: Vec<String> = vec![];
        prepare_check_args(&mut cmd_args);
        assert_eq!(cmd_args, ["check"]);
    }

    /// AD-LINT-26: `prepare_check_args` does not duplicate "check" when already present.
    #[test]
    fn test_prepare_check_args_no_duplicate_check() {
        let mut cmd_args: Vec<String> = vec!["check".to_string()];
        prepare_check_args(&mut cmd_args);
        assert_eq!(cmd_args.iter().filter(|a| *a == "check").count(), 1);
    }

    fn is_proven(text: &str) -> bool {
        try_parse_text(text).is_some_and(|report| report.is_complete())
    }

    /// Recorded from ruff 0.15.6 with a text of the project for the rule TID251. Each second
    /// line looks like another part of the report.
    #[test]
    fn a_message_with_more_lines_is_not_proven() {
        let end = "Found 2 errors.\n[*] 1 fixable with the `--fix` option.\n";
        for second in [
            "second line",
            "help: see the docs",
            "  | see",
            "[*] 1 fixable with the `--fix` option.",
            "Found 2 errors.",
            "m.py:9:9: F401 no",
            "F401 no",
        ] {
            let concise = |message: &str| {
                format!(
                    "m.py:1:8: TID251 `json` is banned: {message}\n\
                     m.py:2:8: F401 [*] `os` imported but unused\n{end}"
                )
            };
            let full = |message: &str| {
                format!(
                    "TID251 `json` is banned: {message}\n --> m.py:1:8\n  |\n1 | import json\n  \
                     |        ^^^^\n  |\n\nF401 [*] `os` imported but unused\n --> m.py:2:8\n  |\n\
                     2 | import os\n  |        ^^\n  |\nhelp: Remove unused import: `os`\n\n{end}"
                )
            };
            for text in [&concise, &full] as [&dyn Fn(&str) -> String; 2] {
                assert!(is_proven(&text("no")), "{}", text("no"));
                let message = format!("First\n{second}");
                assert!(!is_proven(&text(&message)), "{}", text(&message));
            }
        }
    }

    /// Recorded from ruff 0.15.6.
    const SECOND_PLACE: &str = "F811 Redefinition of unused `f` from line 12\n  --> m.py:20:9\n   \
        |\n19 |         return s\n20 |     def f(self):\n   |         ^ `f` redefined here\n   |\n  \
        ::: m.py:12:9\n   |\n12 |     def f(self, x=[]):\n   \
        |         - previous definition of `f` here\n   |\nhelp: Remove definition: `f`\n\n\
        Found 1 error.\n";

    #[test]
    fn a_second_place_is_known_only_if_the_message_names_it() {
        assert!(is_proven(SECOND_PLACE));
        for (part, other) in [
            ("from line 12", "from line 1"),
            ("from line 12", "from line 120"),
            ("from line 12", "from another line"),
            ("::: m.py", "::: other.py"),
        ] {
            assert!(!is_proven(&SECOND_PLACE.replace(part, other)), "{other}");
        }
    }

    /// Recorded from ruff 0.15.6, which gives the place of the first definition here. With
    /// `--output-format concise` it gives `m.py:7:5`.
    #[test]
    fn a_finding_has_the_line_of_its_own_mark() {
        let text = "F811 Redefinition of unused `g` from line 5\n --> m.py:5:5\n  |\n\
                    4 | import os\n5 | def g():\n  |     - previous definition of `g` here\n\
                    6 |     pass\n7 | def g():\n  |     ^ `g` redefined here\n8 |     return os\n  \
                    |\nhelp: Remove definition: `g`\n\nFound 1 error.\n";
        let report = try_parse_text(text).unwrap();
        assert!(report.is_complete());
        assert_eq!(report.groups[0].locations, ["m.py:7"]);
        assert!(report.as_ref().contains("\n 7 Redefinition"), "{report}");

        // Without a simple mark, the line of the finding is not known.
        for mark in ["|_____^", "- other"] {
            assert!(!is_proven(&text.replace("^ `g`", mark)), "{mark}");
        }
    }

    /// Recorded from ruff 0.15.6, which gives the place of the first mark. With
    /// `--output-format concise` it gives `two.py:2:9`.
    #[test]
    fn a_finding_after_a_second_place_in_its_line_has_no_column() {
        let text = "B033 [*] Sets should not contain duplicate item `1`\n --> two.py:2:6\n  |\n\
                    1 | import os, os\n2 | s = {1, 1}\n  |      -  ^\n  |      |\n  \
                    |      Previous occurrence here\n3 | print(s, os)\n  |\n\
                    help: Remove duplicate item\n\nFound 1 error.\n";
        let report = try_parse_text(text).unwrap();
        assert!(report.is_complete());
        assert!(report.as_ref().contains("\n 2 [*] Sets should"), "{report}");
        // A mark without a second place before it proves the column.
        let report = try_parse_text(&text.replace("-  ^", "^  -")).unwrap();
        assert!(
            report.as_ref().contains("\n 2:6 [*] Sets should"),
            "{report}"
        );
    }

    #[test]
    fn a_syntax_error_with_a_null_code_counts() {
        let json = r#"[{"code":null,"message":"SyntaxError: x","filename":"b.py","location":{"row":1}},{"code":"F401","message":"m","filename":"a.py","location":{"row":1}}]"#;
        assert_eq!(try_parse_json(json).unwrap().errors, 2);
    }
}
