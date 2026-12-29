//! ESLint parser with three-tier degradation (#104).
//!
//! Executes `eslint` as typed and parses the output into a structured `LintResult`.
//!
//! Three tiers:
//! - **Tier 1 (Full)**: the default formatter output with only known lines, or the JSON
//!   array of a caller who asked for it (`--format json`)
//! - **Tier 2 (Degraded)**: findings next to lines that skim does not know
//! - **Tier 3 (Passthrough)**: Raw stdout+stderr concatenation

use std::sync::LazyLock;

use regex::Regex;

use crate::output::ParseResult;
use crate::output::canonical::{LintIssue, LintResult, LintSeverity, ReportsFailure};
use crate::output::kept_lines::{Line, lines_of_view};
use crate::runner::CommandOutput;

use super::run_linter;
use super::{Finding, UNKNOWN_RULE, combine_stdout_stderr, of_a_run, report_of_findings};
use crate::analytics::CommandType;
use crate::cmd::ToolRunConfig;
use crate::cmd::execution::knows_fields;

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "eslint",
    env_overrides: &[("NO_COLOR", "1")],
    install_hint: "Install eslint via npm: npm install -g eslint",
    family: "lint",
    skip_ansi_strip: false,
    command_type: CommandType::Lint,
    expected_exit_codes: &[1],
    forward_stderr: false,
    skip_net_savings_guard: false,
    // A clean run prints nothing, and skim too.
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

// Static regex patterns compiled once via LazyLock.
static RE_ESLINT_LINE: LazyLock<Regex> = LazyLock::new(|| {
    // Matches: "  12:7  warning  'x' is defined but never used  no-unused-vars"
    // A parse error has no rule: "  1:9  error  Parsing error: Unexpected token ;"
    Regex::new(r"^\s+(\d+):(\d+)\s+(error|warning)\s+(.+?)(?:\s{2,}(\S+))?\s*$").unwrap()
});

/// AD-LINT-21 (2026-04-15) — Path-aware regex patterns: `.+` replaces `[^\s]+` so that
/// paths with spaces (e.g., `/home/user/my project/src/auth handler.ts`) are captured.
/// `.+\S` requires the path ends with a non-whitespace character, preventing
/// over-matching of lines with trailing whitespace (mirrors `RE_PRETTIER_WARN`).
static RE_ESLINT_FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(/.+\S|[A-Z]:\\.+\S)$").unwrap());

/// The totals of the default formatter: `✖ 5 problems (2 errors, 3 warnings)`.
static RE_ESLINT_TOTALS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^✖ \d+ problems? \((\d+) errors?, (\d+) warnings?\)$").unwrap());

/// The hint of the default formatter about `--fix`.
static RE_ESLINT_FIX_HINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*\d+ errors? and \d+ warnings? potentially fixable with the `--fix` option\.$")
        .unwrap()
});

/// The fields of a file in the JSON report.
pub(super) const FILE_FIELDS: &[&str] = &[
    "filePath",
    "messages",
    "suppressedMessages",
    "errorCount",
    "fatalErrorCount",
    "warningCount",
    "fixableErrorCount",
    "fixableWarningCount",
    "source",
    "output",
    "usedDeprecatedRules",
    "stats",
];

/// Run `skim eslint [args...]`. ESLint runs as typed, so its text is there if the view is
/// not clearly shorter.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    run_linter(CONFIG, args, ctx, |_| {}, parse_impl)
}

/// Three-tier parse function for eslint output.
pub(crate) fn parse_impl(output: &CommandOutput) -> ParseResult<LintResult> {
    if let Some(result) = try_parse_json(&output.stdout) {
        return ParseResult::Full(of_a_run(result, output.exit_code));
    }

    // The stderr of the run shows next to the view, so the view has no part of it.
    let passed = matches!(output.exit_code, None | Some(0));
    if let Some(result) = try_parse_text(&output.stdout, passed) {
        let result = of_a_run(result, output.exit_code);
        return if result.is_complete() {
            ParseResult::Full(result)
        } else {
            let reason = "eslint: the text has lines that skim does not know";
            ParseResult::Degraded(result, vec![reason.to_string()])
        };
    }

    ParseResult::Passthrough(combine_stdout_stderr(output).into_owned())
}

// ============================================================================
// Tier 1: JSON parsing
// ============================================================================

/// Parse eslint JSON output format.
///
/// ESLint `--format json` produces an array of file results:
/// ```json
/// [{"filePath": "...", "messages": [{"ruleId": "...", "severity": 1, "message": "...", "line": 12}]}]
/// ```
fn try_parse_json(stdout: &str) -> Option<LintResult> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(stdout.trim()).ok()?;

    let mut findings: Vec<Finding> = Vec::new();
    let mut knows_each_finding = true;

    for file_entry in &arr {
        let Some(file_path) = file_entry.get("filePath").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(messages) = file_entry.get("messages").and_then(|v| v.as_array()) else {
            continue;
        };

        for msg in messages {
            let Some(severity_num) = msg.get("severity").and_then(|v| v.as_u64()) else {
                continue;
            };
            let severity = match severity_num {
                2 => LintSeverity::Error,
                1 => LintSeverity::Warning,
                _ => LintSeverity::Info,
            };
            let rule_id = msg
                .get("ruleId")
                .and_then(|v| v.as_str())
                .unwrap_or(UNKNOWN_RULE);
            let Some(message) = msg.get("message").and_then(|v| v.as_str()) else {
                continue;
            };
            // A message about the whole file (an ignored file) has no line.
            let line = msg.get("line").and_then(|v| v.as_u64()).unwrap_or(0);
            // Of the findings without a rule, skim knows only a file that does not parse.
            knows_each_finding &= rule_id != UNKNOWN_RULE || msg["fatal"] == true;

            let issue = LintIssue {
                file: file_path.to_string(),
                line: u32::try_from(line).unwrap_or(u32::MAX),
                rule: rule_id.to_string(),
                message: message.to_string(),
                severity,
            };
            let column = msg.get("column").and_then(|v| v.as_u64()).unwrap_or(0);
            findings.push(Finding { issue, column });
        }
    }

    // ESLint counts the errors and the warnings of each file too.
    let counted = |field: &str| -> u64 {
        let counts = arr.iter().filter_map(|file| file.get(field)?.as_u64());
        counts.sum()
    };
    let (error_count, warning_count) = (counted("errorCount"), counted("warningCount"));
    let reads_all = knows_each_finding
        && arr.iter().all(|file| knows_fields(file, FILE_FIELDS))
        && if error_count + warning_count > 0 {
            error_count == count_of(&findings, LintSeverity::Error)
                && warning_count == count_of(&findings, LintSeverity::Warning)
        } else {
            arr.iter().all(has_no_finding)
        };
    // The plain text has a line about the findings that `--fix` can change.
    let zero = |file: &serde_json::Value, count: &str| file.get(count).is_none_or(|n| n == 0);
    let no_fix = |file| zero(file, "fixableErrorCount") && zero(file, "fixableWarningCount");
    let report = report_of_findings("eslint", findings, reads_all);
    Some(report.whole_list_if(arr.iter().all(no_fix)))
}

/// Whether the report of a file proves that ESLint found nothing in it.
fn has_no_finding(file: &serde_json::Value) -> bool {
    let is_empty = |list: &serde_json::Value| list.as_array().is_some_and(Vec::is_empty);
    file.get("messages").is_some_and(is_empty)
        && ["errorCount", "fatalErrorCount", "warningCount"]
            .iter()
            .all(|count| file.get(count).is_none_or(|count| count == 0))
}

fn count_of(findings: &[Finding], severity: LintSeverity) -> u64 {
    let found = findings
        .iter()
        .filter(|finding| finding.issue.severity == severity);
    found.count() as u64
}

// ============================================================================
// The text of the default formatter
// ============================================================================

/// Parse the output of the default formatter. A view of it keeps the line about `--fix`.
///
/// Format:
/// ```text
/// /path/to/file.ts
///   12:7  warning  'x' is defined but never used  no-unused-vars
/// ```
fn try_parse_text(text: &str, passed: bool) -> Option<LintResult> {
    let mut findings: Vec<Finding> = Vec::new();
    let mut fix_hint = None;
    let mut current_file = String::new();
    let mut totals = None;

    let other = lines_of_view(text.lines(), |line| {
        // Try to match a file path line
        if RE_ESLINT_FILE.is_match(line.trim()) {
            current_file = line.trim().to_string();
            return Line::Known;
        }

        // Try to match an issue line
        if let Some(caps) = RE_ESLINT_LINE.captures(line) {
            let line_num: u32 = caps[1].parse().unwrap_or(0);
            let severity = match &caps[3] {
                "error" => LintSeverity::Error,
                "warning" => LintSeverity::Warning,
                _ => LintSeverity::Info,
            };
            let message = caps[4].to_string();
            let rule = caps.get(5).map_or(UNKNOWN_RULE, |m| m.as_str()).to_string();

            let issue = LintIssue {
                file: current_file.clone(),
                line: line_num,
                rule,
                message,
                severity,
            };
            let column = caps[2].parse().unwrap_or(0);
            findings.push(Finding { issue, column });
        } else if let Some(caps) = RE_ESLINT_TOTALS.captures(line) {
            let count = |at: usize| caps[at].parse::<u64>().ok();
            totals = count(1).zip(count(2));
        } else if RE_ESLINT_FIX_HINT.is_match(line) {
            fix_hint = Some(line.trim().to_string());
        } else {
            return Line::Unknown;
        }
        Line::Known
    });

    if findings.is_empty() {
        return None;
    }

    let counts = (
        count_of(&findings, LintSeverity::Error),
        count_of(&findings, LintSeverity::Warning),
    );
    // Only the view of a passed run keeps a line without a known form.
    let knows_the_lines = other
        .as_ref()
        .is_some_and(|lines| passed || lines.is_empty());
    let reads_all = knows_the_lines && totals == Some(counts);
    let report = report_of_findings("eslint", findings, reads_all);
    let notes = fix_hint.into_iter().chain(other.unwrap_or_default());
    Some(notes.fold(report, LintResult::with_note))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::cmd::lint::load_lint_fixture as load_fixture;
    use crate::cmd::test_utils::make_output_full;

    #[test]
    fn test_tier1_eslint_pass() {
        let input = load_fixture("eslint_pass.json");
        let result = try_parse_json(&input);
        assert!(result.is_some(), "Expected Tier 1 JSON parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.errors, 0);
        assert_eq!(result.warnings, 0);
        assert!(result.as_ref().contains(" OK"));
    }

    #[test]
    fn test_tier1_eslint_fail() {
        let input = load_fixture("eslint_fail.json");
        let result = try_parse_json(&input);
        assert!(result.is_some(), "Expected Tier 1 JSON parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.errors, 2);
        assert_eq!(result.warnings, 3);
        assert!(result.groups.len() >= 2, "Expected at least 2 rule groups");
    }

    #[test]
    fn test_tier2_eslint_regex() {
        let input = load_fixture("eslint_text.txt");
        let result = try_parse_text(&input, true);
        assert!(result.is_some(), "Expected Tier 2 regex parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.errors, 2);
        assert_eq!(result.warnings, 2);
    }

    #[test]
    fn test_parse_impl_json_produces_full() {
        let input = load_fixture("eslint_fail.json");
        let output = make_output_full(&input, "", Some(1));
        let result = parse_impl(&output);
        assert!(
            result.is_full(),
            "Expected Full parse result, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_impl_text_produces_full() {
        let input = load_fixture("eslint_text.txt");
        let output = make_output_full(&input, "", Some(1));
        let result = parse_impl(&output);
        assert!(
            result.is_full(),
            "Expected Full parse result, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_impl_garbage_produces_passthrough() {
        let output = make_output_full(
            "completely unparseable output\nno json, no regex match",
            "",
            Some(1),
        );
        let result = parse_impl(&output);
        assert!(
            result.is_passthrough(),
            "Expected Passthrough, got {}",
            result.tier_name()
        );
    }

    /// AD-LINT-21 (2026-04-15) — Path-aware regex patterns: file paths with spaces.
    #[test]
    fn test_tier2_eslint_spaces_in_path() {
        let input = load_fixture("eslint_text_spaces.txt");
        let result = try_parse_text(&input, true);
        assert!(
            result.is_some(),
            "Expected Tier 2 regex parse to succeed on space-containing paths"
        );
        let result = result.unwrap();
        assert_eq!(result.errors, 2, "Expected 2 errors");
        assert_eq!(result.warnings, 2, "Expected 2 warnings");
        // Verify the full path with spaces was captured
        let all_locs: Vec<&str> = result
            .groups
            .iter()
            .flat_map(|g| g.locations.iter().map(|l| l.as_str()))
            .collect();
        assert!(
            all_locs.iter().any(|l| l.contains("auth handler.ts")),
            "Expected location to contain 'auth handler.ts', got: {all_locs:?}"
        );
    }

    #[test]
    fn a_parse_error_without_a_rule_counts() {
        // Recorded from eslint 8.57.1.
        let text = "\n/a/c.js\n  1:9  error  Parsing error: Unexpected token ;\n\n/a/d.js\n  1:1  error  Unexpected var, use let or const instead  no-var\n";
        let result = try_parse_text(text, true).unwrap();
        assert_eq!(result.errors, 2);
        assert_eq!(
            result.as_ref(),
            "eslint 2 errors, 0 warnings\n/a/c.js\n 1:9 Parsing error: Unexpected token ;\n\
             /a/d.js\n 1:1 Unexpected var, use let or const instead [no-var]"
        );
    }

    #[test]
    fn a_message_without_a_line_counts() {
        let json =
            r#"[{"filePath":"/a/x.js","messages":[{"severity":1,"message":"File ignored"}]}]"#;
        assert_eq!(try_parse_json(json).unwrap().warnings, 1);
    }
}
