//! oxlint JS/TS linter parser with three-tier degradation (#133).
//!
//! Executes `oxlint` and parses the output into a structured `LintResult`.
//!
//! Three tiers:
//! - **Tier 1 (Full)**: JSON (`--format=json`): an object, or the array that ESLint gives
//! - **Tier 2 (Degraded)**: Regex on fancy text output (Rust-style `╭─[file:line:col]`)
//! - **Tier 3 (Passthrough)**: Raw stdout+stderr concatenation

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::cmd::user_has_flag;
use crate::output::ParseResult;
use crate::output::canonical::{LintIssue, LintResult, LintSeverity};
use crate::output::kept_lines::{Line, lines_of_view};
use crate::runner::CommandOutput;

use super::run_linter;
use super::{
    UNKNOWN_RULE, combine_stdout_stderr, group_issues, group_report, known_report, of_a_run,
    of_the_run, report_with_list,
};
use crate::analytics::CommandType;
use crate::cmd::ToolRunConfig;
use crate::cmd::execution::knows_fields;

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "oxlint",
    env_overrides: &[("NO_COLOR", "1")],
    install_hint: "Install oxlint: npm install -g oxlint",
    family: "lint",
    skip_ansi_strip: false,
    command_type: CommandType::Lint,
    expected_exit_codes: &[1],
    forward_stderr: false,
    skip_net_savings_guard: false,
    // oxlint prints a "Found 0 warnings and 0 errors" summary on clean runs — not silent.
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

/// Matches Rust-style location markers in oxlint fancy output.
/// AD-LINT-21 (2026-04-15) — `.+` captures paths with spaces.
static RE_OXLINT_LOCATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"╭─\[(.+):(\d+):\d+\]").unwrap());

/// Matches rule name lines in oxlint fancy output (`  × rule-name` or `  ⚠ rule-name`).
static RE_OXLINT_RULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^  [×⚠] (.+)$").unwrap());

/// Run `skim oxlint [args...]`.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    run_linter(CONFIG, args, ctx, prepare_args, parse_impl)
}

/// Inject `--format=json` if no `--format` or `-f` flag is present.
fn prepare_args(cmd_args: &mut Vec<String>) {
    if !user_has_flag(cmd_args, &["--format", "-f"]) {
        crate::cmd::inject_flag_before_separator(cmd_args, "--format=json");
    }
}

/// Three-tier parse function for oxlint output.
pub(crate) fn parse_impl(output: &CommandOutput) -> ParseResult<LintResult> {
    if let Some(result) = try_parse_json(&output.stdout) {
        return ParseResult::Full(of_a_run(result, output.exit_code));
    }
    if let Some(result) = try_parse_report(&output.stdout) {
        return ParseResult::Full(of_the_run(result, output.exit_code));
    }
    if matches!(output.exit_code, None | Some(0))
        && let Some(result) = clean_text(&output.stdout)
    {
        return ParseResult::Full(result);
    }

    let combined = combine_stdout_stderr(output);

    if let Some(result) = try_parse_fancy_regex(&combined) {
        return ParseResult::Degraded(
            result,
            vec!["oxlint: JSON parse failed, using text regex".to_string()],
        );
    }

    ParseResult::Passthrough(combined.into_owned())
}

/// The fields of a diagnostic in a JSON report. `causes` and `related` can hold other
/// diagnostics.
const DIAGNOSTIC_FIELDS: &[&str] = &[
    "message", "code", "severity", "causes", "url", "help", "note", "filename", "labels", "related",
];

/// The line of oxlint 1.60 and 1.94 before the report of a run that checked no file. The
/// exit code is 1. With `--no-error-on-unmatched-pattern`, and in oxlint 1.0 and 1.30, only
/// the report says it, and the exit code is 0.
const NO_FILES_FOUND: &str = "No files found to lint. Please check your paths and ignore patterns.";

/// The two lines of the text of a clean run. A run on no file has another form.
static RE_OXLINT_CLEAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Found 0 warnings and 0 errors\.$").expect("valid regex"));

static RE_OXLINT_FINISHED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^Finished in [\d.]+\p{L}{1,2} on [1-9]\d* files?(?: with \d+ rules)? ",
        r"using \d+ threads\.$",
    ))
    .expect("valid regex")
});

/// The view of the plain text of a run without a finding: the line that says so,
/// and each line without a known form, up to the bound of [`lines_of_view`].
fn clean_text(stdout: &str) -> Option<LintResult> {
    let mut clean = false;
    let other = lines_of_view(stdout.lines(), |line| {
        if RE_OXLINT_CLEAN.is_match(line) {
            clean = true;
        } else if !RE_OXLINT_FINISHED.is_match(line) {
            return Line::Unknown;
        }
        Line::Known
    })?;
    let report = group_report("oxlint", vec![], true);
    clean.then(|| match other.is_empty() {
        true => report,
        false => report.with_note(other.join("\n")),
    })
}

/// Tier 1: read the JSON report of oxlint 1, or `None` if a part of it is not known.
///
/// ```json
/// { "diagnostics": [{"message": "...","code": "eslint(no-debugger)","severity": "error",
///   "url": ".../eslint/no-debugger.html","filename": "a.js",
///   "labels": [{"span": {"offset": 38,"length": 9,"line": 5,"column": 1}}]}],
///   "number_of_files": 1, "number_of_rules": 2, "threads_count": 1, "start_time": 0.01 }
/// ```
fn try_parse_report(stdout: &str) -> Option<LintResult> {
    let after_line = stdout.trim().strip_prefix(NO_FILES_FOUND);
    let report: Value = serde_json::from_str(after_line.unwrap_or(stdout).trim()).ok()?;
    let fields = [
        "diagnostics",
        "number_of_files",
        "number_of_rules",
        "threads_count",
        "start_time",
    ];
    if !knows_fields(&report, &fields) {
        return None;
    }
    let diagnostics = report.get("diagnostics")?.as_array()?;
    if diagnostics.is_empty() && report["number_of_files"] == 0 {
        let text = after_line.map_or("oxlint: no files checked", |_| NO_FILES_FOUND);
        return Some(LintResult::without_files("oxlint", text));
    }
    let issues = diagnostics
        .iter()
        .map(read_diagnostic)
        .collect::<Option<Vec<_>>>()?;
    // The line does not agree with any other report.
    known_report("oxlint", issues, diagnostics, "/labels/0/span/column")
        .filter(|_| after_line.is_none())
}

/// Read one diagnostic of a JSON report, or `None` if a part of it is not known.
///
/// The page of the rule in `url` proves that `code` names a rule: an error of the type
/// checker has a code of the same form (`typescript(tsconfig-error)`) and no page.
/// The first label is the place that the one-line formats of oxlint show.
fn read_diagnostic(diagnostic: &Value) -> Option<LintIssue> {
    let text = |field| diagnostic.get(field).and_then(Value::as_str);
    let is_empty = |field| {
        diagnostic
            .get(field)
            .is_none_or(|list| list.as_array().is_some_and(Vec::is_empty))
    };
    if !knows_fields(diagnostic, DIAGNOSTIC_FIELDS) || !is_empty("causes") || !is_empty("related") {
        return None;
    }
    let severity = match text("severity")? {
        "error" => LintSeverity::Error,
        "warning" => LintSeverity::Warning,
        "advice" => LintSeverity::Info,
        _ => return None,
    };
    let code = text("code")?;
    let (_, rule) = code.strip_suffix(')')?.split_once('(')?;
    if !text("url")?.ends_with(&format!("/{rule}.html")) {
        return None;
    }
    let line = diagnostic.pointer("/labels/0/span/line")?.as_u64()?;
    Some(LintIssue {
        file: text("filename")?.to_string(),
        line: u32::try_from(line).ok().filter(|line| *line > 0)?,
        rule: code.to_string(),
        message: text("message")?.to_string(),
        severity,
    })
}

/// Tier 1: parse oxlint JSON output (ESLint-compatible schema).
///
/// Format: `[{"filePath": "...", "messages": [{"ruleId": "...", "severity": 2,
///            "message": "...", "line": N, "column": N}]}]`
///
/// `severity` values: 2 = error, 1 = warning, 0 = off.
fn try_parse_json(stdout: &str) -> Option<LintResult> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(stdout.trim()).ok()?;

    // An empty array is valid — means clean run
    let mut issues: Vec<LintIssue> = Vec::new();
    let mut entries = Vec::new();

    for file_entry in &arr {
        let file_path = file_entry
            .get("filePath")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        // An entry without a message list is another format, not a clean file.
        let messages = file_entry.get("messages")?.as_array()?;

        for msg in messages {
            let rule_id = msg
                .get("ruleId")
                .and_then(|v| v.as_str())
                .unwrap_or(UNKNOWN_RULE)
                .to_string();
            let message = msg
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let line = msg
                .get("line")
                .and_then(|v| v.as_u64())
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            let severity_code = msg.get("severity").and_then(|v| v.as_u64()).unwrap_or(1);

            let severity = match severity_code {
                2 => LintSeverity::Error,
                1 => LintSeverity::Warning,
                _ => LintSeverity::Info,
            };

            entries.push(msg);
            issues.push(LintIssue {
                file: file_path.clone(),
                line,
                rule: rule_id,
                message,
                severity,
            });
        }
    }

    let reads_all = arr
        .iter()
        .all(|file| knows_fields(file, super::eslint::FILE_FIELDS));
    let report = report_with_list("oxlint", issues, &entries, "/column", reads_all);
    Some(report)
}

/// Tier 2: regex on oxlint fancy (Rust-style) text output.
///
/// Pairs `  × rule-name` / `  ⚠ rule-name` lines with the following
/// `╭─[file:line:col]` location marker.
fn try_parse_fancy_regex(text: &str) -> Option<LintResult> {
    let mut issues: Vec<LintIssue> = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        // Look for a rule name line
        if let Some(rule_caps) = RE_OXLINT_RULE.captures(lines[i]) {
            let rule = rule_caps[1].trim().to_string();
            // Look ahead for the location marker
            let severity = if lines[i].contains('×') {
                LintSeverity::Error
            } else {
                LintSeverity::Warning
            };

            let mut found_location = false;
            let lookahead_end = lines.len().min(i + 4);
            let lookahead = &lines[(i + 1)..lookahead_end];
            for (offset, &lookahead_line) in lookahead.iter().enumerate() {
                if let Some(loc_caps) = RE_OXLINT_LOCATION.captures(lookahead_line) {
                    let file = loc_caps[1].to_string();
                    let line_num: u32 = loc_caps[2].parse().unwrap_or(0);
                    issues.push(LintIssue {
                        file,
                        line: line_num,
                        rule: rule.clone(),
                        message: String::new(),
                        severity,
                    });
                    found_location = true;
                    i += offset + 2;
                    break;
                }
            }
            if !found_location {
                i += 1;
            }
        } else {
            i += 1;
        }
    }

    if issues.is_empty() {
        return None;
    }

    Some(group_issues("oxlint", issues))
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
    use crate::cmd::test_utils::make_output_full;
    use crate::output::canonical::ReportsFailure;

    /// oxlint_fail.json: generated from oxlint v0.3.0 on 2026-04-15.
    /// Contains 3 messages: 1 error (no-unused-vars) + 1 warning (eqeqeq) in app.ts,
    /// 1 warning (no-console) in utils.ts.
    #[test]
    fn test_tier1_json_fail() {
        let input = load_fixture("oxlint_fail.json");
        let result = try_parse_json(&input);
        assert!(result.is_some(), "Expected Tier 1 JSON parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.errors, 1, "Expected 1 error");
        assert_eq!(result.warnings, 2, "Expected 2 warnings");
    }

    /// oxlint_pass.json: empty array — clean run.
    #[test]
    fn test_tier1_json_pass() {
        let input = load_fixture("oxlint_pass.json");
        let result = try_parse_json(&input);
        assert!(
            result.is_some(),
            "Expected Tier 1 to succeed on empty array"
        );
        let result = result.unwrap();
        assert_eq!(result.errors, 0);
        assert_eq!(result.warnings, 0);
        assert!(result.as_ref().contains(" OK"));
    }

    #[test]
    fn test_tier2_fancy_regex() {
        let input = load_fixture("oxlint_text.txt");
        let result = try_parse_fancy_regex(&input);
        assert!(result.is_some(), "Expected Tier 2 regex to succeed");
        let result = result.unwrap();
        assert_eq!(
            result.errors + result.warnings,
            2,
            "Expected 2 total issues"
        );
    }

    #[test]
    fn test_parse_impl_json_produces_full() {
        let input = load_fixture("oxlint_fail.json");
        let output = make_output_full(&input, "", Some(1));
        let result = parse_impl(&output);
        assert!(
            result.is_full(),
            "Expected Full tier, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_impl_text_produces_degraded() {
        let input = load_fixture("oxlint_text.txt");
        let output = make_output_full(&input, "", Some(1));
        let result = parse_impl(&output);
        assert!(
            result.is_degraded(),
            "Expected Degraded from text input, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_impl_garbage_passthrough() {
        let output = make_output_full("random garbage not oxlint output", "", Some(1));
        let result = parse_impl(&output);
        assert!(
            result.is_passthrough(),
            "Expected Passthrough for garbage input"
        );
    }

    #[test]
    fn test_json_severity_mapping() {
        // severity 2 = Error, severity 1 = Warning
        let input = r#"[{"filePath":"a.ts","messages":[{"ruleId":"foo","severity":2,"message":"err","line":1,"column":1},{"ruleId":"bar","severity":1,"message":"warn","line":2,"column":1}]}]"#;
        let result = try_parse_json(input).expect("must parse");
        assert_eq!(result.errors, 1);
        assert_eq!(result.warnings, 1);
    }

    #[test]
    fn test_path_with_spaces() {
        // AD-LINT-21: location markers with spaces in paths
        let input = "  × no-unused-vars\n    ╭─[src/my file.ts:5:7]\n";
        let result = try_parse_fancy_regex(input);
        assert!(result.is_some());
        let result = result.unwrap();
        assert_eq!(result.groups[0].locations[0], "src/my file.ts:5");
    }

    #[test]
    fn a_format_that_the_caller_typed_stays_alone() {
        let args =
            |words: &[&str]| -> Vec<String> { words.iter().map(|w| w.to_string()).collect() };
        for typed in [&["-f", "json", "src"][..], &["--format=json", "src"]] {
            let mut prepared = args(typed);
            prepare_args(&mut prepared);
            assert_eq!(prepared, args(typed));
        }
    }

    /// A snapshot of the oxlint repository at tag `oxlint_v1.94.0`.
    const REPORT: &str = include_str!("../../../tests/fixtures/plain_parity/oxlint_1_94_fail.json");

    #[test]
    fn a_report_with_a_part_that_no_text_form_tells_gives_the_json_report() {
        assert!(try_parse_report(REPORT).unwrap().is_complete());
        let code = "\"code\": \"eslint(no-debugger)\"";
        let severity = "\"severity\": \"error\"";
        let line = "\"line\": 5";
        for (part, changed) in [
            (code, "\"code\": \"typescript(tsconfig-error)\""),
            (code, "\"code\": \"typescript(TS2322)\""),
            (code, "\"code\": null"),
            ("\"url\"", "\"note\""),
            (severity, "\"severity\": \"notice\""),
            (severity, "\"severity\": \"error\",\"causes\": [\"m\"]"),
            (severity, "\"severity\": \"error\",\"related\": [{}]"),
            ("\"filename\": \"test.js\"", "\"filename\": \"\""),
            (line, "\"line\": null"),
            (line, "\"line\": 0"),
        ] {
            assert!(REPORT.contains(part), "{part}");
            let report = REPORT.replacen(part, changed, 1);
            for code in [Some(0), Some(1), None] {
                let result = parse_impl(&make_output_full(&report, "", code));
                assert!(result.is_passthrough(), "{changed}");
                assert_eq!(result.content(), report);
            }
        }
    }

    #[test]
    fn a_rule_with_two_severities_has_a_group_for_each_one() {
        let warning = "\"code\": \"eslint(no-unused-vars)\",\"severity\": \"warning\"";
        let error = warning.replace("\"warning\"", "\"error\"");
        assert!(REPORT.contains(warning));
        let view = try_parse_report(&REPORT.replacen(warning, &error, 1)).unwrap();
        assert!(view.is_complete());
        for group in [
            "(no-unused-vars) (1 error):",
            "(no-unused-vars) (1 warning):",
        ] {
            assert!(view.as_ref().contains(group), "{}", view.as_ref());
        }
    }

    /// The snapshot of a file that does not parse, from the same tag.
    #[test]
    fn a_file_that_does_not_parse_gives_the_json_report() {
        let report = r#"{ "diagnostics": [{"message": "Expected `;` but found `:`","severity": "error","filename": "parser-error.js","labels": [{"label": "`;` expected","span": {"offset": 53,"length": 1,"line": 3,"column": 9}}]}],
              "number_of_files": 1,
              "number_of_rules": 2,
              "threads_count": 1,
              "start_time": 0.019
            }"#;
        assert!(parse_impl(&make_output_full(report, "", Some(1))).is_passthrough());
    }

    /// A finding shows also if the report counts no file, and a report that does not agree
    /// with the line of oxlint stays next to it.
    #[test]
    fn only_a_report_without_a_file_and_a_finding_says_that_no_file_was_checked() {
        let one = "\"number_of_files\": 1";
        assert!(REPORT.contains(one));
        let none = REPORT.replacen(one, "\"number_of_files\": 0", 1);
        assert_eq!(
            try_parse_report(&none).unwrap().as_ref(),
            try_parse_report(REPORT).unwrap().as_ref()
        );
        let empty = r#"{"diagnostics":[],"number_of_files":1}"#;
        assert!(try_parse_report(empty).unwrap().is_proven_clean());
        for report in [REPORT, &none, empty] {
            let text = format!("{NO_FILES_FOUND}\n{report}");
            let result = parse_impl(&make_output_full(&text, "", Some(1)));
            assert!(result.is_passthrough(), "{report}");
            assert_eq!(result.content(), text);
        }
    }

    #[test]
    fn a_list_of_another_shape_is_not_a_clean_result() {
        let json = r#"[{"message":"m","code":"c","severity":"warning","filename":"a.ts"}]"#;
        assert!(try_parse_json(json).is_none());
    }
}
