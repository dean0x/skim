//! Biome JS/TS/CSS formatter+linter parser with three-tier degradation (#133).
//!
//! Executes `biome check`, `biome format`, or `biome lint` and parses the
//! output into a structured `LintResult`.
//!
//! Three tiers:
//! - **Tier 1 (Full)**: JSON diagnostics (`--reporter=json`) or format file list
//! - **Tier 2 (Degraded)**: Regex on text output (`file:line:col rule`) without an error
//! - **Tier 3 (Passthrough)**: Raw stdout+stderr concatenation
//!
//! # AD-LINT-24 (2026-04-15) — Biome dual-mode routing
//!
//! Biome's first positional argument is the subcommand: `check`, `format`, or
//! `lint`. `format` mode parses file-list output. `check` and `lint` modes
//! both inject `--reporter=json` for structured diagnostic output (handled by
//! the same `run_check` path).
//!
//! Subcommand detection:
//! - `is_format_mode`: first arg is `"format"`
//! - Otherwise: check/lint mode (default) — handles both `check` and `lint`

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::cmd::user_has_flag;
use crate::output::ParseResult;
use crate::output::canonical::{LintIssue, LintResult, LintSeverity};
use crate::runner::CommandOutput;

use super::run_linter;
use super::{combine_stdout_stderr, group_issues, known_report};
use crate::analytics::CommandType;
use crate::cmd::ToolRunConfig;
use crate::cmd::execution::knows_fields;

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "biome",
    env_overrides: &[("NO_COLOR", "1")],
    install_hint: "Install biome: npm install -g @biomejs/biome",
    family: "lint",
    skip_ansi_strip: false,
    command_type: CommandType::Lint,
    expected_exit_codes: &[1],
    forward_stderr: false,
    skip_net_savings_guard: false,
    // biome always prints a status summary (e.g. "Checked N file(s)") — not silent on success.
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

/// The title of a finding. A source line in the text is indented.
/// AD-LINT-21 (2026-04-15) — `.*` captures paths with spaces.
static RE_BIOME_TEXT_DIAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\S.*):(\d+):\d+\s+(\S+)").unwrap());

/// The last lines of a text: `Found 2 errors.`, `Found 1 warning.`, `Found 1 info.`
static RE_BIOME_FOUND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Found (\d+) (error|warning|info)s?\.").unwrap());

/// The text of a failed run: the message of an error (with colors the sign is `✖`), a refused
/// command line, the number of errors, an error of `--reporter=github`, or the last line of an
/// older `format`.
static RE_BIOME_FAILED: LazyLock<Regex> = LazyLock::new(|| {
    let format = r"Compared .* [1-9]\d* files? are not formatted";
    Regex::new(&format!(
        r"(?m)^(?: +[×✖] |Error: |Found [1-9]\d* errors?\.|::error |{format})"
    ))
    .unwrap()
});

static RE_BIOME_FORMAT_SUMMARY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+) files? are not formatted").unwrap());

/// `Checked 3 files in 914µs. Fixed 2 files.`, or `No fixes applied.` at the end. `format`
/// has the word `Formatted`, and biome 1 gives only its first sentence.
static RE_BIOME_FILES: LazyLock<Regex> = LazyLock::new(|| {
    let end = r"\. (?:Fixed (?<fixed>\d+) files?|No fixes applied)\.";
    Regex::new(&format!(
        r"^(?:Checked|Formatted) (?<read>\d+) files? in \d+\p{{L}}{{1,2}}(?<end>{end})?$"
    ))
    .unwrap()
});

/// The fixes that `--write` did not apply. The second line names the option for them.
static RE_BIOME_SKIPPED: LazyLock<Regex> = LazyLock::new(|| {
    let option = r"If you wish to apply the suggested \(unsafe\) fixes, use the command biome .*";
    Regex::new(&format!(r"^(?:Skipped (\d+) suggested fixes\.|{option})$")).unwrap()
});

/// The notes of a run that writes.
const CHANGED_FILES: &str = "changed files";
const SKIPPED_FIXES: &str = "skipped suggested fixes";

/// The category of each diagnostic of the formatter.
pub(super) const FORMAT_CATEGORY: &str = "format";

/// What biome says of a file that is not formatted: `check`, and `ci`. It is a finding
/// about the whole file, so biome gives no line.
pub(super) const NOT_FORMATTED: &[&str] = &[
    "Formatter would have printed the following content:",
    "File content differs from formatting output",
];

/// What the formatter says of a file that does not parse.
pub(super) const FORMAT_ABORTED: &str = "Code formatting aborted due to parsing errors. \
     To format code with errors, enable the 'formatter.formatWithErrors' option.";

/// The fields of `summary` in a JSON report.
const SUMMARY_FIELDS: &[&str] = &[
    "changed",
    "unchanged",
    "matches",
    "duration",
    "scannerDuration",
    "errors",
    "warnings",
    "infos",
    "skipped",
    "suggestedFixesSkipped",
    "diagnosticsNotPrinted",
];

/// Returns true when the first user arg is `"format"`.
fn is_format_mode(args: &[String]) -> bool {
    args.first().is_some_and(|a| a == "format")
}

pub(crate) const PARSED_SUBCOMMANDS: &[&str] = &["check", "lint", "format", "ci"];
pub(crate) const UNPARSED_SUBCOMMANDS: &[&str] = &[
    "clean",
    "explain",
    "help",
    "init",
    "lsp-proxy",
    "migrate",
    "rage",
    "search",
    "start",
    "stop",
    "version",
];

/// Returns true when `s` is a biome subcommand with a parser.
fn is_biome_subcommand(s: &str) -> bool {
    PARSED_SUBCOMMANDS.contains(&s)
}

/// Run `skim biome [args...]`.
///
/// # AD-LINT-24 (2026-04-15) — Biome dual-mode routing
///
/// Dispatches to `run_format` or `run_check` based on the first argument.
/// `format` → format path. `check`, `lint`, or no subcommand → check/lint path.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    if super::needs_raw_subcommand(args, PARSED_SUBCOMMANDS, UNPARSED_SUBCOMMANDS) {
        match crate::runner::Launch::resolve(CONFIG.program, args) {
            Ok(launch) => crate::cmd::run_raw_passthrough(&launch.spawn, &launch.argv, &[]),
            Err(gone) => Ok(gone.report()),
        }
    } else if is_format_mode(args) {
        run_format(args, ctx)
    } else {
        run_check(args, ctx)
    }
}

fn run_check(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    // Strip the consumed "check" / "lint" subcommand so that stdin is detected
    // when no file args remain (e.g., `cat output.txt | skim biome check`).
    // `prepare_check_args` re-injects the subcommand when absent.
    let has_subcommand = args.first().is_some_and(|a| is_biome_subcommand(a));
    let remaining: Vec<String> = args
        .iter()
        .skip(if has_subcommand { 1 } else { 0 })
        .cloned()
        .collect();
    run_linter(
        CONFIG,
        &remaining,
        ctx,
        |cmd_args| {
            if let Some(subcommand) = args.first().filter(|a| is_biome_subcommand(a)) {
                cmd_args.insert(0, subcommand.clone());
            }
            prepare_check_args(cmd_args);
        },
        parse_check_impl,
    )
}

/// Inject `check` subcommand and `--reporter=json` if not already present.
fn prepare_check_args(cmd_args: &mut Vec<String>) {
    // Ensure a subcommand is present
    if !cmd_args.first().is_some_and(|a| is_biome_subcommand(a)) {
        cmd_args.insert(0, "check".to_string());
    }

    // Inject --reporter=json if not already present
    if !user_has_flag(cmd_args, &["--reporter"]) {
        crate::cmd::inject_flag_before_separator(cmd_args, "--reporter=json");
    }
}

/// Whether piped text of biome shows a failed run. It has no exit code.
pub(super) fn piped_text_failed(text: &str) -> bool {
    let Ok(report) = serde_json::from_str::<Value>(text.trim()) else {
        return RE_BIOME_FAILED.is_match(text);
    };
    let errors = &report["summary"]["errors"];
    let mut diagnostics = report["diagnostics"].as_array().into_iter().flatten();
    !errors.is_null() && *errors != 0
        || diagnostics.any(|one| one["severity"] == "error" || one["severity"] == "fatal")
}

/// Three-tier parse for `biome check` / `biome lint` output.
pub(crate) fn parse_check_impl(output: &CommandOutput) -> ParseResult<LintResult> {
    let combined = combine_stdout_stderr(output);

    if let Ok(report) = serde_json::from_str(output.stdout.trim()) {
        return match parse_report(&report) {
            Some(result) => ParseResult::Full(result),
            None => ParseResult::Passthrough(combined.into_owned()),
        };
    }

    if let Some(result) = try_parse_text_regex(&combined) {
        return ParseResult::Degraded(
            result,
            vec!["biome: JSON parse failed, using text regex".to_string()],
        );
    }

    ParseResult::Passthrough(combined.into_owned())
}

fn run_format(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    // Strip the consumed "format" subcommand so that stdin is detected when no
    // file args remain (e.g., `cat output.txt | skim biome format`).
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
/// When `biome format` is executed as a binary, `format` must be the first
/// argument. We strip it before `run_linter` to allow stdin detection, then
/// restore it here.
fn prepare_format_args(cmd_args: &mut Vec<String>) {
    if cmd_args.first().is_none_or(|a| a != "format") {
        cmd_args.insert(0, "format".to_string());
    }
}

/// Three-tier parse for `biome format` output.
fn parse_format_impl(output: &CommandOutput) -> ParseResult<LintResult> {
    // The text as a terminal shows it: biome 2.6 has all of it on stderr.
    let text = format!("{}{}", output.stdout, output.stderr);

    if let Some(result) = try_parse_format_structured(&text) {
        return ParseResult::Full(result);
    }

    // Empty output on exit 0 = all files already formatted
    if output.exit_code == Some(0) && text.trim().is_empty() {
        return ParseResult::Full(LintResult::formatted("biome".to_string(), 0));
    }

    ParseResult::Passthrough(text)
}

/// Tier 1 (check/lint): read a JSON report, or `None` if a part of it is not known.
///
/// biome 2.4 and later, `biome check --reporter=json`:
/// ```json
/// {"summary":{"errors":1,"warnings":0,"infos":0,"diagnosticsNotPrinted":0},"diagnostics":[
///   {"severity":"error","message":"...","category":"lint/...","location":{"path":"a.ts",
///    "start":{"line":2,"column":9},"end":{"line":2,"column":11}},"advices":[]}],"command":"check"}
/// ```
///
/// The older form has `description` for `message`, and the location
/// `{"file":"...","span":{"start":{"line":N,"column":N}}}`.
fn parse_report(report: &Value) -> Option<LintResult> {
    let diagnostics = match report.get("diagnostics")? {
        Value::Null => &[],
        Value::Array(diagnostics) => diagnostics.as_slice(),
        _ => return None,
    };
    let issues = diagnostics
        .iter()
        .map(read_diagnostic)
        .collect::<Option<Vec<_>>>()?;
    let known = knows_fields(report, &["summary", "diagnostics", "command"])
        && report
            .get("summary")
            .is_none_or(|summary| counts_agree(summary, &issues));
    if !known {
        return None;
    }
    let mut result = known_report("biome", issues, diagnostics, "/location/start/column")?;
    // Only a run that writes has these numbers.
    for (field, name) in [
        ("changed", CHANGED_FILES),
        ("suggestedFixesSkipped", SKIPPED_FIXES),
    ] {
        let number = &report["summary"][field];
        if !number.is_null() && *number != 0 {
            result = result.with_note(format!("{name}: {number}"));
        }
    }
    let counts_no_file = ["changed", "unchanged"]
        .iter()
        .all(|field| report["summary"][field] == 0);
    if counts_no_file && result.is_proven_clean() {
        return Some(without_files());
    }
    Some(result)
}

/// The result of a run that checked no file.
fn without_files() -> LintResult {
    LintResult::without_files("biome", "biome: no files checked")
}

/// Whether each count of the report is the number of issues that the parser read, and
/// the report leaves out no diagnostic and no file.
fn counts_agree(summary: &Value, issues: &[LintIssue]) -> bool {
    let read = |severity| {
        issues
            .iter()
            .filter(|issue| issue.severity == severity)
            .count()
    };
    let expected = [
        ("errors", read(LintSeverity::Error)),
        ("warnings", read(LintSeverity::Warning)),
        ("infos", read(LintSeverity::Info)),
        ("skipped", 0),
        ("diagnosticsNotPrinted", 0),
    ];
    knows_fields(summary, SUMMARY_FIELDS)
        && expected.iter().all(|(field, count)| {
            summary
                .get(field)
                .is_none_or(|value| value.as_u64() == Some(*count as u64))
        })
}

/// Read one diagnostic of a JSON report, or `None` if a part of it is not known.
fn read_diagnostic(diagnostic: &Value) -> Option<LintIssue> {
    let text = |field| diagnostic.get(field).and_then(Value::as_str);
    let severity = match text("severity")? {
        "error" | "fatal" => LintSeverity::Error,
        "warning" => LintSeverity::Warning,
        "info" | "information" | "hint" => LintSeverity::Info,
        _ => return None,
    };
    let rule = text("category")?;
    let location = diagnostic.get("location")?;
    let current = location.get("path").is_some();
    if current {
        let fields = ["severity", "message", "category", "location", "advices"];
        if !knows_fields(diagnostic, &fields) || !knows_fields(location, &["path", "start", "end"])
        {
            return None;
        }
    }
    let (file, place, message) = if current {
        (location.get("path"), Some(location), text("message")?)
    } else {
        let message = text("description").unwrap_or_default();
        (location.get("file"), location.get("span"), message)
    };
    let line = place
        .and_then(|place| place.pointer("/start/line")?.as_u64())
        .and_then(|line| u32::try_from(line).ok())
        .unwrap_or(0);
    // Line 0 is no place in the file.
    if current && line == 0 && rule != FORMAT_CATEGORY {
        return None;
    }
    Some(LintIssue {
        file: file?.as_str()?.to_string(),
        line,
        rule: rule.to_string(),
        message: message.to_string(),
        severity,
    })
}

/// Tier 2 (check/lint): the warnings and the notes in the text of biome. `None` if the text
/// has an error, a finding that its rule does not tell, not each finding that biome counts
/// at the end, or a line that the summary does not tell. The text of a finding is indented
/// by two spaces. Piped text has no exit code, so in doubt the text shows as it is.
///
/// ```text
/// src/a.ts:1:7 lint/suspicious/noExplicitAny ━━━━━━━━
///
///   ! Unexpected any. Specify a different type.
///
/// Checked 1 file in 914µs. No fixes applied.
/// Found 1 warning.
/// ```
fn try_parse_text_regex(text: &str) -> Option<LintResult> {
    let mut issues: Vec<LintIssue> = Vec::new();
    let (mut warnings, mut infos) = (0, 0);
    // As u32, so that the sum of all lines fits.
    let (mut changed, mut skipped) = (0_u64, 0_u64);
    let number = |found: Option<regex::Match>| match found {
        Some(found) => found.as_str().parse::<u32>().ok().map(u64::from),
        None => Some(0),
    };
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());

    while let Some(line) = lines.next() {
        if let Some(caps) = RE_BIOME_TEXT_DIAG.captures(line) {
            let severity = match lines.next()?.strip_prefix("  ")?.chars().next()? {
                '!' | '⚠' => LintSeverity::Warning,
                'i' | 'ℹ' => LintSeverity::Info,
                _ => return None,
            };
            issues.push(LintIssue {
                file: caps[1].to_string(),
                line: caps[2].parse().ok()?,
                rule: caps[3].to_string(),
                message: String::new(),
                severity,
            });
        } else if let Some(caps) = RE_BIOME_FOUND.captures(line) {
            let number: usize = caps[1].parse().ok()?;
            match &caps[2] {
                "warning" => warnings = number,
                "info" => infos = number,
                _ => return None,
            }
        } else if let Some(caps) = RE_BIOME_FILES.captures(line) {
            changed += number(caps.name("fixed"))?;
        } else if let Some(caps) = RE_BIOME_SKIPPED.captures(line) {
            skipped += number(caps.get(1))?;
        } else if !line.starts_with("  ") {
            return None;
        }
    }

    let explained = |issue| super::rule_tells_the_finding("biome", issue);
    if issues.is_empty() || !issues.iter().all(explained) {
        return None;
    }
    let read = issues.len();
    let mut result = group_issues("biome", issues);
    if result.warnings != warnings || read != warnings + infos {
        return None;
    }
    for (number, name) in [(changed, CHANGED_FILES), (skipped, SKIPPED_FIXES)] {
        if number != 0 {
            result = result.with_note(format!("{name}: {number}"));
        }
    }
    Some(result)
}

/// Read the text of `biome format --write`, or give `None` if it has a line that the
/// summary does not tell. That line can be an error, and piped text has no exit code.
fn read_write_run(text: &str) -> Option<LintResult> {
    let mut lines = text
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with("//"));
    let caps = RE_BIOME_FILES.captures(lines.next()?)?;
    if lines.next().is_some() {
        return None;
    }
    let read: usize = caps["read"].parse().ok()?;
    if read == 0 {
        return Some(without_files());
    }
    let result = LintResult::formatted("biome".to_string(), read);
    if caps.name("end").is_none() {
        return Some(result);
    }
    let fixed = caps.name("fixed").map_or("0", |number| number.as_str());
    // Both numbers are on one line. A second line makes the view longer than biome's own text.
    let view = format!("biome OK ({read} files formatted, {fixed} fixed)");
    let note = format!("{CHANGED_FILES}: {fixed}");
    Some(result.with_note(note).with_text(view))
}

/// Tier 1 (format): parse biome format output.
///
/// `biome format --write` ends with `Formatted N files in Xms`.
/// `biome format` (check mode) emits file paths followed by summary.
fn try_parse_format_structured(text: &str) -> Option<LintResult> {
    if text.lines().any(|line| line.starts_with("Formatted ")) {
        return read_write_run(text);
    }

    // Check for "N files are not formatted" pattern (check mode failure)
    let has_not_formatted = RE_BIOME_FORMAT_SUMMARY.is_match(text);

    // Collect unformatted file paths (lines before the summary)
    let mut issues: Vec<LintIssue> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        // Skip summary/diagnostic lines
        if trimmed.contains("files in ")
            || trimmed.contains("are not formatted")
            || trimmed.contains("Compared")
        {
            break;
        }
        // File path lines have no spaces and look like paths
        if !trimmed.contains(' ') && (trimmed.contains('/') || trimmed.contains('.')) {
            issues.push(LintIssue {
                file: trimmed.to_string(),
                line: 0,
                rule: "formatting".to_string(),
                message: "file is not formatted".to_string(),
                severity: LintSeverity::Warning,
            });
        }
    }

    if !issues.is_empty() {
        return Some(group_issues("biome", issues));
    }

    if has_not_formatted {
        // We saw the summary but couldn't parse individual files
        return Some(group_issues("biome", vec![]));
    }

    None
}

#[cfg(test)]
mod tests {
    //! # AD-LINT-25 (2026-04-15) — fixture sourcing
    //!
    //! Fixtures are loaded from `tests/fixtures/cmd/lint/` relative to the
    //! crate manifest directory. JSON fixtures are documented in test function
    //! doc comments (no inline comments allowed in JSON).
    use super::*;

    use crate::cmd::lint::load_lint_fixture as load_fixture;
    use crate::cmd::test_utils::{make_output, make_output_full};
    use crate::output::canonical::ReportsFailure;

    /// Recorded from biome 2.6.9.
    const REPORT: &str = include_str!("../../../tests/fixtures/plain_parity/biome_2_6_fail.json");

    fn read_report(text: &str) -> Option<LintResult> {
        parse_report(&serde_json::from_str(text).unwrap())
    }

    /// Each finding of the recorded report, and the same report with one part changed.
    #[test]
    fn a_report_with_a_part_that_no_text_form_tells_gives_the_json_report() {
        assert!(read_report(REPORT).unwrap().is_complete());
        let equals = "\"category\":\"lint/suspicious/noDoubleEquals\"";
        let place = "\"path\":\"src/app.ts\",\"start\":{\"line\":5,\"column\":8}";
        let any = "\"warning\",\"message\":\"Unexpected any";
        for (part, changed) in [
            ("\"errors\":4", "\"errors\":5"),
            ("\"errors\":4", "\"errors\":\"4\""),
            ("\"warnings\":1", "\"warnings\":0"),
            ("\"infos\":1", "\"infos\":2"),
            ("\"skipped\":0", "\"skipped\":1"),
            ("\"diagnosticsNotPrinted\":0", "\"diagnosticsNotPrinted\":1"),
            // A severity that skim does not know, and an error as a warning.
            (any, "\"notice\",\"message\":\"Unexpected any"),
            (any, "\"error\",\"message\":\"Unexpected any"),
            (equals, "\"category\":\"plugin\""),
            (equals, "\"category\":\"internalError/io\""),
            (equals, "\"category\":\"fs/cantRead\""),
            (equals, "\"category\":null"),
            (
                "Formatter would have printed the following content:",
                "The formatter stopped.",
            ),
            (
                place,
                "\"path\":\"src/app.ts\",\"start\":{\"line\":0,\"column\":0}",
            ),
            (place, "\"path\":\"src/app.ts\",\"start\":{\"column\":8}"),
            (place, "\"path\":\"\",\"start\":{\"line\":5,\"column\":8}"),
            // biome 2.3 gives the file and the byte offsets of the text.
            (place, "\"path\":{\"file\":\"src/app.ts\"},\"span\":[90,92]"),
        ] {
            assert!(REPORT.contains(part), "{part}");
            let report = REPORT.replacen(part, changed, 1);
            for code in [Some(0), Some(1), None] {
                let result = parse_check_impl(&make_output_full(&report, "", code));
                assert!(result.is_passthrough(), "{changed}");
                assert_eq!(result.content(), report);
            }
        }
    }

    #[test]
    fn a_rule_with_two_severities_has_a_group_for_each_one() {
        let report = REPORT.replacen("noExplicitAny", "noDebugger", 1);
        let view = read_report(&report).unwrap();
        assert!(view.is_complete());
        for group in ["noDebugger (1 error):", "noDebugger (1 warning):"] {
            assert!(view.as_ref().contains(group), "{}", view.as_ref());
        }
    }

    /// Recorded from biome 2.6.9, and the same report with one part changed.
    #[test]
    fn a_report_that_counts_no_file_is_not_a_clean_result() {
        let none = include_str!("../../../tests/fixtures/plain_parity/biome_2_6_none.json");
        let clean = "biome OK 0 issues";
        for (part, changed, view) in [
            ("", "", "biome: no files checked"),
            ("\"unchanged\":0", "\"unchanged\":1", clean),
            ("\"changed\":0,", "", clean),
            ("\"unchanged\":0,", "", clean),
            (
                "\"changed\":0",
                "\"changed\":1",
                "biome OK 0 issues\nchanged files: 1",
            ),
        ] {
            assert!(none.contains(part), "{part}");
            let result = read_report(&none.replacen(part, changed, 1)).unwrap();
            assert_eq!(result.as_ref(), view, "{changed}");
        }
    }

    /// Only the message tells why a file does not parse.
    #[test]
    fn a_parse_error_next_to_other_findings_shows_only_in_the_list() {
        let report = REPORT.replacen("lint/suspicious/noDoubleEquals", "parse", 1);
        let view = read_report(&report).unwrap();
        assert!(view.is_complete());
        let message = "Using == may be unsafe if you are relying on type coercion.";
        let line = format!("\n 5:8 error: {message} [parse]\n");
        assert!(view.as_ref().contains(&line), "{}", view.as_ref());
        // Without a message no text form tells it.
        assert!(read_report(&report.replacen(message, " ", 1)).is_none());
    }

    /// biome 2.6.9 gives this message for `biome ci`.
    #[test]
    fn a_file_that_is_not_formatted_is_a_finding_of_check_and_ci() {
        let [check, ci] = NOT_FORMATTED else {
            panic!("a message without a recorded run");
        };
        let report = REPORT.replacen(check, ci, 1);
        assert_ne!(report, REPORT);
        assert_eq!(
            read_report(&report).unwrap().as_ref(),
            read_report(REPORT).unwrap().as_ref()
        );
    }

    /// biome_check_fail.json: generated from biome v1.7.0 on 2026-04-15.
    #[test]
    fn test_tier1_json_fail() {
        let input = load_fixture("biome_check_fail.json");
        let result = read_report(&input);
        assert!(result.is_some(), "Expected Tier 1 JSON parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.errors, 1, "Expected 1 error");
        assert_eq!(result.warnings, 1, "Expected 1 warning");
    }

    #[test]
    fn test_tier1_json_empty_diagnostics() {
        let input = r#"{"diagnostics":[]}"#;
        let result = read_report(input);
        assert!(result.is_some());
        let result = result.unwrap();
        assert_eq!(result.errors, 0);
        assert_eq!(result.warnings, 0);
        assert!(result.as_ref().contains(" OK"));
    }

    #[test]
    fn test_tier1_json_null_diagnostics() {
        let input = r#"{"diagnostics":null}"#;
        let result = read_report(input);
        assert!(result.is_some());
        let result = result.unwrap();
        assert_eq!(result.errors, 0);
        assert_eq!(result.warnings, 0);
    }

    /// Recorded from biome 2.6.9, and the same text with one part changed.
    #[test]
    fn a_text_gets_a_summary_only_if_each_finding_is_a_known_warning_or_note() {
        let text = load_fixture("biome_2_6_warnings.txt");
        let result = try_parse_text_regex(&text).unwrap();
        assert_eq!((result.errors, result.warnings), (0, 4));
        assert_eq!(result.groups.len(), 2);
        let colored = text.replace("  ! ", "  ⚠ ").replace("  i ", "  ℹ ");
        assert!(try_parse_text_regex(&colored).is_some());

        for (part, changed) in [
            ("  ! Unexpected", "  × Unexpected"),
            ("  ! Unexpected", "  Unexpected"),
            ("Found 4 warnings.", "Found 1 error.\nFound 4 warnings."),
            ("Found 4 warnings.", "Found 5 warnings."),
            ("Found 4 warnings.\n", ""),
            ("Found 1 info.", "Found 2 infos."),
            ("lint/suspicious/noDebugger", "deserialize"),
            ("src/warn.ts:2:20", "src/warn.ts"),
        ] {
            assert!(text.contains(part), "{part}");
            let text = text.replacen(part, changed, 1);
            assert!(try_parse_text_regex(&text).is_none(), "{changed}");
        }
        assert!(try_parse_text_regex(&load_fixture("biome_check_text.txt")).is_none());
    }

    /// Recorded from `biome check --write` of biome 2.6.9, and the same text with one part
    /// changed. The JSON report gives the same two notes.
    #[test]
    fn the_summary_of_a_text_tells_what_a_run_that_writes_did() {
        let text = load_fixture("biome_2_6_write.txt");
        let view =
            |text: &str| try_parse_text_regex(text).map(|result| result.as_ref().to_string());
        let whole = view(&text).unwrap();
        let notes = "\nchanged files: 1\nskipped suggested fixes: 1";
        assert!(whole.ends_with(notes), "{whole}");
        // biome 2.4.4 and 2.5.14 have the findings on stderr, and these lines on stdout.
        let (findings, end) = text.split_at(text.find("Skipped 1").unwrap());
        assert_eq!(view(&format!("{end}{findings}")).as_ref(), Some(&whole));

        let without = text.replacen("Fixed 1 file.", "No fixes applied.", 1);
        let without = view(&without).unwrap();
        assert!(!without.contains("changed files"), "{without}");

        // The counts of the findings agree in each of these texts.
        for line in [
            "Fixed one file.\n",
            "Diagnostics not shown: 0.\n",
            "Scanned project folder in 471µs.\n",
            " VERBOSE  ━━━━━━━━\n\n  i Files processed:\n  \n  - src/info.ts\n",
            "src/load.ts format ━━━━━━━━\n",
        ] {
            assert_eq!(view(&format!("{text}{line}")), None, "{line}");
        }
    }

    /// A source line in the text is no sign of a failed run.
    #[test]
    fn piped_text_failed_reads_the_words_of_biome_only() {
        let source = "  > 1 │ // × Found 2 errors.\n    2 │ // 3 files are not formatted\n";
        let github = "::error title=lint/suspicious/noDebugger,file=src/a.ts,line=2::Text\n";
        let format = load_fixture("biome_format_fail.txt");
        // Recorded from biome 2.6.9: `check --foo` and `check --reporter=nope`.
        let refused = "Error: no such flag: `--foo`, did you mean `--fix`?\n";
        let refused_reporter = "Error: `--reporter` is not expected in this context\n";
        for (text, failed) in [
            (source, false),
            (refused, true),
            (refused_reporter, true),
            ("  Error: no such flag: `--foo`\n", false),
            ("Found 2 warnings.\n", false),
            ("::warning title=lint/a/b,file=src/a.ts::Text\n", false),
            (r#"{"summary":{"errors":0},"diagnostics":[]}"#, false),
            (r#"{"diagnostics":[{"severity":"warning"}]}"#, false),
            (github, true),
            (format.as_str(), true),
            ("Found 12 errors.\n", true),
            (r#"{"summary":{"errors":2},"diagnostics":[]}"#, true),
            (r#"{"summary":{"errors":"2"}}"#, true),
            (r#"{"diagnostics":[{"severity":"error"}]}"#, true),
            (r#"{"diagnostics":[{"severity":"fatal"}]}"#, true),
        ] {
            assert_eq!(piped_text_failed(text), failed, "{text}");
        }
    }

    #[test]
    fn test_tier1_format_file_list() {
        let input = load_fixture("biome_format_fail.txt");
        let result = try_parse_format_structured(&input);
        assert!(result.is_some(), "Expected Tier 1 format parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.warnings, 2, "Expected 2 unformatted files");
    }

    #[test]
    fn test_tier1_format_success() {
        let input = "Formatted 3 files in 45ms\n";
        let result = try_parse_format_structured(input);
        assert!(result.is_some());
        let result = result.unwrap();
        assert_eq!(result.files_formatted, Some(3));
    }

    #[test]
    fn test_parse_check_impl_json_produces_full() {
        let input = load_fixture("biome_check_fail.json");
        let output = make_output_full(&input, "", Some(1));
        let result = parse_check_impl(&output);
        assert!(
            result.is_full(),
            "Expected Full tier, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_check_impl_text_produces_degraded() {
        let input = load_fixture("biome_2_6_warnings.txt");
        let output = make_output_full(&input, "", Some(0));
        let result = parse_check_impl(&output);
        assert!(
            result.is_degraded(),
            "Expected Degraded from text input, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_check_impl_garbage_passthrough() {
        let output = make_output_full("random garbage not biome output", "", Some(1));
        let result = parse_check_impl(&output);
        assert!(
            result.is_passthrough(),
            "Expected Passthrough for garbage input"
        );
    }

    #[test]
    fn test_is_format_mode() {
        let args: Vec<String> = vec!["format".to_string(), "--write".to_string()];
        assert!(is_format_mode(&args));
    }

    #[test]
    fn test_is_format_mode_false_for_check() {
        let args: Vec<String> = vec!["check".to_string()];
        assert!(!is_format_mode(&args));
    }

    #[test]
    fn test_parse_format_impl_empty_exit0() {
        let output = make_output("");
        let result = parse_format_impl(&output);
        assert!(result.is_full(), "Expected Full for empty exit 0");
        if let ParseResult::Full(r) = result {
            assert!(r.as_ref().contains(" OK"));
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
        let mut cmd_args: Vec<String> = vec!["format".to_string(), "--write".to_string()];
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
        assert!(cmd_args.contains(&"check".to_string()));
        assert!(cmd_args.iter().any(|a| a.starts_with("--reporter")));
    }

    /// AD-LINT-26: `prepare_check_args` does not duplicate "check" when already present.
    #[test]
    fn test_prepare_check_args_no_duplicate_check() {
        let mut cmd_args: Vec<String> = vec!["check".to_string()];
        prepare_check_args(&mut cmd_args);
        assert_eq!(cmd_args.iter().filter(|a| *a == "check").count(), 1);
    }
}
