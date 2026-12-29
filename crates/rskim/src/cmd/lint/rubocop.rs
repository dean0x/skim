//! RuboCop parser with three-tier degradation (#118).
//!
//! Executes `rubocop` and parses the output into a structured `LintResult`.
//!
//! Three tiers:
//! - **Tier 1 (Full)**: JSON array parsing (`--format json`)
//! - **Tier 2 (Degraded)**: Regex on default formatter output
//! - **Tier 3 (Passthrough)**: Raw stdout+stderr concatenation

use std::sync::LazyLock;

use regex::Regex;

use crate::cmd::user_has_flag;
use crate::output::ParseResult;
use crate::output::canonical::{LintIssue, LintResult, LintSeverity};
use crate::output::kept_lines::{Line, lines_of_view};
use crate::runner::CommandOutput;

use super::run_linter;
use super::{UNKNOWN_RULE, combine_stdout_stderr, group_issues, group_report};
use crate::analytics::CommandType;
use crate::cmd::ToolRunConfig;
use crate::cmd::execution::knows_fields;

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "rubocop",
    env_overrides: &[("NO_COLOR", "1")],
    install_hint: "Install RuboCop: gem install rubocop",
    family: "lint",
    skip_ansi_strip: false,
    command_type: CommandType::Lint,
    expected_exit_codes: &[1],
    forward_stderr: false,
    skip_net_savings_guard: false,
    // rubocop JSON mode outputs `{"summary": {...}}` even on 0 offenses — Full tier is never empty.
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

/// `file:line:col: S: CopName: message`
/// Letter codes: C=convention, R=refactor, W=warning, E=error, F=fatal, I=info
static RE_RUBOCOP_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(.+):(\d+):\d+: ([CRWEFI]): (.+?): (.+)$").expect("valid regex")
});

/// The lines of the progress format that tell nothing: the start and the dots of
/// clean files.
static RE_RUBOCOP_PROGRESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:Inspecting \d+ files?|\.+)$").expect("valid regex"));

static RE_RUBOCOP_CLEAN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\d+ files? inspected, no offenses detected$").expect("valid regex")
});

/// The view of the plain text of a run without an offense: the line that says so,
/// and each line without a known form, up to the bound of [`lines_of_view`].
fn clean_text(stdout: &str) -> Option<LintResult> {
    let mut clean = false;
    let other = lines_of_view(stdout.lines(), |line| {
        if RE_RUBOCOP_CLEAN.is_match(line) {
            clean = true;
        } else if !RE_RUBOCOP_PROGRESS.is_match(line) {
            return Line::Unknown;
        }
        Line::Known
    })?;
    let report = group_report("rubocop", vec![], true);
    clean.then(|| match other.is_empty() {
        true => report,
        false => report.with_note(other.join("\n")),
    })
}

/// Run `skim rubocop [args...]`.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    run_linter(CONFIG, args, ctx, prepare_args, parse_impl)
}

/// Inject `--format json` unless the user already specified a format or
/// is using auto-correct flags (which change the output structure).
fn prepare_args(cmd_args: &mut Vec<String>) {
    if !user_has_flag(
        cmd_args,
        &[
            "--format",
            "-f",
            "-a",
            "-A",
            "--autocorrect",
            "--autocorrect-all",
        ],
    ) {
        cmd_args.insert(0, "json".to_string());
        cmd_args.insert(0, "--format".to_string());
    }
}

/// Three-tier parse function for rubocop output.
pub(crate) fn parse_impl(output: &CommandOutput) -> ParseResult<LintResult> {
    if let Some(result) = try_parse_json(&output.stdout) {
        return ParseResult::Full(result);
    }

    if matches!(output.exit_code, None | Some(0))
        && let Some(result) = clean_text(&output.stdout)
    {
        return ParseResult::Full(result);
    }

    let combined = combine_stdout_stderr(output);

    if let Some(result) = try_parse_regex(&combined) {
        return ParseResult::Degraded(
            result,
            vec!["rubocop: JSON parse failed, using regex".to_string()],
        );
    }

    ParseResult::Passthrough(combined.into_owned())
}

// ============================================================================
// Tier 1: JSON parsing
// ============================================================================

/// Parse RuboCop JSON output format.
///
/// RuboCop `--format json` produces:
/// ```json
/// {"files": [{"path": "...", "offenses": [{"cop_name": "...", "severity": "convention", "message": "...", "location": {"start_line": N}}]}]}
/// ```
fn try_parse_json(stdout: &str) -> Option<LintResult> {
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    let files = v.get("files")?.as_array()?;

    let mut issues: Vec<LintIssue> = Vec::new();

    for file_entry in files {
        let file_path = file_entry.get("path")?.as_str()?;
        let offenses = file_entry.get("offenses")?.as_array()?;

        for offense in offenses {
            let cop_name = offense
                .get("cop_name")
                .and_then(|v| v.as_str())
                .unwrap_or(UNKNOWN_RULE);
            let severity_str = offense
                .get("severity")
                .and_then(|v| v.as_str())
                .unwrap_or("convention");
            let message = offense
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let start_line = offense
                .get("location")
                .and_then(|l| l.get("start_line"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0);

            let severity = severity_to_enum(severity_str);

            issues.push(LintIssue {
                file: file_path.to_string(),
                line: u32::try_from(start_line).unwrap_or(u32::MAX),
                rule: cop_name.to_string(),
                message: message.to_string(),
                severity,
            });
        }
    }

    // Each offense fails the run, whatever its severity.
    let total = v
        .pointer("/summary/offense_count")
        .and_then(serde_json::Value::as_u64);
    let reads_all = knows_fields(&v, &["metadata", "files", "summary"])
        && total.is_none_or(|total| total == issues.len() as u64);
    Some(group_report("rubocop", issues, reads_all))
}

fn severity_to_enum(s: &str) -> LintSeverity {
    match s {
        "error" | "fatal" => LintSeverity::Error,
        "info" => LintSeverity::Info,
        _ => LintSeverity::Warning, // warning, convention, refactor
    }
}

// ============================================================================
// Tier 2: regex fallback
// ============================================================================

/// Parse RuboCop default formatter output via regex.
///
/// Format: `file.rb:10:5: C: Style/StringLiterals: Prefer single-quoted strings`
fn try_parse_regex(text: &str) -> Option<LintResult> {
    let mut issues: Vec<LintIssue> = Vec::new();

    for line in text.lines() {
        if let Some(caps) = RE_RUBOCOP_LINE.captures(line) {
            let file = caps[1].to_string();
            let line_num: u32 = caps[2].parse().unwrap_or(0);
            let letter = &caps[3];
            let cop_name = caps[4].to_string();
            let message = caps[5].to_string();

            let severity = match letter {
                "C" | "R" | "W" => LintSeverity::Warning,
                "E" | "F" => LintSeverity::Error,
                _ => LintSeverity::Info,
            };

            issues.push(LintIssue {
                file,
                line: line_num,
                rule: cop_name,
                message,
                severity,
            });
        }
    }

    if issues.is_empty() {
        return None;
    }

    Some(group_issues("rubocop", issues))
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::make_output_full;

    const RUBOCOP_PASS_JSON: &str = r#"{"metadata":{"rubocop_version":"1.65.0","ruby_engine":"ruby","ruby_version":"3.3.0","ruby_patchlevel":"0","ruby_platform":"arm64-darwin23"},"files":[{"path":"app/models/user.rb","offenses":[]}],"summary":{"offense_count":0,"target_file_count":1,"inspected_file_count":1}}"#;

    const RUBOCOP_FAIL_JSON: &str = r#"{"metadata":{"rubocop_version":"1.65.0","ruby_engine":"ruby","ruby_version":"3.3.0","ruby_patchlevel":"0","ruby_platform":"arm64-darwin23"},"files":[{"path":"app/models/user.rb","offenses":[{"severity":"convention","message":"Use single-quoted strings when you don't need string interpolation or special symbols.","cop_name":"Style/StringLiterals","correctable":true,"location":{"start_line":5,"start_column":10,"last_line":5,"last_column":20,"length":11,"line":5,"column":10}},{"severity":"error","message":"Useless assignment to variable - `foo`.","cop_name":"Lint/UselessAssignment","correctable":false,"location":{"start_line":12,"start_column":5,"last_line":12,"last_column":7,"length":3,"line":12,"column":5}}]}],"summary":{"offense_count":2,"target_file_count":1,"inspected_file_count":1}}"#;

    const RUBOCOP_TEXT: &str = "Inspecting 1 file\nW\n\nOffenses:\n\napp/models/user.rb:5:10: C: Style/StringLiterals: Use single-quoted strings.\napp/models/user.rb:12:5: E: Lint/UselessAssignment: Useless assignment to `foo`.\n\n1 file inspected, 2 offenses detected, 1 offense auto-correctable\n";

    #[test]
    fn test_rubocop_tier1_pass() {
        let result = try_parse_json(RUBOCOP_PASS_JSON);
        assert!(result.is_some(), "Expected JSON parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.errors, 0);
        assert_eq!(r.warnings, 0);
        assert!(r.as_ref().contains(" OK"));
    }

    #[test]
    fn test_rubocop_tier1_fail() {
        let result = try_parse_json(RUBOCOP_FAIL_JSON);
        assert!(result.is_some(), "Expected JSON parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.errors, 1);
        // Convention → Warning
        assert_eq!(r.warnings, 1);
        assert_eq!(r.groups.len(), 2);
    }

    #[test]
    fn test_rubocop_tier2_regex() {
        let result = try_parse_regex(RUBOCOP_TEXT);
        assert!(result.is_some(), "Expected regex parse to succeed");
        let r = result.unwrap();
        assert_eq!(r.errors, 1);
        // C letter → Warning
        assert_eq!(r.warnings, 1);
    }

    #[test]
    fn test_rubocop_tier3_passthrough() {
        let output = make_output_full(
            "completely unparseable output\nno json no regex",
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

    #[test]
    fn test_parse_impl_json_produces_full() {
        let output = make_output_full(RUBOCOP_FAIL_JSON, "", Some(1));
        let result = parse_impl(&output);
        assert!(
            result.is_full(),
            "Expected Full, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_impl_text_produces_degraded() {
        let output = make_output_full(RUBOCOP_TEXT, "", Some(1));
        let result = parse_impl(&output);
        assert!(
            result.is_degraded(),
            "Expected Degraded, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_flag_injection_skipped_when_format_present() {
        let args = vec!["--format".to_string(), "progress".to_string()];
        assert!(user_has_flag(
            &args,
            &[
                "--format",
                "-f",
                "-a",
                "-A",
                "--autocorrect",
                "--autocorrect-all"
            ]
        ));
    }

    #[test]
    fn test_flag_injection_skipped_when_autocorrect_present() {
        let args = vec!["-a".to_string()];
        assert!(user_has_flag(
            &args,
            &[
                "--format",
                "-f",
                "-a",
                "-A",
                "--autocorrect",
                "--autocorrect-all"
            ]
        ));
    }

    #[test]
    fn convention_and_refactor_offenses_count_as_warnings() {
        let json = r#"{"files":[{"path":"a.rb","offenses":[{"cop_name":"A","severity":"convention","message":"m","location":{"start_line":1}},{"cop_name":"B","severity":"refactor","message":"m","location":{"start_line":2}}]}]}"#;
        assert_eq!(try_parse_json(json).unwrap().warnings, 2);
        let text = "a.rb:1:1: C: A: m\na.rb:2:1: R: B: m\n";
        assert_eq!(try_parse_regex(text).unwrap().warnings, 2);
    }
}
