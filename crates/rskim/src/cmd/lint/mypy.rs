//! mypy parser with three-tier degradation (#104).
//!
//! Executes `mypy` and parses the output into a structured `LintResult`.
//!
//! Three tiers:
//! - **Tier 1 (Full)**: NDJSON parsing (`--output json`)
//! - **Tier 2 (Degraded)**: Regex on default text output
//! - **Tier 3 (Passthrough)**: Raw stdout+stderr concatenation

use std::sync::LazyLock;

use regex::Regex;

use crate::cmd::user_has_flag;
use crate::output::ParseResult;
use crate::output::canonical::{LintIssue, LintResult, LintSeverity};
use crate::output::kept_lines::{Line, lines_of_view};
use crate::runner::CommandOutput;

use super::run_linter_on;
use super::{
    UNKNOWN_RULE, combine_stdout_stderr, group_issues, group_report, list_issues, of_a_run,
    report_with_list,
};
use crate::analytics::CommandType;
use crate::cmd::ToolRunConfig;
use crate::cmd::execution::{FlagEffect, ToolRoute, knows_fields};

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "mypy",
    env_overrides: &[("NO_COLOR", "1"), ("MYPY_FORCE_COLOR", "0")],
    install_hint: "Install mypy: pip install mypy",
    family: "lint",
    skip_ansi_strip: false,
    command_type: CommandType::Lint,
    // 2 is an error that stops mypy, for example a syntax error.
    expected_exit_codes: &[1, 2],
    forward_stderr: false,
    skip_net_savings_guard: false,
    // R3: skim injects `--output json` when the user did not supply `--output`.
    // With JSON output, mypy emits nothing on exit 0 (no issues).  Synthesize
    // the human-readable success line so the agent is never left with blank output.
    synthesize_success_line: Some("mypy OK 0 issues"),
    raw_override: None,
    never_passthrough: false,
};

// Static regex pattern compiled once via LazyLock.
static RE_MYPY_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(.+):(\d+):\s+(error|warning|note):\s+(.+?)(?:\s+\[(\S+)\])?$").unwrap()
});

/// The line of a run without an error.
static RE_MYPY_SUCCESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^Success: no issues found in \d+ source files?$").expect("valid regex")
});

/// `Found 3 errors in 2 files (checked 5 source files)`
static RE_MYPY_TOTALS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Found \d+ errors? in \d+ files? \(.*\)$").unwrap());

/// Run `skim mypy [args...]`.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    let route = ToolRoute::FlagMatters(effect_of_json);
    run_linter_on(route, CONFIG, args, ctx, prepare_args, parse_impl)
}

/// mypy passes a run with notes only, but not with `--output json`: `main` in
/// `mypy/main.py` compares the number of messages with the number of the ones that have
/// the text `: note:` (`count_stats` in `mypy/util.py`), and a JSON entry does not.
fn effect_of_json(output: &CommandOutput) -> Option<FlagEffect> {
    let is_note = |line: &str| {
        serde_json::from_str::<serde_json::Value>(line)
            .is_ok_and(|entry| is_known_entry(&entry) && entry["severity"] == "note")
    };
    let only_notes = !output.stdout.is_empty() && output.stdout.lines().all(is_note);
    let fails_a_pass = output.exit_code == Some(1) && output.stderr.is_empty() && only_notes;
    fails_a_pass.then_some(FlagEffect::FailsAPass)
}

/// Inject `--output json` if the user did not choose a format (`--output`, `-O`).
fn prepare_args(cmd_args: &mut Vec<String>) {
    if !user_has_flag(cmd_args, &["--output"]) && !cmd_args.iter().any(|a| a.starts_with("-O")) {
        cmd_args.insert(0, "json".to_string());
        cmd_args.insert(0, "--output".to_string());
    }
}

/// The view of the plain text of a run without an error: the line about the
/// success, and each other line, for example a note, up to the bound of
/// [`lines_of_view`].
fn clean_text(stdout: &str) -> Option<LintResult> {
    let mut success = false;
    let other = lines_of_view(stdout.lines(), |line| {
        if RE_MYPY_SUCCESS.is_match(line) {
            success = true;
            Line::Known
        } else {
            Line::Unknown
        }
    })?;
    let is_error = |line: &String| {
        let found = RE_MYPY_LINE.captures(line);
        found.is_some_and(|found| &found[3] == "error") || RE_MYPY_TOTALS.is_match(line)
    };
    if !success || other.iter().any(is_error) {
        return None;
    }
    let report = group_report("mypy", vec![], true);
    Some(match other.is_empty() {
        true => report,
        false => report.with_note(other.join("\n")),
    })
}

/// Three-tier parse function for mypy output.
pub(crate) fn parse_impl(output: &CommandOutput) -> ParseResult<LintResult> {
    if let Some(mut result) = try_parse_json(&output.stdout) {
        // mypy stopped at an error, and only its plain text says so.
        if output.exit_code == Some(2) {
            result = result.with_note("(errors prevented further checking)".to_string());
        }
        return ParseResult::Full(of_a_run(result, output.exit_code));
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
            vec!["mypy: JSON parse failed, using regex".to_string()],
        );
    }

    ParseResult::Passthrough(combined.into_owned())
}

// ============================================================================
// Tier 1: NDJSON parsing
// ============================================================================

/// The fields of an entry in mypy 1.11 to 1.20 (`JSONFormatter` in
/// `mypy/error_formatter.py`). The columns and `end_line` only narrow the place.
const ENTRY_FIELDS: &[&str] = &[
    "file",
    "line",
    "column",
    "end_line",
    "end_column",
    "message",
    "hint",
    "code",
    "severity",
];

/// Whether the summary has the place and each text of `entry`. A field, a severity or a
/// type that mypy does not have can hold a cause that the summary does not show.
fn is_known_entry(entry: &serde_json::Value) -> bool {
    let text = |field| entry.get(field).and_then(|value| value.as_str());
    let text_or_null =
        |field| text(field).is_some() || entry.get(field).is_none_or(|value| value.is_null());
    knows_fields(entry, ENTRY_FIELDS)
        && text("file").is_some_and(|file| !file.is_empty())
        && entry.get("line").is_some_and(serde_json::Value::is_i64)
        && matches!(text("severity"), Some("error" | "note"))
        && text("message").is_some_and(|message| !message.trim().is_empty())
        && text_or_null("hint")
        && text_or_null("code")
}

/// The message of an entry, with each note of mypy marked as one.
///
/// mypy gives the notes of an error in `hint`, one on each line. A note about another
/// place is an entry of its own.
fn message_with_notes(message: &str, hint: &str, severity: &LintSeverity) -> String {
    let mark = if *severity == LintSeverity::Info {
        "note: "
    } else {
        ""
    };
    let notes: String = hint.lines().map(|note| format!("\nnote: {note}")).collect();
    format!("{mark}{message}{notes}")
}

/// The codes that plain mypy shows next to a note (`SHOW_NOTE_CODES` in
/// `mypy/errors.py`).
pub(super) const SHOWN_NOTE_CODES: &[&str] = &["annotation-unchecked", "deprecated"];

/// Parse mypy NDJSON output format.
///
/// mypy `--output json` produces one JSON object per line (NDJSON):
/// ```json
/// {"file": "...", "line": 10, "column": 5, "message": "...", "hint": null, "code": "...", "severity": "error"}
/// ```
fn try_parse_json(stdout: &str) -> Option<LintResult> {
    let mut issues: Vec<LintIssue> = Vec::new();
    let mut any_parsed = false;
    let mut knows_each_line = true;

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            knows_each_line &= RE_MYPY_TOTALS.is_match(trimmed);
            continue;
        };

        // Must have at least "file" and "line" fields to be a valid mypy JSON entry
        let (Some(file), Some(line_num)) = (
            value.get("file").and_then(|v| v.as_str()),
            value.get("line").and_then(|v| v.as_i64()),
        ) else {
            knows_each_line = false;
            continue;
        };

        any_parsed = true;
        knows_each_line &= is_known_entry(&value);

        let severity_str = value
            .get("severity")
            .and_then(|v| v.as_str())
            .unwrap_or("error");
        let severity = match severity_str {
            "error" => LintSeverity::Error,
            "warning" => LintSeverity::Warning,
            "note" => LintSeverity::Info,
            _ => LintSeverity::Error,
        };

        let code = value
            .get("code")
            .and_then(|v| v.as_str())
            .unwrap_or(UNKNOWN_RULE);
        let text = |field| value.get(field).and_then(|v| v.as_str()).unwrap_or("");

        issues.push(LintIssue {
            file: file.to_string(),
            // An error of the whole file has the line -1.
            line: u32::try_from(line_num.max(0)).unwrap_or(u32::MAX),
            rule: code.to_string(),
            message: message_with_notes(text("message"), text("hint"), &severity),
            severity,
        });
    }

    if !any_parsed {
        return None;
    }

    let reads_all = knows_each_line;
    if issues.iter().all(|i| i.severity == LintSeverity::Info) {
        let unit = if issues.len() == 1 { "note" } else { "notes" };
        let list = list_issues("mypy", &issues, &[], "");
        let text = format!("mypy 0 errors, {} {unit}\n{list}", issues.len());
        let mut report = group_report("mypy", issues, reads_all).with_text(text.clone());
        // The text has each note, so it needs no hint about more output.
        report.list = Some((text, true));
        return Some(report);
    }
    Some(report_with_list("mypy", issues, &[], "", reads_all).whole_list_if(true))
}

// ============================================================================
// Tier 2: regex fallback
// ============================================================================

/// Parse mypy default text output via regex.
///
/// Format: `file:line: error: message [code]`
fn try_parse_regex(text: &str) -> Option<LintResult> {
    let mut issues: Vec<LintIssue> = Vec::new();

    for line in text.lines() {
        if let Some(caps) = RE_MYPY_LINE.captures(line) {
            let file = caps[1].to_string();
            let line_num: u32 = caps[2].parse().unwrap_or(0);
            let severity = match &caps[3] {
                "error" => LintSeverity::Error,
                "warning" => LintSeverity::Warning,
                "note" => LintSeverity::Info,
                _ => LintSeverity::Error,
            };
            let message = caps[4].to_string();
            let code = caps
                .get(5)
                .map(|m| m.as_str().to_string())
                .unwrap_or_else(|| UNKNOWN_RULE.to_string());

            issues.push(LintIssue {
                file,
                line: line_num,
                rule: code,
                message,
                severity,
            });
        }
    }

    if issues.is_empty() {
        return None;
    }

    Some(group_issues("mypy", issues))
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    use crate::cmd::lint::load_lint_fixture as load_fixture;
    use crate::cmd::test_utils::make_output_full;

    #[test]
    fn test_tier1_mypy_fail() {
        let input = load_fixture("mypy_fail.json");
        let result = try_parse_json(&input);
        assert!(result.is_some(), "Expected Tier 1 NDJSON parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.errors, 3);
        assert_eq!(result.warnings, 0);
    }

    #[test]
    fn test_tier2_mypy_regex() {
        let input = load_fixture("mypy_text.txt");
        let result = try_parse_regex(&input);
        assert!(result.is_some(), "Expected Tier 2 regex parse to succeed");
        let result = result.unwrap();
        assert_eq!(result.errors, 3);
    }

    #[test]
    fn test_parse_impl_json_produces_full() {
        let input = load_fixture("mypy_fail.json");
        let output = make_output_full(&input, "", Some(1));
        let result = parse_impl(&output);
        assert!(result.is_full());
    }

    #[test]
    fn test_parse_impl_text_produces_degraded() {
        let input = load_fixture("mypy_text.txt");
        let output = make_output_full(&input, "", Some(1));
        let result = parse_impl(&output);
        assert!(
            result.is_degraded(),
            "Expected Degraded parse result, got {}",
            result.tier_name()
        );
    }

    /// R3: skim-injected --output json + exit 0 + no issues → must NOT be empty.
    /// Raw `mypy` prints "Success: no issues found in N source files" on clean runs;
    /// skim's JSON injection makes stdout empty → the agent sees a false blank slate.
    #[test]
    fn test_r3_mypy_success_not_empty_when_skim_injected() {
        // Simulate: mypy exits 0, stdout empty (JSON mode, no issues).
        // parse_impl receives empty stdout → Passthrough("").
        // The executor knob must synthesize a success line.
        // We test parse_impl itself here (it returns Passthrough); the synthesis
        // happens in run_parsed_command_with_exit. Test the parse output directly.
        let output = make_output_full("", "", Some(0));
        let result = parse_impl(&output);
        // parse returns Passthrough("") — knob not yet wired; this test pins behavior
        assert!(
            result.is_passthrough(),
            "empty NDJSON stdout → Passthrough tier: {}",
            result.tier_name()
        );
        assert!(
            result.content().trim().is_empty(),
            "passthrough content must be empty before synthesis: {}",
            result.content()
        );
    }

    /// R3: AC-F2.4 — user-passed --output flag suppresses synthesis.
    /// If the user explicitly passed --output, skim does NOT inject it,
    /// so the empty output is valid machine JSON (not a skim-induced hole).
    #[test]
    fn test_r3_user_passed_output_flag_skips_injection() {
        // Confirm prepare_args skips injection when user has --output.
        let mut args = vec![
            "--output".to_string(),
            "json".to_string(),
            "src/".to_string(),
        ];
        let had_before = crate::cmd::user_has_flag(&args, &["--output"]);
        prepare_args(&mut args);
        assert!(had_before, "user had --output before prepare_args");
        // After prepare_args, --output json should appear only once.
        let count = args
            .windows(2)
            .filter(|w| w[0] == "--output" && w[1] == "json")
            .count();
        assert_eq!(
            count, 1,
            "prepare_args must not double-inject --output json"
        );
    }

    #[test]
    fn test_parse_impl_garbage_produces_passthrough() {
        let output = make_output_full("random garbage", "", Some(1));
        let result = parse_impl(&output);
        assert!(result.is_passthrough());
    }

    #[test]
    fn an_error_of_the_whole_file_counts() {
        let json = r#"{"file":"a.py","line":-1,"message":"m","code":"misc","severity":"error"}"#;
        let result = try_parse_json(json).unwrap();
        assert_eq!(result.errors, 1);
        assert!(result.as_ref().contains("a.py:0"));
    }

    #[test]
    fn notes_alone_are_not_a_clean_result() {
        let json = r#"{"file":"a.py","line":3,"message":"Revealed type is int","code":"misc","severity":"note"}"#;
        let result = try_parse_json(json).unwrap();
        assert!(!result.as_ref().contains("OK"), "{}", result.as_ref());
        assert!(result.as_ref().contains("\na.py\n 3 note: "));
    }
}
