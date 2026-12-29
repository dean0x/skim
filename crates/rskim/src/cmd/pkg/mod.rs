//! Package manager handler — dispatches to package manager parsers (#105)
//!
//! Called via flat dispatch: `skim <tool> [subcmd] [args...]`. Supported
//! tools: `npm`, `pnpm`, `pip`, `cargo`.

mod cargo;
mod npm;
mod pip;
mod pnpm;
mod yarn;

use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use crate::cmd::execution::{parser_input, raw_unless_view_is_proven};
use crate::output::ParseResult;
use crate::output::canonical::{PkgOperation, PkgResult, ReportsFailure};
use crate::output::kept_lines::{Line, lines_of_view};
use crate::runner::CommandOutput;

/// Known package manager tools that the pkg handler can dispatch to.
pub(crate) const KNOWN_TOOLS: &[&str] = &["cargo", "npm", "pip", "pnpm", "yarn"];

/// Entry point for `skim <tool> [subcmd] [args...]` (pkg handler).
///
/// If no tool is specified or `--help` / `-h` is passed, prints usage
/// and exits. Otherwise dispatches to the tool-specific handler.
pub(crate) fn run(
    args: &[String],
    analytics: &crate::analytics::AnalyticsConfig,
) -> anyhow::Result<ExitCode> {
    if args.is_empty() || crate::cmd::wants_skim_help(args) {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }

    let (filtered_args, show_stats) = crate::cmd::extract_show_stats(args);
    let (json_args, json_output) = crate::cmd::extract_json_flag(&filtered_args);

    let Some((tool_name, tool_args)) = json_args.split_first() else {
        print_help();
        return Ok(ExitCode::SUCCESS);
    };

    let rec = crate::analytics::RecordingContext {
        enabled: analytics.enabled,
        command_type: crate::analytics::CommandType::Pkg,
        parse_tier: None,
        session_id: analytics.session_id.as_deref(),
    };

    match tool_name.as_str() {
        "npm" => npm::run(tool_args, show_stats, json_output, rec),
        "pnpm" => pnpm::run(tool_args, show_stats, json_output, rec),
        "pip" => pip::run(tool_args, show_stats, json_output, rec),
        "cargo" => cargo::run(tool_args, show_stats, json_output, rec),
        "yarn" => yarn::run(tool_args, show_stats, json_output, rec),
        tool => {
            let safe_tool = crate::cmd::sanitize_for_display(tool);
            eprintln!(
                "skim: unknown tool '{safe_tool}'\n\
                 Available tools: {}\n\
                 Run 'skim <tool> --help' for usage information",
                KNOWN_TOOLS.join(", ")
            );
            Ok(ExitCode::FAILURE)
        }
    }
}

/// Re-export shared helper for child module use.
pub(super) use super::combine_output;

/// Configuration for a package subcommand invocation.
///
/// Groups the constant parts of a `run_parsed_command_with_mode` call so
/// that each `run_*` function only specifies what differs (flag injection
/// and parse function).
pub(super) struct PkgSubcommandConfig<'a> {
    pub program: &'a str,
    pub subcommand: &'a str,
    /// Only read-only query routes may use the bounded readiness window.
    pub stdin: crate::cmd::stdin_wait::StdinRead,
    /// Exit codes that mean "ran fine, findings present" rather than an
    /// unexpected failure (#317). Most subcommands exit `1` on findings, but
    /// `yarn audit` uses a severity bitmask (`1|2|4|8|16`, OR-combined), so it
    /// declares the full `1..=31` range. Threaded into `classify_exit` so a
    /// findings exit is compressed instead of raw-forwarded.
    pub expected_exit_codes: &'a [i32],
    /// Whether to forward the stderr of a child that passed (#317). The stderr of a
    /// failed child always shows. This is `false` at every
    /// construction site — but it must be explicit so every site is auditable and
    /// uniform with `ToolRunConfig` / `ParsedCommandConfig`.
    pub forward_stderr: bool,
    pub env_overrides: &'a [(&'a str, &'a str)],
    pub install_hint: &'a str,
}

/// Shared helper that eliminates the repetitive `run_*` boilerplate
/// across all package manager subcommand parsers.
///
/// Builds the argument list, applies flag injection, detects stdin,
/// and delegates to `run_parsed_command_with_mode`.
///
/// A failed run gives the tool's own text if the parser did not prove its
/// summary. JSON on stdout is always a report that the reader asked for. An error
/// report, `{"error": {"summary": ...}}`, is not a package list in piped text too.
pub(super) fn run_pkg_subcommand<T>(
    config: PkgSubcommandConfig<'_>,
    user_args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
    inject_flags: impl FnOnce(&mut Vec<String>),
    parse_fn: impl FnOnce(&CommandOutput) -> ParseResult<T>,
) -> anyhow::Result<ExitCode>
where
    T: AsRef<str> + serde::Serialize + ReportsFailure,
{
    let mut cmd_args: Vec<String> = vec![config.subcommand.to_string()];
    cmd_args.extend(user_args.iter().cloned());
    inject_flags(&mut cmd_args);

    let stdin = config.stdin.for_args(user_args);

    crate::cmd::run_parsed_command_with_mode(
        crate::cmd::ParsedCommandConfig {
            program: config.program,
            args: &cmd_args,
            env_overrides: config.env_overrides,
            install_hint: config.install_hint,
            stdin,
            show_stats,
            output_format: crate::cmd::OutputFormat::default(),
            family: "pkg",
            skip_ansi_strip: false,
            rec,
            // Per-subcommand: `1` for most (npm audit vulnerabilities, npm
            // outdated packages, pip check conflicts), the severity-bitmask
            // range for `yarn audit`. See `PkgSubcommandConfig`.
            expected_exit_codes: config.expected_exit_codes,
            // Only for a child that passed; the stderr of a failed child always
            // shows. Threaded from the construction site so every caller is
            // explicit and auditable (#317).
            forward_stderr: config.forward_stderr,
            skip_net_savings_guard: false,
            // pkg commands (audit, install, etc.) always produce structured output on success.
            synthesize_success_line: None,
            raw_override: None,
            never_passthrough: false,
        },
        |output| {
            if is_error_report(&output.stdout) {
                return ParseResult::Passthrough(output.stdout.clone());
            }
            let parsed = parse_fn(&parser_input(output));
            raw_unless_view_is_proven(parsed, output.exit_code != Some(0), || {
                output.stdout.clone()
            })
        },
    )
}

/// The forms of the lines on stdout of one install command.
pub(super) struct InstallText {
    pub(super) tool: &'static str,
    /// A line that tells only the progress of the run, or a count that the view has.
    pub(super) progress: &'static LazyLock<Regex>,
    /// A line that tells what the run changed. It stays.
    pub(super) change: &'static LazyLock<Regex>,
    /// A line that tells that the run ended.
    pub(super) end: &'static LazyLock<Regex>,
}

/// The view of an install that passed: `counts` of added and removed packages from
/// stdout, and each line that is no progress, up to the bound of [`lines_of_view`].
/// A line of an error gives `None`. The view does not stand for stderr, so each line
/// of stderr shows next to it.
pub(super) fn passed_install(
    text: &InstallText,
    output: &CommandOutput,
    counts: impl FnOnce(&str) -> (usize, usize),
) -> Option<PkgResult> {
    if !matches!(output.exit_code, None | Some(0)) {
        return None;
    }
    let mut ended = false;
    let kept = lines_of_view(output.stdout.lines(), |line| {
        ended |= text.end.is_match(line);
        if text.change.is_match(line) {
            Line::Shown(line.to_string())
        } else if text.progress.is_match(line) {
            Line::Known
        } else {
            Line::Unknown
        }
    })?;
    let fails = |line: &String| {
        let line = line.trim_start();
        ["ERR", "Error", "error"]
            .iter()
            .any(|sign| line.starts_with(sign))
    };
    if !ended || kept.iter().any(fails) {
        return None;
    }
    let (added, removed) = counts(&output.stdout);
    let shown = kept.iter().map(String::as_str);
    let warnings = warning_lines(shown.chain(output.stderr.lines()));
    let result = install_view(text.tool, [added, removed, 0], warnings, kept);
    Some(result.complete_if(true))
}

/// The view of an install with the numbers of added, removed and changed packages. One
/// warning can have more than one line, so the first line says that it counts lines.
fn install_view(
    tool: &str,
    [added, removed, changed]: [usize; 3],
    warning_lines: usize,
    kept: Vec<String>,
) -> PkgResult {
    let operation = PkgOperation::Install {
        added,
        removed,
        changed,
        warnings: warning_lines,
    };
    let result = PkgResult::new(tool.to_string(), operation, true, kept);
    if warning_lines == 0 {
        return result;
    }
    result.with_summary(&format!(
        "{tool} install added: {added} removed: {removed} changed: {changed} warning lines: {warning_lines}"
    ))
}

/// A line that starts with the warning sign of a package tool: `WARNING: ` (pip, also with
/// an indent), `npm warn `, ` WARN  ` (pnpm, also behind the folder of a workspace project
/// and a `|`) or `warning ` (yarn).
static RE_WARNING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\S+ *\|)?\s*(?:npm )?(?:WARNING|WARN|warning|warn)(?::|\s|$)")
        .expect("valid regex")
});

/// The number of lines with a warning.
fn warning_lines<'a>(lines: impl Iterator<Item = &'a str>) -> usize {
    lines.filter(|line| RE_WARNING.is_match(line)).count()
}

/// Whether `stdout` is the JSON that npm prints when the command itself failed:
/// `{"error": {"code": "E404", "summary": "...", "detail": "..."}}`.
///
/// A package with the name `error` has no `summary`. `npm ls` adds the same key
/// to its package list, and its parser reads that list.
fn is_error_report(stdout: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(stdout) else {
        return false;
    };
    value.pointer("/error/summary").is_some() && value.get("dependencies").is_none()
}

fn print_help() {
    println!("skim <tool> [subcmd] [args...]");
    println!();
    println!("  Parse package manager output for AI context windows.");
    println!();
    println!("Available tools:");
    for tool in KNOWN_TOOLS {
        println!("  {tool}");
    }
    println!();
    println!("Examples:");
    println!("  skim npm install              Run npm install");
    println!("  skim npm audit                Run npm audit");
    println!("  skim npm outdated             Run npm outdated");
    println!("  skim pip install flask        Run pip install flask");
    println!("  skim pip check                Run pip check");
    println!("  skim cargo audit              Run cargo audit");
    println!("  skim pnpm install             Run pnpm install");
    println!("  npm install 2>&1 | skim npm install  Pipe npm output");
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;

    // ========================================================================
    // sanitize_for_display
    // ========================================================================

    #[test]
    fn test_sanitize_ascii_passthrough() {
        assert_eq!(
            crate::cmd::sanitize_for_display("hello-world"),
            "hello-world"
        );
    }

    #[test]
    fn test_sanitize_strips_escape_sequences() {
        // ANSI escape: \x1b[31m (set red color)
        let malicious = "\x1b[31mevil\x1b[0m";
        let sanitized = crate::cmd::sanitize_for_display(malicious);
        assert!(!sanitized.contains('\x1b'));
        assert_eq!(sanitized, "?[31mevil?[0m");
    }

    #[test]
    fn test_sanitize_truncates_long_input() {
        let long_input = "a".repeat(200);
        let sanitized = crate::cmd::sanitize_for_display(&long_input);
        assert_eq!(sanitized.len(), 64);
    }

    #[test]
    fn test_sanitize_replaces_control_chars() {
        let input = "hello\0world\ttab\nnewline";
        let sanitized = crate::cmd::sanitize_for_display(input);
        assert_eq!(sanitized, "hello?world?tab?newline");
    }

    // ========================================================================
    // combine_output
    // ========================================================================

    #[test]
    fn test_combine_output_empty_stderr() {
        let output = crate::runner::CommandOutput {
            stdout: "hello".to_string(),
            stderr: String::new(),
            exit_code: Some(0),
            duration: std::time::Duration::ZERO,
        };
        let combined = combine_output(&output);
        assert!(matches!(combined, Cow::Borrowed(_)));
        assert_eq!(combined.as_ref(), "hello");
    }

    #[test]
    fn test_combine_output_with_stderr() {
        let output = crate::runner::CommandOutput {
            stdout: "hello".to_string(),
            stderr: "warning".to_string(),
            exit_code: Some(0),
            duration: std::time::Duration::ZERO,
        };
        let combined = combine_output(&output);
        assert!(matches!(combined, Cow::Owned(_)));
        assert_eq!(combined.as_ref(), "hello\nwarning");
    }

    #[test]
    fn the_first_line_of_an_install_counts_lines_and_the_json_name_stays() {
        let view = install_view("npm", [1, 2, 3], 5, vec!["kept".to_string()]);

        assert_eq!(
            view.to_string(),
            "npm install added: 1 removed: 2 changed: 3 warning lines: 5\n kept"
        );
        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["operation"]["Install"]["warnings"], 5);
    }

    #[test]
    fn a_warning_line_starts_with_the_sign_of_the_tool() {
        let warnings = [
            "WARNING: The script demo is installed in '/w/bin'",
            "  WARNING: The scripts a and b are installed in '/w/bin'",
            "npm warn deprecated glob@7.2.3: old",
            "npm WARN deprecated glob@7.2.3: old",
            "npm warn",
            " WARN  deprecated glob@7.2.3",
            "packages/web             |  WARN  Issues with peer dependencies found",
            "warning \"demo > part@1.0.0\" has unmet peer dependency \"react@>=16\".",
        ];
        let others = [
            "Successfully uninstalled pytest-warnings-0.2",
            "+ tiny-warning 1.0.3",
            "+ warning 4.0.3",
            "warnings-filter is a package",
            "npm notice a warning of the registry",
        ];

        assert_eq!(warning_lines(warnings.into_iter()), warnings.len());
        assert_eq!(warning_lines(others.into_iter()), 0);
    }

    #[test]
    fn an_error_report_is_not_a_package_list() {
        assert!(is_error_report(
            r#"{"error":{"code":"E404","summary":"Not Found","detail":""}}"#
        ));
        for list in [
            r#"{"error":{"current":"1.0.0","latest":"2.0.0"}}"#,
            r#"{"dependencies":{},"error":{"code":"ELSPROBLEMS","summary":"missing: x"}}"#,
            "{}",
            "npm error code E404",
        ] {
            assert!(!is_error_report(list), "{list}");
        }
    }
}
