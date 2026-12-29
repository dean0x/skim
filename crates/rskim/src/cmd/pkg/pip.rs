//! pip package manager parser (#105)
//!
//! Parses `pip install`, `pip check`, and `pip list --outdated` output.
//! pip install and check are text-only (no JSON mode), so they start at
//! regex tier. pip list supports `--outdated --format=json`.

use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use crate::cmd::execution::knows_fields;
use crate::cmd::user_has_flag;
use crate::output::ParseResult;
use crate::output::canonical::{PkgOperation, PkgResult, ReportsFailure};
use crate::output::kept_lines::{Line, lines_of_view};
use crate::runner::CommandOutput;

// ============================================================================
// Static regex patterns
// ============================================================================

static RE_PIP_INSTALLED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Successfully installed\s+(.+)").unwrap());
/// The lines of `pip install`. The names of the installed and of the replaced packages
/// stay.
const INSTALL_TEXT: super::InstallText = super::InstallText {
    tool: "pip",
    progress: &RE_PIP_PROGRESS,
    change: &RE_PIP_CHANGE,
    end: &RE_PIP_END,
};

static RE_PIP_PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^\s*(?:(?:Collecting |Downloading |Using cached |Obtaining |Requirement already satisfied: |",
        r"Installing collected packages: |Building wheels for collected packages: |Created wheel for |",
        r"Stored in directory: |Successfully built |Attempting uninstall: |",
        r"Found existing installation: |Uninstalling .+:$|━).*|",
        // A step that ended with `error` has another form.
        r"(?:Preparing metadata|Installing (?:build|backend) dependencies|",
        r"Getting requirements to build |Building (?:editable |wheel )?for )[^:]*",
        r"(?: \.\.\. done|: (?:started|still running\.\.\.|finished with status 'done')))$",
    ))
    .expect("valid regex")
});

static RE_PIP_CHANGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:Successfully installed |\s*Successfully uninstalled )").expect("valid regex")
});

static RE_PIP_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:Successfully installed |Requirement already satisfied: )")
        .expect("valid regex")
});

static RE_PIP_WARNING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^WARNING:").unwrap());

// ============================================================================
// Public entry point
// ============================================================================

/// Run `skim pip <subcmd> [args...]`.
pub(crate) fn run(
    args: &[String],
    show_stats: bool,
    json_output: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    if args.is_empty() || crate::cmd::wants_skim_help(args) {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }

    // Safe: args.is_empty() is handled above.
    let (subcmd, subcmd_args) = args.split_first().expect("already verified non-empty");

    match subcmd.as_str() {
        "install" => run_install(subcmd_args, show_stats, json_output, rec),
        "check" => run_check(subcmd_args, show_stats, json_output, rec),
        "list" => run_list(subcmd_args, show_stats, json_output, rec),
        other => {
            // D2: unknown pip subcommands (freeze, show, download, wheel, …) are
            // forwarded to the real pip binary. Banner is debug-gated per ADR-011
            // (lossless path — reader sees exactly what pip would produce).
            let safe = crate::cmd::sanitize_for_display(other);
            crate::debug_log!("skim pip: unknown subcommand '{safe}' — passing through to pip");
            let mut all_args: Vec<String> = vec![other.to_string()];
            all_args.extend_from_slice(subcmd_args);
            crate::cmd::run_raw_passthrough("pip", &all_args, &[])
        }
    }
}

fn print_help() {
    println!("skim pip <subcmd> [args...]");
    println!();
    println!("  Parse pip output for AI context windows.");
    println!();
    println!("Subcommands:");
    println!("  install    Parse pip install output");
    println!("  check      Parse pip check output");
    println!("  list       Parse pip list --outdated output");
    println!();
    println!("Examples:");
    println!("  skim pip install flask");
    println!("  skim pip check");
    println!("  skim pip list");
    println!("  pip install flask 2>&1 | skim pip install");
}

// ============================================================================
// pip install (text-only, regex tier 1)
// ============================================================================

fn run_install(
    args: &[String],
    show_stats: bool,
    _json_output: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    super::run_pkg_subcommand(
        super::PkgSubcommandConfig {
            program: "pip",
            subcommand: "install",
            stdin: crate::cmd::stdin_wait::StdinRead::ToEof,
            expected_exit_codes: &[1],
            forward_stderr: false,
            env_overrides: &[("NO_COLOR", "1")],
            install_hint: "Install Python from https://python.org",
        },
        args,
        show_stats,
        rec,
        |_cmd_args| {},
        parse_install,
    )
}

fn parse_install(output: &CommandOutput) -> ParseResult<PkgResult> {
    let combined = super::combine_output(output);

    let added = |stdout: &str| {
        let names = RE_PIP_INSTALLED.captures(stdout);
        (
            names.map_or(0, |found| found[1].split_whitespace().count()),
            0,
        )
    };
    if let Some(result) = super::passed_install(&INSTALL_TEXT, output, added) {
        return ParseResult::Full(result);
    }

    // Tier 1: Regex (pip install has no JSON mode)
    if let Some(result) = try_parse_install_regex(&combined) {
        return ParseResult::Full(result);
    }

    // Tier 2: Passthrough
    ParseResult::Passthrough(combined.into_owned())
}

fn try_parse_install_regex(text: &str) -> Option<PkgResult> {
    // Match "Successfully installed pkg1-1.0 pkg2-2.0"
    let added = if let Some(caps) = RE_PIP_INSTALLED.captures(text) {
        caps[1].split_whitespace().count()
    } else if text.contains("already satisfied") {
        0
    } else {
        return None;
    };

    let warnings = RE_PIP_WARNING.find_iter(text).count();

    Some(PkgResult::new(
        "pip".to_string(),
        PkgOperation::Install {
            added,
            removed: 0,
            changed: 0,
            warnings,
        },
        true,
        vec![],
    ))
}

// ============================================================================
// pip check (text-only, regex)
// ============================================================================

fn run_check(
    args: &[String],
    show_stats: bool,
    _json_output: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    super::run_pkg_subcommand(
        super::PkgSubcommandConfig {
            program: "pip",
            subcommand: "check",
            stdin: crate::cmd::stdin_wait::StdinRead::ToEof,
            expected_exit_codes: &[1],
            forward_stderr: false,
            env_overrides: &[("NO_COLOR", "1")],
            install_hint: "Install Python from https://python.org",
        },
        args,
        show_stats,
        rec,
        |_cmd_args| {},
        parse_check,
    )
}

fn parse_check(output: &CommandOutput) -> ParseResult<PkgResult> {
    let combined = super::combine_output(output);

    // Tier 1: Regex
    if let Some(result) = try_parse_check_regex(&combined) {
        return ParseResult::Full(result);
    }

    // Tier 2: Passthrough
    ParseResult::Passthrough(combined.into_owned())
}

fn try_parse_check_regex(text: &str) -> Option<PkgResult> {
    if text.contains("No broken requirements found") {
        return Some(PkgResult::new(
            "pip".to_string(),
            PkgOperation::Check { issues: 0 },
            true,
            vec![],
        ));
    }

    // Two forms: a version that does not fit, and a package that is missing.
    let issues = text
        .lines()
        .filter(|l| l.contains("has requirement") || l.contains("which is not installed"))
        .count();
    if issues == 0 {
        return None;
    }

    let details: Vec<String> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_string())
        .collect();

    Some(PkgResult::new(
        "pip".to_string(),
        PkgOperation::Check { issues },
        false,
        details,
    ))
}

// ============================================================================
// pip list --outdated
// ============================================================================

fn run_list(
    args: &[String],
    show_stats: bool,
    json_output: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    super::run_pkg_subcommand(
        super::PkgSubcommandConfig {
            program: "pip",
            subcommand: "list",
            stdin: crate::cmd::stdin_wait::StdinRead::IfReady,
            expected_exit_codes: &[1],
            forward_stderr: false,
            env_overrides: &[("NO_COLOR", "1")],
            install_hint: "Install Python from https://python.org",
        },
        args,
        show_stats,
        rec,
        |cmd_args| {
            if json_output {
                if !user_has_flag(cmd_args, &["--outdated"]) {
                    cmd_args.push("--outdated".to_string());
                }
                if !user_has_flag(cmd_args, &["--format"]) {
                    cmd_args.push("--format=json".to_string());
                }
            }
        },
        parse_list,
    )
}

fn parse_list(output: &CommandOutput) -> ParseResult<PkgResult> {
    // Tier 1: JSON
    if let Some(result) = try_parse_list_json(&output.stdout) {
        return ParseResult::Full(result);
    }

    if let Some(result) = passed_outdated_table(output) {
        return ParseResult::Full(result);
    }

    // Tier 2: Regex
    let combined = super::combine_output(output);
    if let Some(result) = try_parse_list_regex(&combined) {
        return ParseResult::Degraded(
            result,
            vec!["pip: structured parse failed, using regex".to_string()],
        );
    }

    // Tier 3: Passthrough
    ParseResult::Passthrough(combined.into_owned())
}

fn try_parse_list_json(stdout: &str) -> Option<PkgResult> {
    let value: serde_json::Value = serde_json::from_str(stdout).ok()?;
    let arr = value.as_array()?;

    let mut details: Vec<String> = Vec::new();

    for pkg in arr {
        let name = pkg.get("name").and_then(|v| v.as_str()).unwrap_or("?");
        let version = pkg.get("version").and_then(|v| v.as_str()).unwrap_or("?");
        let latest = pkg
            .get("latest_version")
            .and_then(|v| v.as_str())
            .unwrap_or("?");
        details.push(format!("{name} {version} -> {latest}"));
    }

    const FIELDS: &[&str] = &["name", "version", "latest_version", "latest_filetype"];
    let complete = arr.iter().all(|pkg| knows_fields(pkg, FIELDS));
    let count = details.len();
    let result = PkgResult::new(
        "pip".to_string(),
        PkgOperation::Outdated { count },
        true,
        details,
    );
    Some(result.complete_if(complete))
}

/// The head of the table of `pip list --outdated`. An editable install adds a
/// column, and `pip list` has only the first two.
static RE_PIP_HEAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Package +Version +Latest +Type$").expect("valid regex"));

static RE_PIP_RULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^-+(?: +-+){3}$").expect("valid regex"));

static RE_PIP_ROW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\S+ +\S+ +\S+ +(?:wheel|sdist)$").expect("valid regex"));

/// The view of the table of a run that passed: each row, and each other line, up to
/// the bound of [`lines_of_view`]. The view does not stand for stderr.
fn passed_outdated_table(output: &CommandOutput) -> Option<PkgResult> {
    if !matches!(output.exit_code, None | Some(0)) {
        return None;
    }
    let (mut head, mut count) = (false, 0);
    let details = lines_of_view(output.stdout.lines(), |line| {
        if RE_PIP_ROW.is_match(line) {
            count += 1;
            return Line::Shown(line.to_string());
        }
        if RE_PIP_HEAD.is_match(line) {
            head = true;
        } else if !RE_PIP_RULE.is_match(line) {
            return Line::Unknown;
        }
        Line::Known
    })?;
    if !head {
        return None;
    }
    let operation = PkgOperation::Outdated { count };
    let result = PkgResult::new("pip".to_string(), operation, true, details);
    Some(result.complete_if(true))
}

fn try_parse_list_regex(text: &str) -> Option<PkgResult> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() < 3 {
        return None;
    }

    // pip list --outdated text format:
    // Package    Version Latest Type
    // ---------- ------- ------ -----
    // flask      2.3.0   3.0.0  wheel
    let has_header = lines.first().is_some_and(|l| l.contains("Package"));
    let has_separator = lines.get(1).is_some_and(|l| l.starts_with("---"));

    if !has_header || !has_separator {
        return None;
    }

    let details: Vec<String> = lines
        .iter()
        .skip(2)
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.trim().to_string())
        .collect();

    Some(PkgResult::new(
        "pip".to_string(),
        PkgOperation::Outdated {
            count: details.len(),
        },
        true,
        details,
    ))
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::{load_fixture, make_output, make_output_full};

    // ========================================================================
    // pip install: Regex
    // ========================================================================

    #[test]
    fn test_install_regex_parse() {
        let input = load_fixture("pkg", "pip_install.txt");
        let result = try_parse_install_regex(&input);
        assert!(result.is_some());
        let result = result.unwrap();
        let display = format!("{result}");
        assert!(display.contains("pip install"));
        assert!(display.contains("added: 3"));
    }

    #[test]
    fn test_install_already_satisfied() {
        let text =
            "Requirement already satisfied: flask in ./venv/lib/python3.11/site-packages (3.0.0)";
        let result = try_parse_install_regex(text);
        assert!(result.is_some());
        let result = result.unwrap();
        let display = format!("{result}");
        assert!(display.contains("added: 0"));
    }

    // ========================================================================
    // pip check: Regex
    // ========================================================================

    #[test]
    fn test_check_clean() {
        let input = load_fixture("pkg", "pip_check_clean.txt");
        let result = try_parse_check_regex(&input);
        assert!(result.is_some());
        let result = result.unwrap();
        let display = format!("{result}");
        assert!(display.contains("pip check 0 issues"));
    }

    #[test]
    fn test_check_issues() {
        let input = load_fixture("pkg", "pip_check_issues.txt");
        let result = try_parse_check_regex(&input);
        assert!(result.is_some());
        let result = result.unwrap();
        let display = format!("{result}");
        assert!(display.contains("pip check"));
        assert!(display.contains("2 issues"));
    }

    // ========================================================================
    // pip list --outdated: JSON
    // ========================================================================

    #[test]
    fn test_list_json_parse() {
        let input = load_fixture("pkg", "pip_outdated.json");
        let result = try_parse_list_json(&input);
        assert!(result.is_some());
        let result = result.unwrap();
        let display = format!("{result}");
        assert!(display.contains("pip outdated 2 packages"));
        assert!(display.contains("flask 2.3.0 -> 3.0.0"));
    }

    #[test]
    fn test_list_json_empty() {
        let result = try_parse_list_json("[]");
        assert!(result.is_some());
        let result = result.unwrap();
        let display = format!("{result}");
        assert!(display.contains("0 packages"));
    }

    // ========================================================================
    // Three-tier integration
    // ========================================================================

    #[test]
    fn test_install_produces_full() {
        let input = load_fixture("pkg", "pip_install.txt");
        let output = make_output(&input);
        let result = parse_install(&output);
        assert!(
            result.is_full(),
            "Expected Full, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_check_produces_full() {
        let input = load_fixture("pkg", "pip_check_clean.txt");
        let output = make_output(&input);
        let result = parse_check(&output);
        assert!(
            result.is_full(),
            "Expected Full, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_garbage_produces_passthrough() {
        let output = make_output_full("completely unparseable output", "", Some(1));
        let result = parse_install(&output);
        assert!(
            result.is_passthrough(),
            "Expected Passthrough, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn both_forms_of_a_broken_requirement_count() {
        let text = "a 1.0 has requirement b>=2, but you have b 1.0.\nc 1.0 requires d, which is not installed.\n";
        let result = try_parse_check_regex(text).unwrap();
        assert!(matches!(
            result.operation,
            PkgOperation::Check { issues: 2 }
        ));
    }
}
