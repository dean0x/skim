//! SwiftLint parser with three-tier degradation (#118).
//!
//! Executes `swiftlint` as typed and parses the output into a structured `LintResult`.
//!
//! Three tiers:
//! - **Tier 1 (Full)**: the default reporter output with only known lines, or the JSON
//!   array of a caller who asked for it (`--reporter json`)
//! - **Tier 2 (Degraded)**: violations next to lines that skim does not know
//! - **Tier 3 (Passthrough)**: Raw stdout+stderr concatenation

use std::sync::LazyLock;

use regex::Regex;

use crate::output::ParseResult;
use crate::output::canonical::{LintIssue, LintResult, LintSeverity, ReportsFailure};
use crate::output::kept_lines::{Line, lines_of_view};
use crate::runner::CommandOutput;

use super::run_linter;
use super::{
    Finding, UNKNOWN_RULE, combine_stdout_stderr, group_report, of_a_run, report_of_findings,
};
use crate::analytics::CommandType;
use crate::cmd::ToolRunConfig;
use crate::cmd::execution::knows_fields;

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "swiftlint",
    env_overrides: &[],
    install_hint: "Install SwiftLint: brew install swiftlint",
    family: "lint",
    skip_ansi_strip: false,
    command_type: CommandType::Lint,
    expected_exit_codes: &[2],
    forward_stderr: false,
    skip_net_savings_guard: false,
    // A clean run prints `Done linting! Found 0 violations, ...`, and nothing with `--quiet`.
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

/// `file.swift:line:col: warning: message (rule_id)`. A violation of a whole line has no
/// column. The rule of a project can have each name without a blank (`no-print`).
static RE_SWIFTLINT_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(.+?):(\d+)(?::(\d+))?: (warning|error): (.+) \(([^\s()]+)\)$")
        .expect("valid regex")
});

/// The lines of a run that tell only its progress.
static RE_SWIFTLINT_PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:Linting Swift files (?:at paths|in current working directory).*|",
        r"Linting '.*' \(\d+/\d+\)|Loading configuration from .*)$",
    ))
    .expect("valid regex")
});

/// The last line of a run. A view has its two counts too.
static RE_SWIFTLINT_TOTALS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^Done linting! Found (\d+) violations?, (\d+) serious in \d+ files?\.$")
        .expect("valid regex")
});

/// The number of violations and of errors in the last line of a run.
fn read_totals(line: &str) -> Option<(usize, usize)> {
    let caps = RE_SWIFTLINT_TOTALS.captures(line)?;
    caps[1].parse().ok().zip(caps[2].parse().ok())
}

fn is_progress(line: &str) -> bool {
    RE_SWIFTLINT_PROGRESS.is_match(line) || read_totals(line).is_some()
}

/// `report` with each line of `text` that is no progress, up to the bound of
/// [`lines_of_view`]. With more such lines, or with other totals than the report, it is not
/// complete.
fn with_other_lines(report: LintResult, text: &str) -> LintResult {
    let counts = (report.errors + report.warnings, report.errors);
    let mut totals = text.lines().filter_map(|line| read_totals(line.trim_end()));
    let complete = report.is_complete() && totals.all(|totals| totals == counts);
    let report = report.complete_if(complete);
    let other = lines_of_view(text.lines(), |line| match is_progress(line) {
        true => Line::Known,
        false => Line::Unknown,
    });
    match other {
        Some(lines) if lines.is_empty() => report,
        Some(lines) => report.with_note(lines.join("\n")),
        None => report.complete_if(false),
    }
}

/// The view of the text of a run without a violation.
fn clean_text(text: &str) -> Option<LintResult> {
    let clean = text
        .lines()
        .any(|line| read_totals(line.trim_end()) == Some((0, 0)));
    let report = clean.then(|| with_other_lines(group_report("swiftlint", vec![], true), text))?;
    report.is_complete().then_some(report)
}

/// Run `skim swiftlint [args...]`. SwiftLint runs as typed, so its text is there if the
/// view is not clearly shorter.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    run_linter(CONFIG, args, ctx, |_| {}, parse_impl)
}

/// Three-tier parse function for swiftlint output.
pub(crate) fn parse_impl(output: &CommandOutput) -> ParseResult<LintResult> {
    let passed = matches!(output.exit_code, None | Some(0));
    let report = try_parse_json(&output.stdout)
        .or_else(|| findings_text(&output.stdout, passed))
        .map(|report| of_a_run(report, output.exit_code));
    // The view of a passed run stands for stderr.
    let report = match report {
        Some(report) if passed => Some(with_other_lines(report, &output.stderr).with_stderr_read()),
        None if passed => {
            clean_text(&combine_stdout_stderr(output)).map(LintResult::with_stderr_read)
        }
        report => report,
    };
    match report {
        Some(report) if report.is_complete() => ParseResult::Full(report),
        Some(report) => {
            let reason = "swiftlint: the text has lines that skim does not know";
            ParseResult::Degraded(report, vec![reason.to_string()])
        }
        None => ParseResult::Passthrough(combine_stdout_stderr(output).into_owned()),
    }
}

// ============================================================================
// Tier 1: JSON parsing
// ============================================================================

/// The fields of an entry of the JSON report. The view has each of them but the type,
/// which is the name of the rule in other words.
const ENTRY_FIELDS: &[&str] = &[
    "character",
    "file",
    "line",
    "reason",
    "rule_id",
    "severity",
    "type",
];

fn is_known_entry(entry: &serde_json::Value) -> bool {
    let severity = entry.get("severity").and_then(|severity| severity.as_str());
    let known = |severity: &str| {
        severity.eq_ignore_ascii_case("warning") || severity.eq_ignore_ascii_case("error")
    };
    knows_fields(entry, ENTRY_FIELDS) && severity.is_some_and(known)
}

/// Parse SwiftLint JSON output format.
///
/// SwiftLint `--reporter json` produces an array:
/// ```json
/// [{"file": "...", "line": N, "rule_id": "...", "severity": "Warning", "type": "Line Length", "reason": "..."}]
/// ```
fn try_parse_json(stdout: &str) -> Option<LintResult> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(stdout.trim()).ok()?;
    let mut findings: Vec<Finding> = Vec::new();

    for entry in &arr {
        let file = entry.get("file").and_then(|v| v.as_str()).unwrap_or("");
        let line = entry.get("line").and_then(|v| v.as_u64()).unwrap_or(0);
        let rule_id = entry
            .get("rule_id")
            .and_then(|v| v.as_str())
            .unwrap_or(UNKNOWN_RULE);
        let severity_str = entry
            .get("severity")
            .or_else(|| entry.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("warning");
        let reason = entry.get("reason").and_then(|v| v.as_str()).unwrap_or("");

        let severity = if severity_str.eq_ignore_ascii_case("error") {
            LintSeverity::Error
        } else {
            LintSeverity::Warning
        };

        let issue = LintIssue {
            file: file.to_string(),
            line: u32::try_from(line).unwrap_or(u32::MAX),
            rule: rule_id.to_string(),
            message: reason.to_string(),
            severity,
        };
        let column = entry.get("character").and_then(|v| v.as_u64()).unwrap_or(0);
        findings.push(Finding { issue, column });
    }

    let reads_all = arr.iter().all(is_known_entry);
    Some(report_of_findings("swiftlint", findings, reads_all))
}

// ============================================================================
// The text of the default reporter
// ============================================================================

/// Read a violation line of the default reporter.
fn read_violation(line: &str) -> Option<Finding> {
    let caps = RE_SWIFTLINT_LINE.captures(line)?;
    let severity = match &caps[4] {
        "error" => LintSeverity::Error,
        _ => LintSeverity::Warning,
    };
    let issue = LintIssue {
        file: caps[1].to_string(),
        line: caps[2].parse().unwrap_or(0),
        rule: caps[6].to_string(),
        message: caps[5].to_string(),
        severity,
    };
    let column = caps.get(3).and_then(|column| column.as_str().parse().ok());
    Some(Finding {
        issue,
        column: column.unwrap_or(0),
    })
}

/// The view of a text with violations. A line without a known form after a violation can be
/// a part of its message, and then the rule of the violation is not proven, so there is no
/// view. The view of a passed run keeps a few such lines from before the first violation
/// and after the totals.
fn findings_text(text: &str, passed: bool) -> Option<LintResult> {
    let mut findings = Vec::new();
    let mut other = Vec::new();
    let mut after_totals = false;
    for line in text.lines().map(str::trim_end) {
        if let Some(finding) = read_violation(line) {
            findings.push(finding);
            continue;
        }
        after_totals |= read_totals(line).is_some();
        let is_known = line.is_empty() || is_progress(line);
        if !(is_known || passed && (findings.is_empty() || after_totals)) {
            return None;
        }
        other.push(line);
    }
    (!findings.is_empty()).then(|| {
        let report = report_of_findings("swiftlint", findings, true);
        with_other_lines(report, &other.join("\n"))
    })
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::make_output_full;

    const SWIFTLINT_PASS_JSON: &str = r#"[]"#;

    const SWIFTLINT_FAIL_JSON: &str = r#"[{"character":null,"file":"/Users/dev/MyApp/Sources/ContentView.swift","line":10,"reason":"Line should be 120 characters or less; currently it is 125 characters","rule_id":"line_length","severity":"Warning","type":"warning"},{"character":5,"file":"/Users/dev/MyApp/Sources/ContentView.swift","line":20,"reason":"Function body should span 40 lines or less; currently spans 50 lines","rule_id":"function_body_length","severity":"Error","type":"error"}]"#;

    const SWIFTLINT_TEXT: &str = "/Users/dev/MyApp/Sources/ContentView.swift:10:1: warning: Line should be 120 characters or less; currently it is 125 characters (line_length)\n/Users/dev/MyApp/Sources/ContentView.swift:20:5: error: Function body should span 40 lines or less; currently spans 50 lines (function_body_length)\n";

    #[test]
    fn test_swiftlint_tier1_pass() {
        let result = try_parse_json(SWIFTLINT_PASS_JSON);
        assert!(
            result.is_some(),
            "Expected JSON parse to succeed on empty array"
        );
        let r = result.unwrap();
        assert_eq!(r.errors, 0);
        assert_eq!(r.warnings, 0);
        assert!(r.as_ref().contains(" OK"));
    }

    #[test]
    fn test_swiftlint_tier1_fail() {
        let result = try_parse_json(SWIFTLINT_FAIL_JSON);
        assert!(result.is_some(), "Expected JSON parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.errors, 1);
        assert_eq!(r.warnings, 1);
        assert_eq!(r.groups.len(), 2);
    }

    #[test]
    fn test_swiftlint_tier2_regex() {
        let result = findings_text(SWIFTLINT_TEXT, true);
        assert!(result.is_some(), "Expected regex parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.errors, 1);
        assert_eq!(r.warnings, 1);
    }

    #[test]
    fn test_swiftlint_tier3_passthrough() {
        let output = make_output_full("completely unparseable output", "", Some(1));
        let result = parse_impl(&output);
        assert!(
            result.is_passthrough(),
            "Expected Passthrough, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_impl_json_produces_full() {
        let output = make_output_full(SWIFTLINT_FAIL_JSON, "", Some(1));
        let result = parse_impl(&output);
        assert!(
            result.is_full(),
            "Expected Full, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_impl_text_produces_full() {
        let output = make_output_full(SWIFTLINT_TEXT, "", Some(1));
        let result = parse_impl(&output);
        assert!(
            result.is_full(),
            "Expected Full, got {}",
            result.tier_name()
        );
    }

    const DONE: &str = "Done linting! Found 2 violations, 1 serious in 5 files.\n";

    fn is_proven(stdout: &str, stderr: &str, code: i32) -> bool {
        parse_impl(&make_output_full(stdout, stderr, Some(code))).is_full()
    }

    #[test]
    fn a_rule_of_the_project_can_have_a_hyphen() {
        for rule in ["no-print", "team.no_print", "no_print"] {
            let text = SWIFTLINT_TEXT.replace("line_length", rule);
            let report = findings_text(&text, true).unwrap();
            assert_eq!((report.errors, report.warnings), (1, 1), "{rule}");
        }
    }

    #[test]
    fn a_view_needs_the_same_totals_as_the_run() {
        for (totals, proven) in [
            (DONE, true),
            (
                "Done linting! Found 3 violations, 1 serious in 5 files.\n",
                false,
            ),
            (
                "Done linting! Found 2 violations, 0 serious in 5 files.\n",
                false,
            ),
        ] {
            let text = format!("{SWIFTLINT_TEXT}{totals}");
            assert_eq!(is_proven(&text, "", 2), proven, "{totals}");
            assert_eq!(is_proven(&text, "", 0), proven, "{totals}");
            assert_eq!(is_proven(SWIFTLINT_TEXT, totals, 0), proven, "{totals}");
            assert_eq!(
                is_proven(SWIFTLINT_FAIL_JSON, totals, 0),
                proven,
                "{totals}"
            );
        }
    }

    #[test]
    fn a_message_with_more_lines_has_no_view() {
        for message in [
            "Use the log\nnot print (no_print)",
            "Use the log (see docs)\nnot print (no_print)",
            "Use the log (docs)\n\nnot print (no_print)",
            "Use the log (docs)\n/w/a.swift:1:1: warning: x (no_print)",
        ] {
            let text = format!("{SWIFTLINT_TEXT}/w/b.swift:3:4: warning: {message}\n");
            let done = DONE.replace("2 violations", "3 violations");
            for code in [0, 2] {
                assert!(!is_proven(&format!("{text}{done}"), "", code), "{message}");
            }
            assert!(!is_proven(&text, &done, 0), "{message}");
        }
        // A line from before the violations or after the totals is no part of a message.
        let text = format!("warning: old config\n{SWIFTLINT_TEXT}{DONE}bye\n");
        let report = parse_impl(&make_output_full(&text, "", Some(0)));
        assert!(report.is_full());
        assert!(report.content().ends_with("\nwarning: old config\nbye"));
    }

    #[test]
    fn the_severity_key_wins_over_the_type_key() {
        let json = r#"[{"file":"a.swift","line":1,"rule_id":"line_length","severity":"Warning","type":"Line Length","reason":"r"},{"file":"a.swift","line":2,"rule_id":"force_cast","severity":"Error","type":"Force Cast","reason":"r"}]"#;
        let result = try_parse_json(json).unwrap();
        assert_eq!((result.errors, result.warnings), (1, 1));
    }
}
