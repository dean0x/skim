//! `npm test` and `npm run` compression with package.json tool detection.
//!
//! Resolves the underlying tool used by the npm script (via `package.json`),
//! then delegates to the appropriate parser. Falls back to raw passthrough
//! when the tool cannot be identified.
//!
//! # Design note
//!
//! Each known parser returns a different `ParseResult<T>` where `T` is a
//! canonical type (e.g. `TestResult`, `LintResult`, `BuildResult`). These are
//! unified into `ParseResult<ScriptView>` before being passed to
//! `run_parsed_command_with_exit`.

use std::path::PathBuf;
use std::process::ExitCode;

use crate::cmd::execution::{ExitSource, parser_input, raw_unless_view_is_proven};
use crate::output::ParseResult;
use crate::output::canonical::{ReportsFailure, RunView};
use crate::runner::CommandOutput;

use super::script_tool::{NpmScript, ScriptTool, resolve_script};

/// Run `npm test` or `npm run <script>` with output compression.
///
/// For `run` and `run-script`, `args` starts with the script name.
/// For `test` and `t`, the script name is `test`.
///
/// The function resolves the script body from `package.json`, identifies the
/// underlying tool via [`NpmScript::tool`], and selects the matching parser.
pub(super) fn run_script(
    subcmd: &str,
    args: &[String],
    show_stats: bool,
    json_output: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    // Determine the script name.
    let script_name = if matches!(subcmd, "test" | "t") {
        "test"
    } else {
        // "run" — first arg is the script name.
        match args.first() {
            Some(name) => name.as_str(),
            None => {
                eprintln!("skim npm run: missing script name\n\nUsage: skim npm run <script>");
                return Ok(ExitCode::FAILURE);
            }
        }
    };

    // Resolve and extract tool from package.json.
    let cwd = std::env::current_dir().unwrap_or_else(|e| {
        crate::debug_log!("skim: npm run: current_dir() failed ({e}), using '.' as cwd");
        PathBuf::from(".")
    });
    let script = resolve_script(&cwd, script_name);

    // Build the npm command args: [subcmd, ...user_args]
    let mut cmd_args: Vec<String> = Vec::with_capacity(args.len() + 1);
    cmd_args.push(subcmd.to_string());
    cmd_args.extend_from_slice(args);

    let stdin = crate::cmd::stdin_wait::StdinRead::ToEof.for_args(args);
    let env_overrides: &[(&str, &str)] = &[("NO_COLOR", "1")];

    // Cannot use run_pkg_subcommand here: (1) json_output needs conditional
    // OutputFormat (Json vs Text), and (2) the parse function is dynamically
    // selected by the detected tool rather than fixed at compile time.
    crate::cmd::run_parsed_command_with_exit(
        crate::cmd::ParsedCommandConfig {
            program: "npm",
            args: &cmd_args,
            env_overrides,
            install_hint: "Install Node.js from https://nodejs.org",
            stdin,
            show_stats,
            output_format: if json_output {
                crate::cmd::OutputFormat::Json
            } else {
                crate::cmd::OutputFormat::Text
            },
            family: "pkg",
            skip_ansi_strip: false,
            rec,
            // npm propagates the script's exit code; 1 = test/script failures,
            // which the tool-specific parsers exist to compress.
            expected_exit_codes: &[1],
            forward_stderr: false,
            skip_net_savings_guard: false,
            // npm run output is the script's own stdout; success output is not empty.
            synthesize_success_line: None,
            raw_override: None,
            never_passthrough: false,
        },
        move |output, source| {
            parse_script_output(output, source, script_name, script.as_ref(), json_output)
        },
    )
}

/// The view of a script, as the text of the summary of its tool.
///
/// [`parse_npm_output`] proves it with the typed result of the tool, so the shared
/// runner serves it as it is.
#[derive(Debug, serde::Serialize)]
#[serde(transparent)]
struct ScriptView {
    text: String,
    /// Whether the parser of the tool read the stderr and knows each line of it.
    #[serde(skip)]
    knows_stderr: bool,
}

impl AsRef<str> for ScriptView {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

impl RunView for ScriptView {
    fn may_replace_raw(&self, _failed: bool) -> bool {
        true
    }

    fn stands_for_stderr(&self) -> bool {
        self.knows_stderr
    }

    fn discloses_omissions(&self) -> bool {
        false
    }
}

/// The parsed output of a script, and whether the script failed.
///
/// Piped text has no exit code. A test runner that failed says so in its report.
fn parse_script_output(
    output: &CommandOutput,
    source: ExitSource,
    script_name: &str,
    script: Option<&NpmScript>,
    json_output: bool,
) -> (ParseResult<ScriptView>, bool) {
    let failed = source.failed(|| {
        script.is_some_and(NpmScript::runs_tests)
            && crate::cmd::test::vitest::piped_text_failed(&super::combine_output(output))
    });
    let tool = match script {
        // Another command of the script can print a text that the parser of this tool
        // does not know, also in a run that passed.
        Some(script) if script.is_one_command() => script.tool(),
        _ => ScriptTool::Unknown,
    };
    let view = parse_npm_output(output, source, script_name, tool, json_output);
    (view, failed)
}

/// `text` without the two lines that npm prints before a script starts:
/// `> app@1.0.0 lint` and `> eslint src`. For a package without a name or a version, the
/// first line is `> lint`.
///
/// With `--silent`, npm prints no header, and the tool can print such lines too. So the
/// first line must end with the name of the script.
fn without_header<'t>(text: &'t str, script_name: &str) -> &'t str {
    let starts_the_script = |line: &str| {
        let words = line.strip_prefix("> ");
        let package = words.and_then(|words| words.strip_suffix(script_name));
        package.is_some_and(|package| {
            package.is_empty()
                || package
                    .strip_suffix(' ')
                    .is_some_and(|package| !package.is_empty() && !package.contains(' '))
        })
    };
    let mut lines = text.trim_start().splitn(3, '\n');
    match (lines.next(), lines.next(), lines.next()) {
        (Some(script), Some(command), Some(rest))
            if starts_the_script(script) && command.starts_with("> ") =>
        {
            rest
        }
        _ => text,
    }
}

/// Select the appropriate parser based on the detected tool.
///
/// Each branch converts the parser's native `ParseResult<T>` to
/// `ParseResult<ScriptView>`.
///
/// # Design: direct function imports vs trait dispatch
///
/// This function calls six parser functions by direct import (`parse_impl`,
/// `parse_check_impl`, `parse_tsc`, `parse`). Those functions are `pub(crate)`
/// rather than exposed through a trait registry.
///
/// This is intentional: `rskim` is a single-binary crate, so the "blast radius"
/// of these cross-module imports is bounded at the crate boundary. A trait-based
/// registry (e.g. `ToolParser` in `cmd/mod.rs`) would add an indirection layer
/// without changing visibility or safety properties — `pub(crate)` already
/// enforces internal-only access. The set of supported tools is closed and
/// enumerated by `ScriptTool`; adding a new tool requires touching this match
/// regardless of whether a registry exists, so the trait would not reduce
/// coupling in practice.
fn parse_npm_output(
    output: &CommandOutput,
    source: ExitSource,
    script_name: &str,
    tool: ScriptTool,
    json_output: bool,
) -> ParseResult<ScriptView> {
    /// The parser result as text. A summary goes out only if the parser proved it,
    /// and a piped one also if it shows a failure.
    fn shown<T: ReportsFailure + AsRef<str>>(
        result: ParseResult<T>,
        own_text: &str,
        source: ExitSource,
    ) -> ParseResult<ScriptView> {
        let piped_failure = matches!(source, ExitSource::Stdin)
            && matches!(&result, ParseResult::Full(s) | ParseResult::Degraded(s, _) if s.reports_failure());
        let result = if piped_failure {
            result
        } else {
            raw_unless_view_is_proven(result, source.child_failed(), || own_text.to_string())
        };
        result.map(|summary| ScriptView {
            text: summary.as_ref().to_string(),
            knows_stderr: false,
        })
    }

    let mut input = parser_input(output);
    let own_text = super::combine_output(&input).into_owned();
    if source.child_failed() {
        let input = input.to_mut();
        input.stdout = without_header(&input.stdout, script_name).to_string();
    }
    let (output, own_text) = (input.as_ref(), own_text.as_str());

    match tool {
        ScriptTool::Vitest | ScriptTool::Jest => {
            let combined = super::combine_output(output);
            let result = crate::cmd::test::vitest::parse_summary(combined.as_ref());
            // Both streams are one text here, so a proven view holds what stderr had.
            shown(result, own_text, source).map(|view| ScriptView {
                knows_stderr: true,
                ..view
            })
        }
        ScriptTool::Eslint => {
            let result = crate::cmd::lint::eslint::parse_impl(output);
            let result = if json_output {
                result
            } else {
                crate::cmd::lint::text_unless_clearly_shorter(result, output)
            };
            match result {
                ParseResult::Passthrough(_) => ParseResult::Passthrough(own_text.to_string()),
                view => shown(view, own_text, source),
            }
        }
        ScriptTool::Biome => {
            let result = crate::cmd::lint::biome::parse_check_impl(output);
            shown(result, own_text, source)
        }
        ScriptTool::Prettier => {
            let result = crate::cmd::lint::prettier::parse_check_impl(output);
            shown(result, own_text, source)
        }
        ScriptTool::Oxlint => {
            let result = crate::cmd::lint::oxlint::parse_impl(output);
            shown(result, own_text, source)
        }
        ScriptTool::Tsc => {
            let result = crate::cmd::build::tsc::parse_tsc(output);
            shown(result, own_text, source)
        }
        ScriptTool::Unknown => {
            // Passthrough: no recognised tool, return raw output unchanged.
            ParseResult::Passthrough(own_text.to_string())
        }
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::{load_fixture, make_output_full};

    /// The output of a child.
    fn parse_run(output: &CommandOutput, tool: ScriptTool) -> ParseResult<ScriptView> {
        let source = ExitSource::Process(output.exit_code);
        parse_npm_output(output, source, "lint", tool, false)
    }

    #[test]
    fn test_parse_npm_output_unknown_passthrough() {
        let output = make_output_full("some output\n", "", Some(0));
        let result = parse_run(&output, ScriptTool::Unknown);
        assert!(
            result.is_passthrough(),
            "Unknown tool should return Passthrough"
        );
        assert_eq!(result.content(), "some output\n");
    }

    #[test]
    fn test_parse_npm_output_unknown_empty_passthrough() {
        let output = make_output_full("", "", Some(0));
        let result = parse_run(&output, ScriptTool::Unknown);
        assert!(result.is_passthrough());
    }

    /// When stdout is empty and stderr is non-empty, `combine_output` produces
    /// `"\n<stderr>"` (a leading newline before the stderr content).
    ///
    /// This is intentional pre-existing behaviour of `combine_output`: the fast
    /// path (empty stderr) borrows stdout directly; the slow path concatenates
    /// `"{stdout}\n{stderr}"`, which produces a leading newline when stdout is
    /// empty.  Callers that need a clean string (e.g. `parse_fmt`) trim
    /// explicitly.  The Unknown passthrough path does NOT trim — it preserves
    /// the raw combined output so nothing is silently dropped.
    #[test]
    fn test_parse_npm_output_unknown_stderr_only_has_leading_newline() {
        let output = make_output_full("", "error: something went wrong\n", Some(0));
        let result = parse_run(&output, ScriptTool::Unknown);
        assert!(
            result.is_passthrough(),
            "Unknown tool should return Passthrough"
        );
        assert_eq!(
            result.content(),
            "\nerror: something went wrong\n",
            "combine_output with empty stdout produces a leading newline"
        );
    }

    // -----------------------------------------------------------------------
    // Known-tool branches: verify each arm calls the correct parser and does
    // not panic.  The assertion checks that the result is not None (i.e. the
    // parser ran and produced *some* tier), without prescribing which tier is
    // chosen — that belongs to the individual parser's own test suite.
    // -----------------------------------------------------------------------

    #[test]
    fn test_parse_npm_output_vitest_uses_vitest_parser() {
        // vitest_regex_fail.txt is a plain-text vitest summary (tier 2 input).
        let fixture = load_fixture("test", "vitest_regex_fail.txt");
        let output = make_output_full(&fixture, "", Some(0));
        let result = parse_npm_output(
            &output,
            ExitSource::Stdin,
            "test",
            ScriptTool::Vitest,
            false,
        );
        // The vitest regex parser recognises this fixture — expect Degraded.
        assert!(
            result.is_degraded(),
            "Expected Degraded (regex tier) for vitest regex fixture, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_npm_output_jest_uses_vitest_parser() {
        // Jest delegates to the same vitest parser; the regex tier handles plain text.
        let fixture = load_fixture("test", "vitest_regex_fail.txt");
        let output = make_output_full(&fixture, "", Some(0));
        let result = parse_npm_output(&output, ExitSource::Stdin, "test", ScriptTool::Jest, false);
        assert!(
            result.is_degraded(),
            "Expected Degraded (regex tier) for jest with vitest-format fixture, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_npm_output_eslint_does_not_crash() {
        let fixture = load_fixture("lint", "eslint_fail.json");
        let output = make_output_full(&fixture, "", Some(1));
        let result = parse_run(&output, ScriptTool::Eslint);
        // Eslint JSON fixture — expect Full parse.
        assert!(
            result.is_full(),
            "Expected Full parse for eslint JSON fixture, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_npm_output_biome_does_not_crash() {
        let fixture = load_fixture("lint", "biome_check_fail.json");
        let output = make_output_full(&fixture, "", Some(1));
        let result = parse_run(&output, ScriptTool::Biome);
        // Biome JSON fixture — expect Full parse.
        assert!(
            result.is_full(),
            "Expected Full parse for biome JSON fixture, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_npm_output_prettier_produces_full() {
        // prettier_check_fail.txt uses `[warn]` format — tier 1 (Full) for prettier parser.
        let fixture = load_fixture("lint", "prettier_check_fail.txt");
        let output = make_output_full(&fixture, "", Some(1));
        let result = parse_run(&output, ScriptTool::Prettier);
        assert!(
            result.is_full(),
            "Expected Full parse for prettier [warn] fixture (tier 1), got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_npm_output_oxlint_does_not_crash() {
        let fixture = load_fixture("lint", "oxlint_fail.json");
        let output = make_output_full(&fixture, "", Some(1));
        let result = parse_run(&output, ScriptTool::Oxlint);
        // Oxlint JSON fixture — expect Full parse.
        assert!(
            result.is_full(),
            "Expected Full parse for oxlint JSON fixture, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_npm_output_tsc_produces_full() {
        // tsc_errors.txt contains `file(line,col): error TSxxxx` — tier 1 (Full).
        let fixture = load_fixture("build", "tsc_errors.txt");
        let output = make_output_full(&fixture, "", Some(2));
        let result = parse_run(&output, ScriptTool::Tsc);
        assert!(
            result.is_full(),
            "Expected Full parse for tsc error fixture (tier 1 regex), got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_npm_header_is_no_unknown_line_of_the_tool() {
        let report = load_fixture("lint", "eslint_fail.json");
        let header = "\n> app@1.0.0 lint\n> eslint -f json .\n\n";
        // npm 10 prints the second form for a package without a name or a version.
        for header in [header, "\n> lint\n> eslint -f json .\n\n"] {
            let output = make_output_full(&format!("{header}{report}"), "", Some(1));
            assert!(parse_run(&output, ScriptTool::Eslint).is_full(), "{header}");
        }

        // Only the two lines of the header go away, and the own text keeps them.
        // With `--silent` npm prints no header, so the first lines are of the tool.
        for text in [
            format!("{header}> cause\n{report}"),
            format!("> Error: no answer\n> cause\n{report}"),
            format!("> can not lint\n> cause\n{report}"),
        ] {
            let output = make_output_full(&text, "", Some(1));
            let result = parse_run(&output, ScriptTool::Eslint);
            assert!(result.is_passthrough());
            assert_eq!(result.content(), text);
        }
    }
}
