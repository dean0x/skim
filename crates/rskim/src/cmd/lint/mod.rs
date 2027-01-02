//! Lint handler — dispatches to linter parsers (#104, #116, #118, #133)
//!
//! Called via flat dispatch: `skim <linter> [args...]`. Supported linters:
//! `biome`, `black`, `dprint`, `eslint`, `gofmt`, `golangci-lint`, `mypy`,
//! `oxlint`, `prettier`, `rubocop`, `ruff`, `rustfmt`, `swiftlint`.

pub(crate) mod biome;
pub(crate) mod black;
pub(crate) mod dprint;
pub(crate) mod eslint;
pub(crate) mod gofmt;
pub(crate) mod golangci;
pub(crate) mod mypy;
pub(crate) mod oxlint;
pub(crate) mod prettier;
pub(crate) mod rubocop;
pub(crate) mod ruff;
pub(crate) mod rustfmt;
pub(crate) mod swiftlint;

use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::execution::{
    ExitSource, Omission, ToolRoute, adds_json_format, own_failure_text, parser_input,
    raw_unless_view_is_proven, run_tool_inner,
};
use super::{RunContext, ToolRunConfig, extract_show_stats};
use crate::output::canonical::{
    LintGroup, LintIssue, LintResult, LintSeverity, ReportsFailure, RunView,
};
use crate::output::{ParseResult, compressed_output_hint, escape_text};
use crate::runner::CommandOutput;

/// The linters that print nothing when they find nothing. With JSON that skim added,
/// their answer is a report without a finding.
const SILENT_WHEN_CLEAN: &[&str] = &["golangci-lint"];

/// The linters that say on stderr why a run without a finding failed. Their JSON
/// report has only zeros then.
const REASON_ON_STDERR: &[&str] = &["biome"];

/// How a linter that runs as typed says that it found nothing.
struct CleanText {
    tool: &'static str,
    text: &'static str,
    /// The options that make such a run silent. Else an empty stdout proves nothing.
    silent_with: &'static [&'static str],
    /// The options that print another report, write it to a file or leave findings out of it.
    other_reports: &'static [&'static str],
}

const CLEAN_TEXTS: &[CleanText] = &[
    CleanText {
        tool: "eslint",
        text: "",
        silent_with: &[],
        other_reports: &["--format", "-f", "--output-file", "-o", "--init"],
    },
    CleanText {
        tool: "ruff",
        text: "All checks passed!",
        silent_with: &["--quiet", "-q"],
        other_reports: &[
            "--output-format",
            "--output-file",
            "-o",
            "--silent",
            "-s",
            "--diff",
            "--fix-only",
        ],
    },
    CleanText {
        tool: "swiftlint",
        text: "",
        silent_with: &[],
        other_reports: &["--reporter", "--output", "--fix", "--autocorrect"],
    },
];

/// The report without a finding for a passed run of a linter in [`CLEAN_TEXTS`]. Only a
/// reader of `--json` needs it, because the text of such a run is as short as a view.
fn clean_report(
    program: &str,
    args: &[String],
    output: &CommandOutput,
    source: ExitSource,
) -> Option<LintResult> {
    let known = CLEAN_TEXTS.iter().find(|known| known.tool == program)?;
    let stdout = output.stdout.trim();
    let says_so =
        stdout == known.text || stdout.is_empty() && super::user_has_flag(args, known.silent_with);
    let clean = matches!(source, ExitSource::Process(Some(0)))
        && says_so
        && !super::user_has_flag(args, known.other_reports);
    clean.then(|| group_report(program, vec![], true))
}

/// Run a linter through the shared pipeline. A lint result with no issues
/// cannot explain a failed run, so the tool's diagnostics replace it.
///
/// A linter in [`SILENT_WHEN_CLEAN`] stays silent only if its exit code is 0 and the
/// parser proved that the report has no finding. What the tool has on stderr shows as it
/// is then. Piped text has no exit code, and a caller who asked for JSON expects an
/// answer, so both get the summary line.
///
/// Of a report with a summary and a list the shorter one shows. The line about more output
/// counts for the one that hides something, also in a run that passed.
///
/// Piped text gives exit code 1 if it shows a failed run. Only for biome does skim read that.
fn run_linter(
    config: ToolRunConfig<'_>,
    args: &[String],
    ctx: &RunContext,
    prepare_args: impl Fn(&mut Vec<String>),
    parse: impl FnOnce(&CommandOutput) -> ParseResult<LintResult>,
) -> anyhow::Result<ExitCode> {
    run_linter_on(ToolRoute::Plain, config, args, ctx, prepare_args, parse)
}

/// [`run_linter`] on another route than the plain one.
fn run_linter_on(
    route: ToolRoute,
    config: ToolRunConfig<'_>,
    args: &[String],
    ctx: &RunContext,
    prepare_args: impl Fn(&mut Vec<String>),
    parse: impl FnOnce(&CommandOutput) -> ParseResult<LintResult>,
) -> anyhow::Result<ExitCode> {
    let mut prepared = args.to_vec();
    prepare_args(&mut prepared);
    let json_added = adds_json_format(args, &prepared);
    let program = config.program;
    let silent_when_clean = json_added && SILENT_WHEN_CLEAN.contains(&program);
    let may_give_reason = json_added && REASON_ON_STDERR.contains(&program);
    let config = ToolRunConfig {
        // The reader did not ask for this JSON, so it never replaces the summary.
        skip_net_savings_guard: config.skip_net_savings_guard || json_added,
        ..config
    };
    let parse_run = |output: &CommandOutput, source: ExitSource| {
        let failed =
            source.failed(|| program == "biome" && biome::piped_text_failed(&output.stdout));
        let may_be_silent = silent_when_clean && matches!(source, ExitSource::Process(Some(0)));
        let parsed = parse(&parser_input(output));
        let parsed = if ctx.json_output {
            match parsed {
                ParseResult::Passthrough(text) => clean_report(program, args, output, source)
                    .map_or(ParseResult::Passthrough(text), ParseResult::Full),
                view => view,
            }
        } else {
            text_unless_clearly_shorter(parsed, output)
        };
        let clean = matches!(&parsed, ParseResult::Full(report) if report.is_proven_clean());
        let no_files = matches!(&parsed, ParseResult::Full(report) if report.checked_no_files());
        // The reader never sees the JSON that skim asked for. Piped text is the reader's own.
        let json_of_skim = json_added && matches!(source, ExitSource::Process(_));
        // Without a finding the JSON has nothing more.
        let hides_nothing = json_of_skim
            && matches!(&parsed, ParseResult::Full(report) if report.groups.is_empty());
        let gives_reason = may_give_reason && !output.stderr.trim().is_empty();
        let parsed = parsed.map(|report| {
            if may_be_silent && clean {
                report.with_text(String::new())
            } else {
                report
            }
        });
        // The reason also says that there was no file.
        let parsed = if source.child_failed() && gives_reason && no_files && !ctx.json_output {
            ParseResult::Passthrough(String::new())
        } else {
            parsed
        };
        let shown = raw_unless_view_is_proven(parsed, failed, || {
            if gives_reason && (clean || no_files) {
                String::new()
            } else {
                own_failure_text(output, json_of_skim)
            }
        });
        // Each failed run with a report has an exit code of one digit.
        let hint = usize::from(failed) * (compressed_output_hint(1).len() + 1);
        // With these options the plain text of mypy has columns or source lines too.
        let shows_more = |arg: &String| arg == "--pretty" || arg.starts_with("--show-");
        // The JSON of the reader has the columns, and the list has none.
        let hides_columns =
            !failed && !json_of_skim && output.stdout.trim_start().starts_with(['{', '[']);
        // The data for `--json` has no text of the tool, and less than the list.
        let mut omission = match hides_nothing && !ctx.json_output {
            true => Omission::Nothing,
            false => Omission::Unproven,
        };
        let shown = shown.map(|mut report| {
            let (list, whole) = report.list.take().unwrap_or_default();
            let whole = whole && !hides_columns && !args.iter().any(shows_more);
            let list_hint = if whole { 0 } else { hint };
            if list.is_empty() || list.len() + list_hint > report.as_ref().len() + hint {
                return report;
            }
            omission = match (ctx.json_output, whole) {
                (true, _) => Omission::Unproven,
                (false, true) => Omission::Nothing,
                (false, false) if CLEARLY_SHORTER.contains(&program) => Omission::KnownLines,
                (false, false) => Omission::Unproven,
            };
            report.with_text(list)
        });
        ((shown, omission), failed)
    };
    run_tool_inner(config, args, ctx, prepare_args, parse_run, route)
}

/// Known linters that the lint handler can dispatch to.
pub(crate) const KNOWN_LINTERS: &[&str] = &[
    "biome",
    "black",
    "dprint",
    "eslint",
    "gofmt",
    "golangci-lint",
    "mypy",
    "oxlint",
    "prettier",
    "rubocop",
    "ruff",
    "rustfmt",
    "swiftlint",
];

/// Leave unparsed subcommands and subcommands after leading flags intact.
/// Stop at `--`: a name after it can be a path rather than a subcommand.
pub(crate) fn needs_raw_subcommand(
    args: &[impl AsRef<str>],
    parsed: &[&str],
    unparsed: &[&str],
) -> bool {
    let Some((first, rest)) = args.split_first() else {
        return false;
    };
    let first = first.as_ref();
    if !first.starts_with('-') {
        // `skim ruff src` is short for `ruff check src`. A word that is neither
        // a parsed subcommand nor a path is a subcommand that skim does not know.
        let is_path = first.contains(['/', '.', '*']) || std::path::Path::new(first).exists();
        return unparsed.contains(&first) || !(parsed.contains(&first) || is_path);
    }
    first != "--"
        && rest
            .iter()
            .map(AsRef::as_ref)
            .take_while(|&arg| arg != "--")
            .any(|arg| parsed.contains(&arg) || unparsed.contains(&arg))
}

/// Run the typed command when it selects none of the `modes` that have a
/// parser. Without a mode flag a formatter writes files or prints source text.
fn raw_without_mode(
    program: &str,
    args: &[String],
    modes: &[&str],
) -> Option<anyhow::Result<ExitCode>> {
    let typed = args.iter().any(|arg| arg != "--json");
    (typed && !super::user_has_flag(args, modes))
        .then(|| super::run_raw_passthrough(program, args, &[]))
}

/// Entry point for `skim <linter> [args...]` (lint handler).
///
/// If no linter is specified or `--help` / `-h` is passed, prints usage
/// and exits. Otherwise dispatches to the linter-specific handler.
pub(crate) fn run(
    args: &[String],
    analytics: &crate::analytics::AnalyticsConfig,
) -> anyhow::Result<ExitCode> {
    if args.is_empty() || crate::cmd::wants_skim_help(args) {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }

    let (filtered_args, show_stats) = extract_show_stats(args);

    let (filtered_args, json_output) = super::extract_json_flag(&filtered_args);

    let Some((linter_name, linter_args)) = filtered_args.split_first() else {
        print_help();
        return Ok(ExitCode::SUCCESS);
    };

    let ctx = super::RunContext {
        show_stats,
        json_output,
        analytics_enabled: analytics.enabled,
        session_id: analytics.session_id.clone(),
    };

    match linter_name.as_str() {
        "biome" => biome::run(linter_args, &ctx),
        "black" => black::run(linter_args, &ctx),
        "dprint" => dprint::run(linter_args, &ctx),
        "eslint" => eslint::run(linter_args, &ctx),
        "gofmt" => gofmt::run(linter_args, &ctx),
        "golangci-lint" => golangci::run(linter_args, &ctx),
        "mypy" => mypy::run(linter_args, &ctx),
        "oxlint" => oxlint::run(linter_args, &ctx),
        "prettier" => prettier::run(linter_args, &ctx),
        "rubocop" => rubocop::run(linter_args, &ctx),
        "ruff" => ruff::run(linter_args, &ctx),
        "rustfmt" => rustfmt::run(linter_args, &ctx),
        "swiftlint" => swiftlint::run(linter_args, &ctx),
        linter => {
            let safe_linter = crate::cmd::sanitize_for_display(linter);
            eprintln!(
                "skim: unknown linter '{safe_linter}'\n\
                 Available linters: {}\n\
                 Run 'skim <linter> --help' for usage information",
                KNOWN_LINTERS.join(", ")
            );
            Ok(ExitCode::FAILURE)
        }
    }
}

fn print_help() {
    println!("skim <linter> [args...]");
    println!();
    println!("  Run linters and parse the output for AI context windows.");
    println!();
    println!("Available linters:");
    for linter in KNOWN_LINTERS {
        println!("  {linter}");
    }
    println!();
    println!("Flags:");
    println!("  --json          Emit structured JSON output");
    println!("  --show-stats    Show token statistics");
    println!();
    println!("Examples:");
    println!("  skim biome check .        Run biome check");
    println!("  skim black --check src/   Run black --check");
    println!("  skim dprint check .       Run dprint check");
    println!("  skim eslint .             Run eslint");
    println!("  skim gofmt -l .           Run gofmt -l");
    println!("  skim golangci-lint run ./...   Run golangci-lint");
    println!("  skim mypy src/            Run mypy");
    println!("  skim oxlint src/          Run oxlint");
    println!("  skim prettier --check .   Run prettier --check");
    println!("  skim ruff check .         Run ruff check");
    println!("  skim rustfmt --check src/main.rs  Run rustfmt --check");
    println!("  eslint . 2>&1 | skim eslint  Pipe eslint output");
}

/// Re-export the shared `combine_output` under the name callers expect.
pub(crate) use super::combine_output as combine_stdout_stderr;

/// The rule of an issue that has no rule in the report.
pub(crate) const UNKNOWN_RULE: &str = "(unknown)";

/// The linters whose summary has the message of each issue next to its place. Their
/// rules do not tell the finding: `arg-type` of mypy has the types that do not fit
/// only in the message, and `govet` of golangci-lint has many kinds of findings.
const SHOWS_MESSAGES: &[&str] = &["golangci-lint", "mypy"];

/// `lint/suspicious/noDoubleEquals`, `assist/source/organizeImports`, and a
/// suppression comment without an effect.
static RE_BIOME_RULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:(?:lint|assist)/[\w/]+|suppressions/unused)$").unwrap());

/// `eqeqeq`, `import/no-unresolved`, `@typescript-eslint/no-explicit-any`: a rule of ESLint
/// or of a JavaScript plugin of oxlint.
static RE_ESLINT_RULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:@?[\w.-]+/)*[\w-]+$").unwrap());

/// `eslint(no-debugger)`, `eslint-plugin-react-hooks(exhaustive-deps)`. The number of a
/// type error (`typescript(TS2322)`) does not tell the finding.
static RE_OXLINT_CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^@?[\w./-]+\([a-z][a-z0-9/-]*\)$").unwrap());

/// `Style/StringLiterals`, `RSpec/Rails/HttpStatus`
static RE_RUBOCOP_COP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:[A-Z]\w*/)+[A-Z]\w*$").unwrap());

/// Whether the rule of an issue tells what is wrong, so that the reader does not
/// need the message. A rule of an unknown form does not.
fn rule_tells_the_finding(tool: &str, issue: &LintIssue) -> bool {
    let rule = issue.rule.as_str();
    match tool {
        // Other diagnostics of `format` say that biome can not format the file.
        "biome" => {
            RE_BIOME_RULE.is_match(rule)
                || rule == biome::FORMAT_CATEGORY
                    && biome::NOT_FORMATTED.contains(&issue.message.as_str())
        }
        "oxlint" if RE_OXLINT_CODE.is_match(rule) => true,
        // An error about a rule (`Definition for rule 'x' was not found.`) has the
        // name of that rule too, and only its message holds the name in quotes.
        "oxlint" => {
            RE_ESLINT_RULE.is_match(rule)
                && !["'", "\""]
                    .iter()
                    .any(|quote| issue.message.contains(&format!("{quote}{rule}{quote}")))
        }
        "prettier" | "ruff" | "rustfmt" => rule == "formatting",
        // `Lint/Syntax` is a file that does not parse.
        "rubocop" => RE_RUBOCOP_COP.is_match(rule) && rule != "Lint/Syntax",
        _ => false,
    }
}

/// Group the issues of a report. The summary is complete if `reads_all` says that
/// the parser knows each other part of the report and that no issue is missing.
///
/// The summary names the file of an issue and its rule. So each issue needs a file,
/// and a rule that tells the finding or, for a linter in [`SHOWS_MESSAGES`], a message.
pub(crate) fn group_report(tool: &str, issues: Vec<LintIssue>, reads_all: bool) -> LintResult {
    let shows_messages = SHOWS_MESSAGES.contains(&tool);
    let explained = issues.iter().all(|issue| {
        let tells_the_finding = if shows_messages {
            !issue.message.trim().is_empty()
        } else {
            rule_tells_the_finding(tool, issue)
        };
        !issue.file.is_empty() && tells_the_finding
    });
    group_by_rule(tool, issues, shows_messages).complete_if(reads_all && explained)
}

/// Whether an issue says that a file does not parse. Only its message tells the finding.
fn is_parse_error(tool: &str, issue: &LintIssue) -> bool {
    let known = match (tool, issue.rule.as_str()) {
        ("biome", "parse") => true,
        ("biome", biome::FORMAT_CATEGORY) => issue.message == biome::FORMAT_ABORTED,
        _ => false,
    };
    known && !issue.message.trim().is_empty()
}

/// [`group_report`] with a list of the issues as a second text form. If a file does not
/// parse, the list is the only text form.
///
/// `entries` has the JSON object of each issue, in the same order, and `column` is the JSON
/// pointer to the column in it. A tool that shows no column needs no entries.
pub(crate) fn report_with_list(
    tool: &str,
    issues: Vec<LintIssue>,
    entries: &[&Value],
    column: &str,
    reads_all: bool,
) -> LintResult {
    let in_list = |issue| rule_tells_the_finding(tool, issue) || is_parse_error(tool, issue);
    let has_file = |issue: &LintIssue| !issue.file.is_empty();
    let list_tells = issues.iter().all(in_list) && issues.iter().all(has_file);
    let list = list_issues(tool, &issues, entries, column);
    let mut report = group_report(tool, issues, true);
    let explained = report.is_complete() || list_tells;
    if explained && !report.is_complete() {
        report = report.with_text(list.clone());
    }
    report.list = explained.then_some((list, false));
    report.complete_if(reads_all && explained)
}

/// The report of a parser that knows each part of it, or `None` if no text form tells each
/// issue. It explains a failed run only if it has an error. See [`report_with_list`].
pub(crate) fn known_report(
    tool: &str,
    issues: Vec<LintIssue>,
    entries: &[Value],
    column: &str,
) -> Option<LintResult> {
    let entries: Vec<_> = entries.iter().collect();
    let explains_a_failure = issues.is_empty() || has_error(&issues);
    let report = report_with_list(tool, issues, &entries, column, true);
    let tells_each_issue = report.is_complete();
    tells_each_issue.then(|| report.complete_if(explains_a_failure))
}

/// A report of [`known_report`] from a run that passed: its warnings are no cause of a
/// failure, so the summary is complete without an error.
pub(crate) fn of_the_run(report: LintResult, exit_code: Option<i32>) -> LintResult {
    if matches!(exit_code, None | Some(0)) && report.errors == 0 {
        report.complete_if(true)
    } else {
        report
    }
}

/// `report` with its proof as the run allows it: a run that failed needs an error
/// as its cause, so warnings alone are no summary of it.
pub(crate) fn of_a_run(report: LintResult, exit_code: Option<i32>) -> LintResult {
    let no_cause = report.errors == 0 && report.reports_failure();
    let failed = !matches!(exit_code, None | Some(0));
    let complete = report.is_complete() && !(no_cause && failed);
    report.complete_if(complete)
}

/// The issues one by one, in the order of the tool. The path shows one time for each run of
/// issues in the same file. The other lines of a message and the source lines follow.
///
/// ```text
/// app/api.py
///  52 error: Argument 1 to "total" has incompatible type "list[int]" [arg-type]
///   note: "list" is invariant
/// ```
fn list_issues(tool: &str, issues: &[LintIssue], entries: &[&Value], column: &str) -> String {
    let mut lines = Vec::new();
    for (index, issue) in issues.iter().enumerate() {
        if index == 0 || issues[index - 1].file != issue.file {
            lines.push(issue.file.clone());
        }
        let entry = entries.get(index).copied().unwrap_or(&Value::Null);
        // Only golangci-lint gives and shows source lines.
        let source = entry.get("SourceLines").and_then(Value::as_array);
        let source = source.into_iter().flatten().filter_map(Value::as_str);
        let column = entry.pointer(column).and_then(Value::as_u64);
        let place = match (issue.line, column.unwrap_or(0)) {
            // The issue is about the whole file.
            (0, _) => String::new(),
            (line, 0) => format!("{line} "),
            (line, column) => format!("{line}:{column} "),
        };
        let mypy_note = tool == "mypy" && issue.severity == LintSeverity::Info;
        let severity = match &issue.severity {
            // The plain text of golangci-lint has no severity.
            LintSeverity::Warning if tool == "golangci-lint" => String::new(),
            // The message says what it is.
            _ if mypy_note => String::new(),
            severity => format!("{severity}: "),
        };
        let rule = match issue.rule.as_str() {
            UNKNOWN_RULE => String::new(),
            rule if mypy_note && !mypy::SHOWN_NOTE_CODES.contains(&rule) => String::new(),
            rule => format!(" [{rule}]"),
        };
        let mut message = issue.message.trim().lines();
        let first = message.next().unwrap_or_default();
        lines.push(format!(" {place}{severity}{first}{rule}"));
        lines.extend(message.chain(source).map(|line| format!("  {line}")));
    }
    let lines: Vec<_> = lines.iter().map(|line| escape_text(line)).collect();
    lines.join("\n")
}

/// An issue with its column, or 0 if the tool gives none.
pub(crate) struct Finding {
    pub(crate) issue: LintIssue,
    pub(crate) column: u64,
}

/// The report of a linter whose view has the message of each finding (eslint, ruff and
/// swiftlint). It is complete if `reads_all` says that the parser knows each other part of
/// the report, and if each finding has a file and a message.
///
/// The view has two forms, and the shorter one shows. Both have the file, the line, the
/// column, the severity, the message and the rule of each finding. A text that is the same
/// for some findings shows one time:
///
/// ```text
/// eslint 3 errors, 0 warnings       eslint 3 errors, 0 warnings
/// /w/a.js                           Unexpected var, use let or const instead [no-var]
///  4:1 9:1 Unexpected var ...        /w/a.js:4:1 9:1
/// /w/b.js                            /w/b.js:7:3
///  7:3 Unexpected var ...
/// ```
///
/// A finding has no severity if the first line tells it: all findings have the same one.
pub(crate) fn report_of_findings(
    tool: &str,
    findings: Vec<Finding>,
    reads_all: bool,
) -> LintResult {
    let explained = findings
        .iter()
        .all(|finding| !finding.issue.file.is_empty() && !finding.issue.message.trim().is_empty());
    let lists = [findings_by_file(&findings), findings_by_text(&findings)];
    let issues: Vec<_> = findings.into_iter().map(|finding| finding.issue).collect();
    let found = !issues.is_empty();
    let report = group_by_rule(tool, issues, true).complete_if(reads_all && explained);
    let shorter = lists.into_iter().min_by_key(String::len);
    let Some(list) = shorter.filter(|_| found) else {
        return report;
    };
    let counts = report.as_ref().lines().next().unwrap_or_default();
    let view = format!("{counts}\n{list}");
    let mut report = report.with_text(view.clone());
    report.list = Some((view, true));
    report
}

/// The items of each key, in the order in which the keys come.
fn grouped<K: Eq + Hash + Copy, T>(items: impl Iterator<Item = (K, T)>) -> Vec<(K, Vec<T>)> {
    let mut places: HashMap<K, usize> = HashMap::new();
    let mut groups: Vec<(K, Vec<T>)> = Vec::new();
    for (key, item) in items {
        let place = *places.entry(key).or_insert(groups.len());
        match groups.get_mut(place) {
            Some((_, group)) => group.push(item),
            None => groups.push((key, vec![item])),
        }
    }
    groups
}

/// The text of a finding without its place: its severity, message and rule.
type FindingText<'a> = (Option<&'a LintSeverity>, &'a str, &'a str);

fn finding_texts(findings: &[Finding]) -> impl Iterator<Item = (FindingText<'_>, &Finding)> {
    let first = findings.first().map(|finding| &finding.issue.severity);
    let mixed = findings
        .iter()
        .any(|finding| Some(&finding.issue.severity) != first);
    findings.iter().map(move |finding| {
        let issue = &finding.issue;
        let severity = mixed.then_some(&issue.severity);
        let text = (severity, issue.message.trim(), issue.rule.as_str());
        (text, finding)
    })
}

/// The lines of a text. The other lines of a message follow the first one.
fn finding_lines((severity, message, rule): FindingText<'_>) -> String {
    let mut lines = message.lines().map(escape_text);
    let mut text = severity.map_or_else(String::new, |severity| format!("{severity}: "));
    text += &lines.next().unwrap_or_default();
    if rule != UNKNOWN_RULE {
        text += &format!(" [{}]", escape_text(rule));
    }
    for line in lines {
        text += &format!("\n  {line}");
    }
    text
}

/// `12:7`, `12`, or nothing for a finding about the whole file.
fn place_of(finding: &Finding) -> Option<String> {
    match (finding.issue.line, finding.column) {
        (0, _) => None,
        (line, 0) => Some(line.to_string()),
        (line, column) => Some(format!("{line}:{column}")),
    }
}

fn findings_by_file(findings: &[Finding]) -> String {
    let texts = finding_texts(findings);
    let files =
        grouped(texts.map(|(text, finding)| (finding.issue.file.as_str(), (text, finding))));
    let mut lines = Vec::new();
    for (file, texts) in files {
        lines.push(escape_text(file).to_string());
        for (text, found) in grouped(texts.into_iter()) {
            let mut words: Vec<_> = found.into_iter().filter_map(place_of).collect();
            words.push(finding_lines(text));
            lines.push(format!(" {}", words.join(" ")));
        }
    }
    lines.join("\n")
}

fn findings_by_text(findings: &[Finding]) -> String {
    let mut lines = Vec::new();
    for (text, found) in grouped(finding_texts(findings)) {
        lines.push(finding_lines(text));
        let files = found
            .iter()
            .map(|finding| (finding.issue.file.as_str(), *finding));
        for (file, found) in grouped(files) {
            let places: Vec<_> = found.into_iter().filter_map(place_of).collect();
            let colon = if places.is_empty() { "" } else { ":" };
            lines.push(format!(" {}{colon}{}", escape_text(file), places.join(" ")));
        }
    }
    lines.join("\n")
}

/// The linters whose view must be clearly shorter than the text of the tool. That text has
/// the same facts in the form that the reader knows.
const CLEARLY_SHORTER: &[&str] = &["eslint", "ruff", "swiftlint"];

/// The text of the tool in place of a view with findings that is not clearly shorter: a
/// view has at most three quarters of the characters. A run of blanks counts as one
/// character, because a model reads the columns of a table at that price.
pub(crate) fn text_unless_clearly_shorter(
    parsed: ParseResult<LintResult>,
    output: &CommandOutput,
) -> ParseResult<LintResult> {
    let (ParseResult::Full(view) | ParseResult::Degraded(view, _)) = &parsed else {
        return parsed;
    };
    if !CLEARLY_SHORTER.contains(&view.tool.as_str()) || view.groups.is_empty() {
        return parsed;
    }
    let size = |text: &str| {
        let words = text.split_whitespace();
        words.map(|word| word.chars().count() + 1).sum::<usize>()
    };
    let replaced = match view.stands_for_stderr() {
        true => size(&output.stdout) + size(&output.stderr),
        false => size(&output.stdout),
    };
    if size(view.as_ref()) * 4 <= replaced * 3 {
        parsed
    } else {
        ParseResult::Passthrough(output.stdout.clone())
    }
}

/// Whether an issue is an error. For most linters a warning is no cause of a
/// failed run.
pub(crate) fn has_error(issues: &[LintIssue]) -> bool {
    issues
        .iter()
        .any(|issue| issue.severity == LintSeverity::Error)
}

/// Group individual lint issues into a `LintResult` without their messages.
pub(crate) fn group_issues(tool: &str, issues: Vec<LintIssue>) -> LintResult {
    group_by_rule(tool, issues, false)
}

/// One group for each rule and severity. The `BTreeMap` gives a fixed order. A report with
/// a parse error has the messages in each case, because `--json` shows the groups only.
fn group_by_rule(tool: &str, issues: Vec<LintIssue>, shows_messages: bool) -> LintResult {
    let shows_messages = shows_messages || issues.iter().any(|issue| is_parse_error(tool, issue));
    let mut groups: BTreeMap<(String, LintSeverity), LintGroup> = BTreeMap::new();
    let mut errors = 0usize;
    let mut warnings = 0usize;
    for issue in issues {
        match issue.severity {
            LintSeverity::Error => errors += 1,
            LintSeverity::Warning => warnings += 1,
            LintSeverity::Info => {}
        }
        let location = format!("{}:{}", issue.file, issue.line);
        let group = groups
            .entry((issue.rule.clone(), issue.severity.clone()))
            .or_insert_with(|| LintGroup {
                rule: issue.rule,
                count: 0,
                severity: issue.severity,
                locations: Vec::new(),
                messages: Vec::new(),
            });
        group.count += 1;
        group.locations.push(location);
        if shows_messages {
            group.messages.push(issue.message.trim().to_string());
        }
    }
    LintResult::new(
        tool.to_string(),
        errors,
        warnings,
        groups.into_values().collect(),
    )
}

// ============================================================================
// Shared test helpers
// ============================================================================

/// Shared fixture loader for lint parser unit tests.
///
/// Delegates to `test_utils::load_fixture` with the `"lint"` subdir
/// pre-applied, consistent with the pattern used by `gh::test_helpers`.
#[cfg(test)]
pub(crate) fn load_lint_fixture(name: &str) -> String {
    crate::cmd::test_utils::load_fixture("lint", name)
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;
    use crate::cmd::test_utils::{make_output, make_output_full};
    use crate::output::canonical::{LintIssue, LintSeverity};

    #[test]
    fn test_group_issues_info_severity_not_counted() {
        let issues = vec![
            LintIssue {
                file: "a.ts".to_string(),
                line: 1,
                rule: "info-rule".to_string(),
                message: "informational".to_string(),
                severity: LintSeverity::Info,
            },
            LintIssue {
                file: "a.ts".to_string(),
                line: 2,
                rule: "err-rule".to_string(),
                message: "real error".to_string(),
                severity: LintSeverity::Error,
            },
        ];
        let result = group_issues("test", issues);
        assert_eq!(result.errors, 1);
        assert_eq!(result.warnings, 0);
        // Info issue is grouped but not counted as error or warning
        assert_eq!(result.groups.len(), 2);
    }

    #[test]
    fn test_group_issues_empty() {
        let result = group_issues("test", vec![]);
        assert_eq!(result.errors, 0);
        assert_eq!(result.warnings, 0);
        assert!(result.groups.is_empty());
        assert!(result.as_ref().contains(" OK"));
    }

    #[test]
    fn test_combine_stdout_stderr_empty_stderr() {
        let output = make_output("hello world");
        let combined = combine_stdout_stderr(&output);
        assert_eq!(&*combined, "hello world");
        // When stderr is empty, should borrow (Cow::Borrowed)
        assert!(matches!(combined, Cow::Borrowed(_)));
    }

    #[test]
    fn test_combine_stdout_stderr_with_stderr() {
        let output = make_output_full("out", "err", Some(1));
        let combined = combine_stdout_stderr(&output);
        assert_eq!(&*combined, "out\nerr");
        // When stderr is non-empty, should own (Cow::Owned)
        assert!(matches!(combined, Cow::Owned(_)));
    }

    #[test]
    fn test_combine_stdout_stderr_both_empty() {
        let output = make_output("");
        let combined = combine_stdout_stderr(&output);
        assert_eq!(&*combined, "");
        assert!(matches!(combined, Cow::Borrowed(_)));
    }

    // ========================================================================
    // architecture-12: KNOWN_LINTERS drift guards
    // ========================================================================

    /// Every entry in `KNOWN_LINTERS` must also be registered in
    /// `KNOWN_SUBCOMMANDS` (cmd/registry.rs).  A linter name absent from
    /// `KNOWN_SUBCOMMANDS` would route to the generic passthrough at runtime —
    /// failing with "No such file or directory" — rather than reaching the lint
    /// handler.  This guard catches the drift at compile/test time.
    #[test]
    fn test_known_linters_are_subset_of_known_subcommands() {
        for &linter in KNOWN_LINTERS {
            assert!(
                crate::cmd::is_known_subcommand(linter),
                "KNOWN_LINTERS entry '{linter}' is not in KNOWN_SUBCOMMANDS — \
                 add it to cmd/registry.rs so dispatch routes to the lint handler"
            );
        }
    }

    /// The `lint::run` dispatch match arms must stay in sync with
    /// `KNOWN_LINTERS`.  Adding a linter to only one of the two causes silent
    /// routing failures.  Update `LINT_DISPATCH_KEYS` below every time a new
    /// linter is added or removed.
    #[test]
    fn test_lint_dispatch_keys_equal_known_linters() {
        // Mirror of the match arms in `lint::run`. Keep this list sorted.
        let dispatch_keys = &[
            "biome",
            "black",
            "dprint",
            "eslint",
            "gofmt",
            "golangci-lint",
            "mypy",
            "oxlint",
            "prettier",
            "rubocop",
            "ruff",
            "rustfmt",
            "swiftlint",
        ];
        let mut sorted_dispatch = dispatch_keys.to_vec();
        let mut sorted_known = KNOWN_LINTERS.to_vec();
        sorted_dispatch.sort_unstable();
        sorted_known.sort_unstable();
        assert_eq!(
            sorted_dispatch, sorted_known,
            "lint::run dispatch keys and KNOWN_LINTERS are out of sync — \
             add the new linter to both the match statement and KNOWN_LINTERS"
        );
    }

    #[test]
    fn only_a_rule_of_a_known_form_tells_the_finding() {
        let cases: &[(&str, &[&str], &[&str])] = &[
            (
                "biome",
                &[
                    "lint/suspicious/noDoubleEquals",
                    "assist/source/organizeImports",
                    "suppressions/unused",
                ],
                &[
                    "parse",
                    "format",
                    "internalError/fs",
                    "plugin",
                    "check",
                    "suppressions/parse",
                ],
            ),
            (
                "oxlint",
                &[
                    "eqeqeq",
                    "import/no-unresolved",
                    "@typescript-eslint/no-explicit-any",
                    "@next/next/no-img-element",
                    "eslint(eqeqeq)",
                    "eslint-plugin-react-hooks(exhaustive-deps)",
                ],
                &[
                    "typescript(TS2322)",
                    "eslint(eqeqeq): Expected ===",
                    "Parsing error:",
                ],
            ),
            ("prettier", &["formatting"], &["other"]),
            ("rustfmt", &["formatting"], &["other"]),
            (
                "rubocop",
                &["Style/StringLiterals", "RSpec/Rails/HttpStatus"],
                &["Lint/Syntax", "Syntax", "fatal"],
            ),
            // `ruff format`. The view of `ruff check` has the messages.
            (
                "ruff",
                &["formatting"],
                &["F401", "invalid-syntax", "E902", "E999", "io-error"],
            ),
            ("a new linter", &[], &["F401", "formatting"]),
        ];
        for (tool, known, unknown) in cases {
            for (rules, tells) in [
                (known, true),
                (unknown, false),
                (&[UNKNOWN_RULE, ""].as_slice(), false),
            ] {
                for rule in *rules {
                    let issue = LintIssue {
                        file: "a".to_string(),
                        line: 1,
                        rule: rule.to_string(),
                        message: "m".to_string(),
                        severity: LintSeverity::Error,
                    };
                    let result = group_report(tool, vec![issue], true);
                    assert_eq!(result.is_complete(), tells, "{tool}: {rule:?}");
                }
            }
        }
    }

    #[test]
    fn a_message_tells_the_finding_of_a_linter_that_shows_messages() {
        for tool in SHOWS_MESSAGES {
            for (file, message, tells) in [
                ("a", "m", true),
                ("a", "m\n\n\tn\n", true),
                ("a", "", false),
                ("a", " \n", false),
                ("", "m", false),
            ] {
                let issue = LintIssue {
                    file: file.to_string(),
                    line: 1,
                    rule: UNKNOWN_RULE.to_string(),
                    message: message.to_string(),
                    severity: LintSeverity::Error,
                };
                let result = group_report(tool, vec![issue.clone()], true);
                assert_eq!(result.is_complete(), tells, "{tool}: {file:?} {message:?}");
                assert!(!group_report(tool, vec![issue], false).is_complete());
                if tells {
                    let shown = message.trim().replace('\n', "\n    ");
                    let view = format!(" (unknown) (1 error):\n  a:1: {shown}");
                    assert!(result.as_ref().ends_with(&view), "{}", result.as_ref());
                }
            }
        }
    }

    /// The view of these linters has each message, so the form of a rule proves nothing.
    #[test]
    fn a_view_of_findings_needs_the_file_and_the_message_of_each_finding() {
        for tool in CLEARLY_SHORTER {
            for rule in ["F401", "E902", "invalid-syntax", "Force Cast", UNKNOWN_RULE] {
                for (file, message, tells) in [
                    ("a", "m", true),
                    ("a", "m\n\n\tn\n", true),
                    ("a", "", false),
                    ("a", " \n", false),
                    ("", "m", false),
                ] {
                    let findings = |reads_all| {
                        let issue = LintIssue {
                            file: file.to_string(),
                            line: 1,
                            rule: rule.to_string(),
                            message: message.to_string(),
                            severity: LintSeverity::Error,
                        };
                        let finding = Finding { issue, column: 7 };
                        report_of_findings(tool, vec![finding], reads_all)
                    };
                    let result = findings(true);
                    assert_eq!(result.is_complete(), tells, "{tool}: {file:?} {message:?}");
                    assert!(!findings(false).is_complete());
                    if tells {
                        let mut lines = message.trim().lines();
                        let mut shown = lines.next().unwrap().to_string();
                        if rule != UNKNOWN_RULE {
                            shown += &format!(" [{rule}]");
                        }
                        for line in lines {
                            shown += &format!("\n  {line}");
                        }
                        let view = format!("{tool} 1 errors, 0 warnings\na\n 1:7 {shown}");
                        assert_eq!(result.as_ref(), view);
                    }
                }
            }
        }
    }

    /// Only such a report makes a run silent.
    #[test]
    fn a_report_is_proven_clean_only_if_each_part_says_so() {
        type Parse = fn(&CommandOutput) -> ParseResult<LintResult>;
        let cases: &[(Parse, &str, bool)] = &[
            (eslint::parse_impl, "[]", true),
            (
                eslint::parse_impl,
                r#"[{"filePath":"/a.js","messages":[],"suppressedMessages":[],"errorCount":0,"fatalErrorCount":0,"warningCount":0}]"#,
                true,
            ),
            (eslint::parse_impl, r#"[{"filePath":"/a.js"}]"#, false),
            (
                eslint::parse_impl,
                r#"[{"filePath":"/a.js","messages":[],"crash":"m"}]"#,
                false,
            ),
            (
                eslint::parse_impl,
                r#"[{"filePath":"/a.js","messages":[],"warningCount":1}]"#,
                false,
            ),
            // A message that the parser drops, because it has no severity.
            (
                eslint::parse_impl,
                r#"[{"filePath":"/a.js","messages":[{"message":"m"}],"errorCount":0}]"#,
                false,
            ),
            (golangci::parse_impl, r#"{"Issues":null}"#, true),
            (
                golangci::parse_impl,
                r#"{"Issues":[],"Report":{"Warnings":[],"Linters":[]}}"#,
                true,
            ),
            (
                golangci::parse_impl,
                r#"{"Issues":[],"Report":{"Error":"m"}}"#,
                false,
            ),
            (
                golangci::parse_impl,
                r#"{"Issues":[{"Text":"m"}],"Report":{}}"#,
                false,
            ),
        ];
        for (parse, report, clean) in cases {
            let ParseResult::Full(result) = parse(&make_output(report)) else {
                panic!("no summary for {report}");
            };
            assert_eq!(result.is_proven_clean(), *clean, "{report}");
        }
    }

    /// Each parser with a report that it knows, and the same report with a part
    /// that it does not know.
    #[test]
    fn a_summary_is_complete_only_if_the_parser_knows_the_whole_report() {
        type Parse = fn(&CommandOutput) -> ParseResult<LintResult>;
        let eslint_json = r#"[{"filePath":"/a.js","messages":[{"ruleId":"semi","severity":2,"message":"m","line":1}],"errorCount":1,"warningCount":0}]"#;
        let eslint_text = "/a.js\n  1:7  error  Missing semicolon  semi\n\n\
                           ✖ 1 problem (1 error, 0 warnings)\n";
        let biome = r#"{"summary":{"errors":1},"diagnostics":[{"category":"lint/a","severity":"error","location":{"file":"a.ts"}}],"command":"check"}"#;
        let golangci = r#"{"Issues":[{"FromLinter":"errcheck","Text":"m","Pos":{"Filename":"a.go","Line":1}}],"Report":{"Linters":[]}}"#;
        let rubocop = r#"{"files":[{"path":"a.rb","offenses":[{"cop_name":"Style/A"}]}],"summary":{"offense_count":1}}"#;
        let ruff = r#"[{"code":"F401","message":"m","filename":"a.py","location":{"row":1}}]"#;
        let swiftlint = r#"[{"file":"a.swift","line":1,"rule_id":"force_cast","severity":"Error","reason":"m"}]"#;
        let ruff_text = "a.py:1:8: F401 `os` imported but unused\nFound 1 error.\n";
        let swiftlint_text = "a.swift:1:7: error: Force casts should be avoided (force_cast)\n\
                              Done linting! Found 1 violation, 1 serious in 1 file.\n";
        let oxlint =
            r#"[{"filePath":"a.ts","messages":[{"ruleId":"eqeqeq","severity":2,"line":1}]}]"#;
        let mypy = r#"{"file":"a.py","line":1,"message":"m","hint":null,"code":"return","severity":"error"}"#;
        let prettier = "Checking formatting...\n[warn] a.ts\n\
                        [warn] Code style issues found in the above file. Run Prettier.\n";
        let cases: &[(Parse, &str, &str, &str)] = &[
            // A finding without a rule that is no parse error.
            (eslint::parse_impl, eslint_json, "\"semi\"", "null"),
            (eslint::parse_impl, eslint_json, "\"m\"", "\"\""),
            (eslint::parse_impl, eslint_text, "  error  ", "  fatal  "),
            (
                eslint::parse_impl,
                eslint_json,
                "\"errorCount\":1",
                "\"errorCount\":2",
            ),
            (eslint::parse_impl, eslint_text, "semicolon", "semi\ncolon"),
            (
                eslint::parse_impl,
                eslint_json,
                "\"warningCount\"",
                "\"crash\"",
            ),
            // Only the limit of warnings can fail this run.
            (
                eslint::parse_impl,
                eslint_json,
                "\"severity\":2",
                "\"severity\":1",
            ),
            (eslint::parse_impl, eslint_text, "\n\n", "\nOops!\n"),
            (eslint::parse_impl, eslint_text, "(1 error", "(2 errors"),
            (
                biome::parse_check_impl,
                biome,
                "\"errors\":1",
                "\"diagnosticsNotPrinted\":3",
            ),
            (biome::parse_check_impl, biome, "\"command\"", "\"error\""),
            (
                golangci::parse_impl,
                golangci,
                "\"Linters\":[]",
                "\"Error\":\"no go.mod\"",
            ),
            (golangci::parse_impl, golangci, "\"Line\":1", "\"Row\":1"),
            (
                golangci::parse_impl,
                golangci,
                "\"Line\":1",
                "\"Line\":1,\"Cause\":\"m\"",
            ),
            (
                golangci::parse_impl,
                golangci,
                "\"Text\"",
                "\"Cause\":\"m\",\"Text\"",
            ),
            (golangci::parse_impl, golangci, "\"m\"", "\"\""),
            (golangci::parse_impl, golangci, "a.go", ""),
            (
                rubocop::parse_impl,
                rubocop,
                "\"offense_count\":1",
                "\"offense_count\":2",
            ),
            (
                rubocop::parse_impl,
                rubocop,
                "{\"files\"",
                "{\"errors\":[],\"files\"",
            ),
            (ruff::parse_check_impl, ruff, "[{", "[{\"error\":\"m\"},{"),
            (ruff::parse_check_impl, ruff, "\"m\"", "\"\""),
            (ruff::parse_check_impl, ruff_text, "Found 1", "Found 2"),
            (
                ruff::parse_check_impl,
                ruff_text,
                "\nFound",
                "\nOops!\nFound",
            ),
            (swiftlint::parse_impl, swiftlint, "\"rule_id\"", "\"error\""),
            (swiftlint::parse_impl, swiftlint, "Error", "Warning"),
            (swiftlint::parse_impl, swiftlint, "\"m\"", "\"\""),
            (
                swiftlint::parse_impl,
                swiftlint_text,
                "\nDone",
                "\nOops!\nDone",
            ),
            (
                swiftlint::parse_impl,
                swiftlint_text,
                "1 violation,",
                "2 violations,",
            ),
            (
                swiftlint::parse_impl,
                swiftlint_text,
                " error:",
                " warning:",
            ),
            (oxlint::parse_impl, oxlint, "\"eqeqeq\"", "null"),
            (mypy::parse_impl, mypy, "{\"file\"", "Traceback:\n{\"file\""),
            (
                mypy::parse_impl,
                mypy,
                "\"message\"",
                "\"cause\":\"m\",\"message\"",
            ),
            (mypy::parse_impl, mypy, "\"m\"", "\"\""),
            (mypy::parse_impl, mypy, "a.py", ""),
            (mypy::parse_impl, mypy, "null", "{\"cause\":\"m\"}"),
            (mypy::parse_impl, mypy, "\"error\"", "\"fatal\""),
            // A note alone does not tell why the run failed.
            (mypy::parse_impl, mypy, "\"error\"", "\"note\""),
            (
                prettier::parse_check_impl,
                prettier,
                "Checking formatting...",
                "Oops",
            ),
        ];
        for (parse, known, part, unknown_part) in cases {
            assert!(known.contains(part), "{known} has no {part}");
            for (report, complete) in [
                (known.to_string(), true),
                (known.replacen(part, unknown_part, 1), false),
            ] {
                let output = crate::cmd::test_utils::make_output_full(&report, "", Some(1));
                let is_complete = match parse(&output) {
                    ParseResult::Full(result) | ParseResult::Degraded(result, _) => {
                        result.is_complete()
                    }
                    // The report of the tool shows, with each exit code.
                    ParseResult::Passthrough(_) | ParseResult::RawPassthrough => false,
                };
                assert_eq!(is_complete, complete, "{report}");
            }
        }
    }
}
