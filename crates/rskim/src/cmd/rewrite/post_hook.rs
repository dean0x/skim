//! The post-run hook: Claude Code's `PostToolUse` event for a Bash call.
//!
//! The command already ran. [`run_post_hook`] reads the captured `tool_response`
//! and, in auto permission mode, replaces `stdout` with a compressed view and
//! adds one skim marker line to `stderr`. It only transforms the text it was
//! given: it starts no process, opens no file, and never returns a permission
//! decision. The one exception is the analytics row of a view that it served:
//! after the answer, it opens the analytics database if that exists. Every path
//! exits 0 with empty stderr; a decline sends nothing, so the model gets the raw
//! output.
//!
//! This module also owns the allow-list of commands whose output it may
//! compress. A command is on it when the rewrite engine matched one of the rule
//! prefixes in [`POST_COMPRESS_RULES`], or matched the `cat` handler on exactly
//! one declaration file.
//!
//! The list keys on the rule *prefix*, never on the rewrite target: `ruff check`
//! and bare `ruff` share one target, as do `golangci-lint run` and bare
//! `golangci-lint`, and only the prefix tells a lint run from a `--version` call.
//!
//! No member of the list routes through a tool whose output skim must mask
//! (`RewriteResult::masks_output`), and [`post_tool_for`] re-checks that at
//! lookup time so a future rule cannot add one by accident.

use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use super::engine::{Purpose, strip_env_vars, try_rewrite_for};
use super::handlers::CAT_HANDLER_PREFIX;
use super::hook::{
    AUTO_PERMISSION_MODE, command_gates, guarded, install_hook_panic_logger, write_hook_response,
};
use super::types::RewriteResult;
use crate::analytics::{AfterRunView, record_after_run};
use crate::cmd::execution::{ExitSource, raw_unless_view_is_proven};
use crate::cmd::hooks::claude::{PostToolUseInput, format_post_response};
use crate::cmd::lint::{
    biome, eslint, golangci, mypy, oxlint, rubocop, ruff, swiftlint, text_unless_clearly_shorter,
};
use crate::cmd::session::AgentKind;
use crate::cmd::test::{cargo, pytest};
use crate::output::canonical::{LintResult, RunView};
use crate::output::fidelity::{FidelityDecision, decide_with_notice};
use crate::output::{
    POST_VIEW_MARKER_PREFIXES, ParseResult, REWRITE_ORIGIN_ENV, lossy_view_marker,
    post_parsed_view_marker, strip_ansi_cow, within_output_limit,
};
use crate::runner::CommandOutput;

#[cfg(test)]
use crate::output::MAX_STDOUT_CHARS;

/// `tool_response` keys whose presence means the run is not a plain foreground
/// run whose `stdout` is the whole output.
const DECLINING_RESPONSE_KEYS: [&str; 3] = [
    "persistedOutputPath",
    "backgroundTaskId",
    "returnCodeInterpretation",
];

/// What the post-run hook does with the captured output of an allow-listed command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PostTool {
    CargoTest,
    Pytest,
    Eslint,
    RuffCheck,
    Mypy,
    Golangci,
    Rubocop,
    Oxlint,
    /// `biome check` and `biome lint`, with or without `npx`.
    BiomeCheck,
    Swiftlint,
    /// One declaration file (`.d.ts`, `.d.mts`, `.d.cts`, `.pyi`) read with `cat`.
    Cat,
}

/// The rule prefixes the post-run hook compresses, each with its tool.
///
/// Every prefix is also a prefix in the rewrite rule table; a unit test pins that.
pub(super) const POST_COMPRESS_RULES: &[(&[&str], PostTool)] = &[
    (&["cargo", "test"], PostTool::CargoTest),
    (&["pytest"], PostTool::Pytest),
    (&["python", "-m", "pytest"], PostTool::Pytest),
    (&["python3", "-m", "pytest"], PostTool::Pytest),
    (&["eslint"], PostTool::Eslint),
    (&["npx", "eslint"], PostTool::Eslint),
    (&["ruff", "check"], PostTool::RuffCheck),
    (&["mypy"], PostTool::Mypy),
    (&["python", "-m", "mypy"], PostTool::Mypy),
    (&["python3", "-m", "mypy"], PostTool::Mypy),
    (&["golangci-lint", "run"], PostTool::Golangci),
    (&["rubocop"], PostTool::Rubocop),
    (&["bundle", "exec", "rubocop"], PostTool::Rubocop),
    (&["oxlint"], PostTool::Oxlint),
    (&["npx", "oxlint"], PostTool::Oxlint),
    (&["biome", "check"], PostTool::BiomeCheck),
    (&["biome", "lint"], PostTool::BiomeCheck),
    (&["npx", "biome", "check"], PostTool::BiomeCheck),
    (&["npx", "biome", "lint"], PostTool::BiomeCheck),
    (&["swiftlint"], PostTool::Swiftlint),
    (&["bundle", "exec", "swiftlint"], PostTool::Swiftlint),
];

/// The tool the post-run hook uses for `result`, or `None` when the command is
/// not on the allow-list.
///
/// Fails closed: a result that masks output, has no matched prefix, or is a
/// `cat` result in a layout this module does not know gets `None`.
pub(super) fn post_tool_for(result: &RewriteResult) -> Option<PostTool> {
    if result.masks_output {
        return None;
    }
    let prefix = result.matched_prefix?;
    if prefix == CAT_HANDLER_PREFIX {
        return cat_post_tool(&result.tokens);
    }
    POST_COMPRESS_RULES
        .iter()
        .find(|(allowed, _)| *allowed == prefix)
        .map(|(_, tool)| *tool)
}

/// The tool for a `cat` rewrite of exactly one declaration file.
///
/// The cat handler builds `[<origin tag>, skim, <file>, <mode>]` for one file.
/// Two or more files give five or more tokens, and caller env vars add leading
/// tokens, so both give a different token count and are refused. A glob, brace or `$`
/// in the one argument can expand to several files in the shell, so it is
/// refused too. The cat handler gives `--mode=structure` to declaration files
/// only, so prose and data files are refused by their mode.
fn cat_post_tool(tokens: &[String]) -> Option<PostTool> {
    let [origin, skim, file, mode] = tokens else {
        return None;
    };
    (origin.starts_with(REWRITE_ORIGIN_ENV)
        && skim == "skim"
        && !file.contains(['*', '?', '[', '{', '$'])
        && mode == "--mode=structure")
        .then_some(PostTool::Cat)
}

// ============================================================================
// The post path
// ============================================================================

/// Run the `PostToolUse` hook for `input`, which the router read from stdin.
/// A decline, a bad input, a closed stdout and a panic all end the same way:
/// nothing on stdout, nothing on stderr, exit 0. A view that went out gets one
/// analytics row, and no failure of that write shows.
pub(super) fn run_post_hook(input: &Value, agent: AgentKind, analytics_enabled: bool) -> ExitCode {
    install_hook_panic_logger("post");
    let start = Instant::now();
    if let Some(answer) = guarded(|| post_answer(input, agent)).flatten()
        && write_hook_response(&answer.response).is_ok()
        && analytics_enabled
    {
        let duration = start.elapsed();
        let _ = guarded(|| {
            record_after_run(&AfterRunView {
                raw: answer.raw,
                served: &answer.view.served,
                marker: &answer.view.marker,
                session_id: answer.session_id,
                duration,
            });
        });
    }
    ExitCode::SUCCESS
}

/// The response of the hook, and what its analytics row needs.
struct PostAnswer<'a> {
    response: Value,
    raw: &'a str,
    view: ServedView,
    session_id: Option<&'a str>,
}

/// The answer for a `PostToolUse` input, or `None` for no output.
fn post_answer(input: &Value, agent: AgentKind) -> Option<PostAnswer<'_>> {
    if agent != AgentKind::ClaudeCode {
        return None;
    }
    let call = PostToolUseInput::parse(input)?;
    if call.permission_mode != Some(AUTO_PERMISSION_MODE) {
        return None;
    }
    let (stdout, stderr) = captured_stdout(call.tool_response)?;
    let view = served_view(call.command, stdout, stderr).ok()?;
    Some(PostAnswer {
        response: format_post_response(call.tool_response, &view.served, &view.marker)?,
        raw: stdout,
        view,
        session_id: call.session_id,
    })
}

/// A replacement for stdout and the notice to append to stderr.
#[derive(Debug)]
pub(crate) struct ServedView {
    pub(crate) served: String,
    pub(crate) marker: String,
}

/// The first gate that declines a view.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ViewDecline {
    Shape,
    NoParser,
    Text,
    Tokenizer,
    View,
    NoSaving,
}

/// Compute the same view that the post-run hook would serve for a plain command.
/// The caller checks result metadata and owns panic handling. This function never
/// runs the command or opens its arguments. The rewrite probe checks known tools.
#[must_use = "the view or its decline reason must be handled"]
pub(crate) fn served_view(
    command: &str,
    stdout: &str,
    stderr: &str,
) -> Result<ServedView, ViewDecline> {
    served_view_with_tokenizer(command, stdout, stderr, crate::tokens::cl100k_is_ready)
}

pub(in crate::cmd) fn served_view_with_tokenizer(
    command: &str,
    stdout: &str,
    stderr: &str,
    tokenizer_ready: impl FnOnce() -> bool,
) -> Result<ServedView, ViewDecline> {
    let (tokens, has_operator_chars) = command_gates(command).map_err(|_| ViewDecline::Shape)?;
    if has_operator_chars || !command_is_plain(command, &tokens) {
        return Err(ViewDecline::Shape);
    }
    let rewrite = try_rewrite_for(&tokens, Purpose::AfterRun).ok_or(ViewDecline::NoParser)?;
    let tool = post_tool_for(&rewrite).ok_or(ViewDecline::NoParser)?;
    if !stdout_is_clean(stdout, stderr) {
        return Err(ViewDecline::Text);
    }
    if !tokenizer_ready() {
        return Err(ViewDecline::Tokenizer);
    }
    let (served, marker) = match tool {
        // The cat handler copied its one file argument to the third token.
        PostTool::Cat => cat_view(stdout, rewrite.tokens.get(2).ok_or(ViewDecline::View)?),
        // The label is the rule prefix, a fixed string from the rule table.
        parser => parsed_view(
            parser,
            &rewrite.matched_prefix.ok_or(ViewDecline::View)?.join(" "),
            stdout,
        ),
    }
    .ok_or(ViewDecline::View)?;
    // The guard charges the marker to the view: a view that saves less than its
    // own marker costs gives no output.
    if served.trim().is_empty()
        || decide_with_notice(stdout, &served, Some(&marker)) != FidelityDecision::Keep
    {
        return Err(ViewDecline::NoSaving);
    }
    Ok(ServedView { served, marker })
}

/// Command shapes declined on top of the shared gates. A background `&`, a
/// redirect or a substitution means the captured text may not be the plain
/// output of one command; an env prefix or `SKIM_PASSTHROUGH` asks for raw
/// output. Text checks only: no process runs and no env var is read.
fn command_is_plain(command: &str, tokens: &[&str]) -> bool {
    !command.contains(['&', '>', '<'])
        && !command.contains("$(")
        && !command.contains("SKIM_PASSTHROUGH")
        && strip_env_vars(tokens) == 0
}

/// The two captured streams of a finished foreground run with complete output.
fn captured_stdout(response: &Map<String, Value>) -> Option<(&str, &str)> {
    let is_false = |key: &str| response.get(key) == Some(&Value::Bool(false));
    let finished = is_false("interrupted")
        && is_false("isImage")
        && !DECLINING_RESPONSE_KEYS
            .iter()
            .any(|key| response.contains_key(*key));
    let stdout = response.get("stdout")?.as_str()?;
    let stderr = match response.get("stderr") {
        None => "",
        Some(value) => value.as_str()?,
    };
    finished.then_some((stdout, stderr))
}

/// Reject incomplete text and output that already has a view marker.
fn stdout_is_clean(stdout: &str, stderr: &str) -> bool {
    let has_marker = |text: &str| {
        POST_VIEW_MARKER_PREFIXES
            .iter()
            .any(|prefix| text.contains(prefix))
    };
    !stdout.trim().is_empty()
        && !stdout.contains(['\0', '\u{FFFD}'])
        && within_output_limit(stdout.chars().count())
        && !has_marker(stdout)
        && !has_marker(stderr)
}

/// The view of a one-file `cat` and its marker. The language comes from the
/// path the command named. The file is never opened: the text is what `cat`
/// printed, so a control byte inside a string literal survives.
fn cat_view(raw: &str, path: &str) -> Option<(String, String)> {
    let served =
        rskim_core::transform_auto(raw, Path::new(path), rskim_core::Mode::Structure).ok()?;
    Some((served, lossy_view_marker(Some("cat"), "structure", 1, 1)?))
}

/// The parsed summary of a tool's output and its marker. The parser gets the
/// text without escape sequences, as the spawn path gives it. The stderr of the run is
/// no part of the view: it stays in the response as it is.
fn parsed_view(tool: PostTool, label: &str, raw: &str) -> Option<(String, String)> {
    let output = CommandOutput {
        stdout: strip_ansi_cow(raw).into_owned(),
        stderr: String::new(),
        exit_code: None,
        duration: Duration::ZERO,
    };
    let served = match tool {
        PostTool::CargoTest => kept(cargo::parse_impl(&output, false)),
        // The hook sees only runs that passed.
        PostTool::Pytest => kept(pytest::parse(&output.stdout, ExitSource::Process(Some(0)))),
        PostTool::Eslint => kept_lint(eslint::parse_impl(&output), &output),
        PostTool::RuffCheck => kept_lint(ruff::parse_check_impl(&output), &output),
        PostTool::Mypy => kept(mypy::parse_impl(&output)),
        PostTool::Golangci => kept(golangci::parse_impl(&output)),
        PostTool::Rubocop => kept(rubocop::parse_impl(&output)),
        PostTool::Oxlint => kept(oxlint::parse_impl(&output)),
        PostTool::BiomeCheck => kept(biome::parse_check_impl(&output)),
        PostTool::Swiftlint => kept_lint(swiftlint::parse_impl(&output), &output),
        PostTool::Cat => None,
    }?;
    let marker = post_parsed_view_marker(label, raw.len(), served.len());
    Some((served, marker))
}

/// The view of a run that passed, if its parser proves it: the rule of
/// `skim <command>`. A parse without a view gives `None`.
fn kept<T: AsRef<str> + RunView>(parsed: ParseResult<T>) -> Option<String> {
    let proven = raw_unless_view_is_proven(parsed, false, String::new);
    matches!(proven, ParseResult::Full(_) | ParseResult::Degraded(..))
        .then(|| proven.content().to_owned())
}

/// [`kept`] for a linter whose view must be clearly shorter than the text of the tool.
fn kept_lint(parsed: ParseResult<LintResult>, output: &CommandOutput) -> Option<String> {
    kept(text_unless_clearly_shorter(parsed, output))
}

#[cfg(test)]
mod tests {
    use super::super::compound::{split_compound, try_rewrite_compound};
    use super::super::engine::rewrites_to_masking_tool;
    use super::super::rules;
    use super::super::types::{CompoundSplitResult, RewriteCategory};
    use super::*;

    /// The rule the engine finds for captured output from a simple command.
    fn rewrite_of(command: &str) -> Option<RewriteResult> {
        let tokens: Vec<&str> = command.split_whitespace().collect();
        try_rewrite_for(&tokens, Purpose::AfterRun)
    }

    fn post_tool_of(command: &str) -> Option<PostTool> {
        rewrite_of(command).and_then(|result| post_tool_for(&result))
    }

    /// A result with the given pieces, for the shapes the engine never builds.
    fn result_with(
        tokens: &[&str],
        masks_output: bool,
        matched_prefix: Option<&'static [&'static str]>,
    ) -> RewriteResult {
        RewriteResult {
            tokens: tokens.iter().map(|t| (*t).to_string()).collect(),
            category: RewriteCategory::Read,
            masks_output,
            matched_prefix,
            npx_tool: None,
        }
    }

    // ------------------------------------------------------------------
    // The allow-list against the rewrite rule table
    // ------------------------------------------------------------------

    #[test]
    fn every_allow_list_prefix_is_a_rewrite_rule_prefix() {
        for (prefix, _) in POST_COMPRESS_RULES {
            assert!(
                rules::all_rules().any(|rule| rule.prefix == *prefix),
                "{prefix:?} is on the allow-list but is not a rewrite rule prefix"
            );
        }
    }

    /// The cat handler's marker is told apart from a rule prefix by value, so no
    /// rule may carry it.
    #[test]
    fn cat_handler_marker_is_not_a_rewrite_rule_prefix() {
        assert!(rules::all_rules().all(|rule| rule.prefix != CAT_HANDLER_PREFIX));
    }

    #[test]
    fn allow_list_names_each_prefix_once() {
        for (index, (prefix, _)) in POST_COMPRESS_RULES.iter().enumerate() {
            let repeats = POST_COMPRESS_RULES[index + 1..]
                .iter()
                .filter(|(other, _)| other == prefix)
                .count();
            assert_eq!(repeats, 0, "{prefix:?} is on the allow-list twice");
        }
    }

    #[test]
    fn no_allow_list_prefix_rewrites_to_a_masking_tool() {
        for (prefix, _) in POST_COMPRESS_RULES {
            for rule in rules::all_rules().filter(|rule| rule.prefix == *prefix) {
                assert!(
                    !rewrites_to_masking_tool(rule.rewrite_to),
                    "{prefix:?} rewrites to {:?}, a tool whose output skim must mask",
                    rule.rewrite_to
                );
            }
        }
    }

    /// A command built from a prefix reaches that prefix's rule, and not a
    /// more specific rule that shadows it.
    #[test]
    fn every_allow_list_prefix_reaches_its_own_rule() {
        for (prefix, tool) in POST_COMPRESS_RULES {
            let command = prefix.join(" ");
            let result = rewrite_of(&command)
                .unwrap_or_else(|| panic!("{command:?} must match a rewrite rule"));
            assert_eq!(result.matched_prefix, Some(*prefix), "{command:?}");
            assert!(!result.masks_output, "{command:?} must not mask output");
            assert_eq!(post_tool_for(&result), Some(*tool), "{command:?}");
        }
    }

    // ------------------------------------------------------------------
    // Lookup by matched prefix
    // ------------------------------------------------------------------

    #[test]
    fn lookup_gives_the_tool_for_every_allow_listed_command_form() {
        let expected = [
            ("cargo test", PostTool::CargoTest),
            ("cargo test --lib parser::", PostTool::CargoTest),
            ("pytest", PostTool::Pytest),
            ("pytest -x tests/", PostTool::Pytest),
            ("python -m pytest tests/", PostTool::Pytest),
            ("python3 -m pytest tests/", PostTool::Pytest),
            ("eslint src/", PostTool::Eslint),
            ("npx eslint src/", PostTool::Eslint),
            ("ruff check src/", PostTool::RuffCheck),
            ("mypy src/", PostTool::Mypy),
            ("python -m mypy src/", PostTool::Mypy),
            ("python3 -m mypy src/", PostTool::Mypy),
            ("golangci-lint run ./...", PostTool::Golangci),
            ("rubocop app/", PostTool::Rubocop),
            ("bundle exec rubocop app/", PostTool::Rubocop),
            ("oxlint src/", PostTool::Oxlint),
            ("npx oxlint src/", PostTool::Oxlint),
            ("biome check src/", PostTool::BiomeCheck),
            ("biome lint src/", PostTool::BiomeCheck),
            ("npx biome check src/", PostTool::BiomeCheck),
            ("npx biome lint src/", PostTool::BiomeCheck),
            ("swiftlint lint", PostTool::Swiftlint),
            ("bundle exec swiftlint", PostTool::Swiftlint),
        ];
        for (command, tool) in expected {
            assert_eq!(post_tool_of(command), Some(tool), "{command:?}");
        }
    }

    /// A command outside the allow-list gets no view, even if a rule matches.
    #[test]
    fn lookup_gives_none_for_commands_off_the_allow_list() {
        for command in [
            "ruff --version",
            "ruff format src/",
            "ruff format --check src/",
            "golangci-lint",
            "golangci-lint linters",
            "biome format src/",
            "biome ci src/",
            "npx biome format src/",
            // The caller asked for this format.
            "biome check --reporter=json src/",
            "eslint -f json src/",
            "oxlint --format=json src/",
            "oxlint -f json src/",
            "npx oxlint -f json src/",
            "golangci-lint run --out-format json",
            "golangci-lint run --output.json.path=stdout --show-stats=false",
            "golangci-lint run --output.json.path stdout ./...",
            "golangci-lint run --output.text.print-issued-lines=false",
            "mypy -O json src/",
            "mypy --output json src/",
            "python -m mypy -O json src/",
            "python3 -m mypy -Ojson src/",
            "cargo build",
            "cargo nextest run",
            "cargo clippy",
            "git status",
            "npx vitest",
            "npx jest",
            "head -5 src/lib.rs",
            "tail src/lib.rs",
        ] {
            assert_eq!(post_tool_of(command), None, "{command:?}");
        }
    }

    #[test]
    fn lookup_gives_none_for_a_compound_rewrite() {
        let CompoundSplitResult::Compound(segments) = split_compound("cargo test && cargo build")
        else {
            panic!("the command must split at &&");
        };
        let result = try_rewrite_compound(&segments).expect("a segment must rewrite");
        assert_eq!(post_tool_for(&result), None);
    }

    #[test]
    fn lookup_gives_none_for_the_masking_tools() {
        for command in ["env", "printenv HOME", "curl https://example.com"] {
            let result = rewrite_of(command).unwrap_or_else(|| panic!("{command:?} must rewrite"));
            assert!(result.masks_output, "{command:?}");
            assert_eq!(post_tool_for(&result), None, "{command:?}");
        }
    }

    /// An allow-listed prefix on a result that masks output is never served.
    #[test]
    fn lookup_gives_none_when_a_result_masks_output() {
        let result = result_with(&["skim", "test", "cargo"], true, Some(&["cargo", "test"]));
        assert_eq!(post_tool_for(&result), None);
    }

    // ------------------------------------------------------------------
    // cat
    // ------------------------------------------------------------------

    /// #757: `cat` of a code file stays raw, so it has no rewrite and no view.
    #[test]
    fn lookup_gives_none_for_cat_of_a_code_file() {
        for command in ["cat src/lib.rs", "cat app.ts", "cat -s tool.py", "cat *.go"] {
            assert!(rewrite_of(command).is_none(), "{command:?}");
        }
    }

    #[test]
    fn lookup_gives_cat_for_one_declaration_file() {
        for command in [
            "cat types/index.d.ts",
            "cat types/index.d.mts",
            "cat types/index.d.cts",
            "cat stubs/api.pyi",
        ] {
            assert_eq!(post_tool_of(command), Some(PostTool::Cat), "{command:?}");
        }
    }

    #[test]
    fn lookup_gives_none_for_cat_of_several_files() {
        for command in [
            "cat a.d.ts b.d.ts",
            "cat src/*.d.ts",
            "cat src/{a,b}.d.ts",
            "cat src/?.d.ts",
            "cat src/[ab].d.ts",
            "cat $F.d.ts",
        ] {
            assert!(rewrite_of(command).is_some(), "{command:?} must rewrite");
            assert_eq!(post_tool_of(command), None, "{command:?}");
        }
    }

    /// Prose and data formats are not code: the cat rewrite accepts them, the
    /// post path does not.
    #[test]
    fn lookup_gives_none_for_cat_of_prose_and_data_files() {
        for command in [
            "cat README.md",
            "cat package.json",
            "cat ci.yaml",
            "cat ci.yml",
            "cat Cargo.toml",
        ] {
            assert!(rewrite_of(command).is_some(), "{command:?} must rewrite");
            assert_eq!(post_tool_of(command), None, "{command:?}");
        }
    }

    #[test]
    fn lookup_gives_none_for_cat_with_an_env_prefix() {
        let command = "FOO=1 cat src/lib.d.ts";
        assert!(rewrite_of(command).is_some(), "{command:?} must rewrite");
        assert_eq!(post_tool_of(command), None);
    }

    /// A cat result whose layout or mode the owner does not know is refused.
    #[test]
    fn lookup_gives_none_for_a_cat_result_it_cannot_read() {
        let origin = format!("{REWRITE_ORIGIN_ENV}=cat");
        for tokens in [
            vec![origin.as_str(), "skim", "a.pyi", "--mode=full"],
            vec![origin.as_str(), "skim", "a.pyi", "--mode=pseudo"],
            vec![origin.as_str(), "skim", "a.pyi"],
            vec!["skim", "a.pyi", "--mode=structure"],
            vec!["FOO=1", "skim", "a.pyi", "--mode=structure"],
            vec![origin.as_str(), "other", "a.pyi", "--mode=structure"],
            vec![
                origin.as_str(),
                "skim",
                "a.pyi",
                "b.pyi",
                "--mode=structure",
            ],
        ] {
            let result = result_with(&tokens, false, Some(CAT_HANDLER_PREFIX));
            assert_eq!(post_tool_for(&result), None, "{tokens:?}");
        }
    }

    // ------------------------------------------------------------------
    // The post path
    // ------------------------------------------------------------------

    /// A passing libtest run, long enough that its summary and the marker
    /// together are smaller than it.
    fn cargo_stdout() -> String {
        let mut text = String::from("running 40 tests\n");
        for n in 0..40 {
            text.push_str(&format!("test parser::tests::case_{n} ... ok\n"));
        }
        text.push_str(
            "\ntest result: ok. 40 passed; 0 failed; 0 ignored; 0 measured; \
             0 filtered out; finished in 0.01s\n",
        );
        text
    }

    /// A Claude Code `PostToolUse` input in auto mode for a finished run.
    fn call(command: &str, stdout: &str) -> Value {
        serde_json::json!({
            "hook_event_name": "PostToolUse",
            "tool_name": "Bash",
            "permission_mode": "auto",
            "tool_input": { "command": command },
            "tool_response": {
                "stdout": stdout,
                "stderr": "   Compiling skim v1.0.0\n",
                "interrupted": false,
                "isImage": false,
                "noOutputExpected": false,
            },
        })
    }

    fn baseline() -> Value {
        call("cargo test", &cargo_stdout())
    }

    fn respond(input: &Value) -> Option<Value> {
        post_answer(input, AgentKind::ClaudeCode).map(|answer| answer.response)
    }

    fn updated(response: &Value) -> &Value {
        &response["hookSpecificOutput"]["updatedToolOutput"]
    }

    /// Functions with bodies, which structure mode removes, then a constant that
    /// holds an ESC byte.
    fn declaration_source() -> String {
        let steps: String = (0..12)
            .map(|n| {
                format!(
                    "export function step_{n}(value: number): number {{\n  \
                     const doubled = value * 2;\n  return doubled + {n};\n}}\n"
                )
            })
            .collect();
        format!("{steps}export const RED = \"\u{1b}[31m\";\n")
    }

    #[test]
    fn a_passing_cargo_test_run_gets_the_summary_and_one_marker_line() {
        // Escape sequences in the captured text must not reach the parser or the view.
        let colored = cargo_stdout().replace("ok", "\u{1b}[32mok\u{1b}[0m");
        let response = respond(&call("cargo test", &colored)).expect("must compress");
        let keys: Vec<_> = response.as_object().expect("object").keys().collect();
        assert_eq!(keys, ["hookSpecificOutput"]);
        assert_eq!(
            response["hookSpecificOutput"]["hookEventName"],
            "PostToolUse"
        );
        let stdout = updated(&response)["stdout"].as_str().expect("stdout");
        assert!(
            stdout.contains("40") && stdout.len() < colored.len(),
            "{stdout:?}"
        );
        assert!(!stdout.contains('\u{1b}'), "{stdout:?}");
        let stderr = updated(&response)["stderr"].as_str().expect("stderr");
        assert!(
            stderr.starts_with("   Compiling skim v1.0.0\n[skim] compressed view of 'cargo test'"),
            "{stderr:?}"
        );
        assert_eq!(stderr.lines().count(), 2, "one marker line: {stderr:?}");
        assert_eq!(updated(&response)["noOutputExpected"], false);
    }

    /// A line that no parser knows. It has no word such as `error`.
    const CAUSE: &str = "cause-of-the-state-4711";

    /// The usual output of a tool that passed, long enough for a view to pay.
    fn passed_runs() -> Vec<(&'static str, String)> {
        let pytest: String = (0..40)
            .map(|n| format!("tests/test_a.py::test_case_{n} PASSED [ {:>2}%]\n", n * 2))
            .collect();
        let eslint: String = (1..=40)
            .map(|n| {
                format!("  {n}:7  warning  'value' is defined but never used  no-unused-vars\n")
            })
            .collect();
        vec![
            ("cargo test", cargo_stdout()),
            (
                "pytest",
                format!(
                    "===== test session starts =====\ncollected 40 items\n\n{pytest}\n\
                     ===== 40 passed in 0.12s =====\n"
                ),
            ),
            (
                "eslint src",
                format!("\n/w/src/a.js\n{eslint}\n\u{2716} 40 problems (0 errors, 40 warnings)\n"),
            ),
        ]
    }

    /// The hook follows the rule of `skim <command>`: a view goes out only if the parser
    /// knows each line that it leaves out.
    #[test]
    fn a_passed_run_gets_a_view_only_with_each_unknown_line() {
        for (command, passed) in passed_runs() {
            let served = |stdout: &str| {
                let response = respond(&call(command, stdout))?;
                Some(updated(&response)["stdout"].as_str()?.to_string())
            };
            let view = served(&passed).unwrap_or_else(|| panic!("{command}: no view"));
            assert!(view.len() * 2 < passed.len(), "{command}: {view}");

            let few = served(&format!("{CAUSE}\n{passed}"));
            let kept = few.unwrap_or_else(|| panic!("{command}: no view with one line"));
            assert!(kept.contains(CAUSE), "{command}: {kept}");

            let many = format!("{}{passed}", format!("{CAUSE}\n").repeat(11));
            assert_eq!(served(&many), None, "{command}");
        }
    }

    /// The stderr of the run stays byte for byte in front of the marker.
    #[test]
    fn a_warning_on_stderr_stays_next_to_the_view() {
        let mut input = call("cargo test", &cargo_stdout());
        let warning = format!("warning: {CAUSE}\n  --> src/lib.rs:5:9\n");
        input["tool_response"]["stderr"] = warning.clone().into();

        let response = respond(&input).expect("must compress");

        let stderr = updated(&response)["stderr"].as_str().expect("stderr");
        assert!(stderr.starts_with(&warning), "{stderr}");
    }

    #[test]
    fn hook_output_is_unchanged_for_each_gate_table() {
        use serde_json::json;

        let raw = cargo_stdout();
        let rust = format!(
            "//! Module header.\n\n{}fn f() {{}}\n",
            "// A comment for the function.\n".repeat(16)
        );
        let declaration = format!(
            "export function f(a: number): number {{\n{}  return a + 1;\n}}\n",
            "  // A comment for the declaration fixture.\n".repeat(16)
        );
        let with_field = |key: &str, value: Value| {
            let mut input = baseline();
            input["tool_response"][key] = value;
            input
        };
        let at_limit = format!("{raw}{}", " ".repeat(MAX_STDOUT_CHARS - raw.len()));
        let cases = [
            (
                "cargo",
                baseline(),
                Some(concat!(
                    r#"{"hookSpecificOutput":{"hookEventName":"PostToolUse","updatedToolOutput":{"#,
                    r#""stdout":"pass: 40 fail: 0 skip: 0","stderr":"   Compiling skim v1.0.0\n"#,
                    r#"[skim] compressed view of 'cargo test': parsed summary, 1503 B → 24 B — "#,
                    r#"SKIM_PASSTHROUGH=1 for full output","interrupted":false,"isImage":false,"noOutputExpected":false}}}"#,
                )),
            ),
            ("code file", call("cat lib.rs", &rust), None),
            (
                "declaration",
                call("cat f.d.ts", &declaration),
                Some(concat!(
                    r#"{"hookSpecificOutput":{"hookEventName":"PostToolUse","updatedToolOutput":{"#,
                    r#""stdout":"export function f(a: number): number  {...}\n","stderr":"   Compiling skim v1.0.0\n"#,
                    r#"[skim] transformed view (cat → skim --mode=structure): bodies removed — "#,
                    r#"SKIM_PASSTHROUGH=1 for full output","interrupted":false,"isImage":false,"noOutputExpected":false}}}"#,
                )),
            ),
            ("env prefix", call("FOO=1 cargo test", &raw), None),
            ("redirect", call("cargo test > out.txt", &raw), None),
            ("compound", call("cargo test && cargo build", &raw), None),
            ("no parser", call("docker ps", &raw), None),
            ("NUL", call("cargo test", &format!("\0{raw}")), None),
            ("char limit", call("cargo test", &at_limit), None),
            (
                "stdout marker",
                call(
                    "cargo test",
                    &format!("[skim] compressed view of 'x'\n{raw}"),
                ),
                None,
            ),
            (
                "stderr marker",
                with_field("stderr", json!("[skim] compressed view of 'x'")),
                None,
            ),
            ("interrupted", with_field("interrupted", json!(true)), None),
            (
                "persisted",
                with_field("persistedOutputPath", json!("/tmp/out.txt")),
                None,
            ),
            (
                "no saving",
                call(
                    "cat main.d.ts",
                    "export function f(): number {\n  return 1 + 2 + 3;\n}\n",
                ),
                None,
            ),
            ("non-string stderr", with_field("stderr", json!(7)), None),
        ];
        for (name, input, expected) in cases {
            let actual = respond(&input).map(|output| output.to_string());
            assert_eq!(actual.as_deref(), expected, "{name}");
        }
    }

    #[test]
    fn served_view_reports_each_gate_decline_in_order() {
        let cases = [
            ("docker ps > out.txt", "\0", false, ViewDecline::Shape),
            ("docker ps", "\0", false, ViewDecline::NoParser),
            ("cargo test", "\0", false, ViewDecline::Text),
            (
                "cargo test",
                "no tests here\n",
                false,
                ViewDecline::Tokenizer,
            ),
            ("cargo test", "no tests here\n", true, ViewDecline::View),
            (
                "cat main.d.ts",
                "export function f(): number {\n  return 1 + 2 + 3;\n}\n",
                true,
                ViewDecline::NoSaving,
            ),
        ];
        for (command, stdout, ready, expected) in cases {
            assert_eq!(
                served_view_with_tokenizer(command, stdout, "", || ready)
                    .expect_err("must decline"),
                expected,
                "{command}"
            );
        }
    }

    #[test]
    fn served_view_matches_the_hook_for_allow_listed_commands() {
        for (command, stdout) in [
            ("cargo test", cargo_stdout()),
            ("cat lib.d.ts", declaration_source()),
        ] {
            let input = call(command, &stdout);
            let stderr = input["tool_response"]["stderr"].as_str().expect("stderr");
            let view = served_view(command, &stdout, stderr).expect("must compress");
            let response = respond(&input).expect("hook must compress");
            assert_eq!(updated(&response)["stdout"], view.served, "{command}");
            assert_eq!(
                updated(&response)["stderr"],
                format!("{stderr}{}", view.marker),
                "{command}"
            );
        }
    }

    #[test]
    fn probed_names_are_rule_heads_only() {
        use super::super::classify_command;
        use super::super::engine::RESOLVER_OVERRIDE;
        use std::cell::RefCell;

        thread_local! {
            static NAMES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        }
        fn record(program: &str) -> bool {
            NAMES.with_borrow_mut(|names| names.push(program.to_owned()));
            true
        }

        let old = RESOLVER_OVERRIDE.replace(Some(record));
        let stdout = cargo_stdout();
        let cases = ["zzmarker --x", "./run-zzmarker.sh", "wc x", "cargo test"];
        for command in cases {
            let _ = classify_command(command);
        }
        let classified = NAMES.take();
        for command in cases {
            let _ = served_view(command, &stdout, "");
        }
        let measured = NAMES.take();
        RESOLVER_OVERRIDE.set(old);

        for names in [classified, measured] {
            assert!(names.iter().any(|name| name == "cargo"), "{names:?}");
            for name in names {
                assert!(
                    rules::all_rules().any(|rule| rule.prefix.first() == Some(&name.as_str())),
                    "not a rule head: {name}"
                );
            }
        }
    }

    #[test]
    fn each_gate_declines_when_one_field_of_the_baseline_changes() {
        use serde_json::json;
        assert!(respond(&baseline()).is_some(), "the baseline compresses");
        let marked = |text: &str| format!("{text}{}", cargo_stdout());
        let cases: Vec<(&str, Option<Value>)> = vec![
            ("/permission_mode", Some(json!("default"))),
            ("/permission_mode", None),
            ("/hook_event_name", Some(json!("PostToolUseFailure"))),
            ("/tool_name", Some(json!("Read"))),
            ("/tool_input/command", Some(json!(7))),
            ("/tool_response", Some(json!("text"))),
            ("/tool_response/stdout", Some(json!(7))),
            ("/tool_response/stdout", None),
            ("/tool_response/stdout", Some(json!(" \n\t"))),
            ("/tool_response/stdout", Some(json!(marked("\0")))),
            ("/tool_response/stdout", Some(json!(marked("\u{FFFD}")))),
            (
                "/tool_response/stdout",
                Some(json!("x\n".repeat(MAX_STDOUT_CHARS))),
            ),
            (
                "/tool_response/stdout",
                Some(json!(marked("[skim] compressed view of 'x'\n"))),
            ),
            (
                "/tool_response/stdout",
                Some(json!(marked("[skim] transformed view (cat"))),
            ),
            (
                "/tool_response/stderr",
                Some(json!("[skim] compressed view of 'x'")),
            ),
            ("/tool_response/stderr", Some(json!(null))),
            ("/tool_response/interrupted", Some(json!(true))),
            ("/tool_response/interrupted", None),
            ("/tool_response/isImage", Some(json!(true))),
            ("/tool_response/isImage", None),
            (
                "/tool_response/persistedOutputPath",
                Some(json!("/tmp/out.txt")),
            ),
            ("/tool_response/backgroundTaskId", Some(json!("b1"))),
            (
                "/tool_response/returnCodeInterpretation",
                Some(json!("note")),
            ),
        ];
        for (pointer, value) in cases {
            let mut input = baseline();
            let (parent, key) = pointer.rsplit_once('/').expect("pointer");
            let object = input.pointer_mut(parent).and_then(Value::as_object_mut);
            match (&value, object.expect("parent object")) {
                (Some(value), object) => object.insert(key.to_string(), value.clone()),
                (None, object) => object.remove(key),
            };
            assert!(respond(&input).is_none(), "{pointer} = {value:?}");
        }
    }

    #[test]
    fn stdout_is_accepted_below_the_char_limit_and_declined_at_it() {
        let base = cargo_stdout();
        for (chars, compresses) in [(MAX_STDOUT_CHARS - 1, true), (MAX_STDOUT_CHARS, false)] {
            let padded = format!("{base}{}", " ".repeat(chars - base.len()));
            assert_eq!(
                respond(&call("cargo test", &padded)).is_some(),
                compresses,
                "{chars}"
            );
        }
    }

    /// The limit counts characters, not bytes: 28,999 two-byte characters are
    /// more than 29,000 bytes and still compress.
    #[test]
    fn the_char_limit_counts_characters_not_bytes() {
        let base = cargo_stdout();
        let padded = format!("{base}{}", "é".repeat(MAX_STDOUT_CHARS - 1 - base.len()));
        assert_eq!(padded.chars().count(), MAX_STDOUT_CHARS - 1);
        assert!(padded.len() > MAX_STDOUT_CHARS, "{} bytes", padded.len());
        assert!(
            respond(&call("cargo test", &padded)).is_some(),
            "28,999 characters compress"
        );
    }

    #[test]
    fn commands_outside_the_plain_allow_listed_shapes_are_declined() {
        assert!(respond(&baseline()).is_some(), "the baseline compresses");
        for command in [
            "cargo test && cargo build",
            "cargo test | tee out.txt",
            "cargo test &",
            "cargo test > out.txt",
            "cargo test < in.txt",
            "cargo test 2>&1",
            "cargo test $(date)",
            "cargo test\nls",
            "FOO=1 cargo test",
            "SKIM_PASSTHROUGH=1 cargo test",
            "cargo test SKIM_PASSTHROUGH",
            "env",
            "curl https://example.com",
            "git status",
            "cat a.d.ts b.d.ts",
            "cat notes.txt",
        ] {
            assert!(
                respond(&call(command, &cargo_stdout())).is_none(),
                "{command:?}"
            );
        }
        for agent in [AgentKind::CodexCli, AgentKind::GeminiCli, AgentKind::Cursor] {
            assert!(post_answer(&baseline(), agent).is_none(), "{agent:?}");
        }
    }

    #[test]
    fn cat_of_one_declaration_file_compresses_the_given_text_and_never_opens_the_path() {
        let source = declaration_source();
        let response = respond(&call("cat no/such/dir/lib.d.ts", &source)).expect("must compress");
        let stdout = updated(&response)["stdout"].as_str().expect("stdout");
        assert!(stdout.len() < source.len());
        assert!(stdout.contains("step_3"), "{stdout:?}");
        assert!(!stdout.contains("doubled"), "{stdout:?}");
        assert!(
            stdout.contains('\u{1b}'),
            "an ESC byte in a literal survives"
        );
        let stderr = updated(&response)["stderr"].as_str().expect("stderr");
        assert!(
            stderr.contains("[skim] transformed view (cat \u{2192} skim --mode=structure)"),
            "{stderr:?}"
        );
    }

    /// The guard charges the marker: a view smaller than raw, but not by the
    /// marker's own cost, gives no output.
    #[test]
    fn a_view_that_saves_less_than_its_marker_costs_gives_no_output() {
        let source = "export function f(): number {\n  return 1 + 2 + 3;\n}\n";
        let (served, marker) = cat_view(source, "main.d.ts").expect("view");
        assert!(served.len() < source.len(), "the view alone is smaller");
        assert!(
            served.len() + marker.len() >= source.len(),
            "the marker eats the saving"
        );
        assert!(respond(&call("cat main.d.ts", source)).is_none());
    }

    /// Without text there is nothing to replace, and JSON that the caller asked for
    /// stays. A config file of golangci-lint can ask for JSON too: that report gets a
    /// line, and never an empty view.
    #[test]
    fn a_clean_linter_gets_no_marker_for_an_empty_stdout() {
        let linters = [r#"{"Name":"errcheck","Enabled":true}"#; 10].join(",");
        let report = format!(r#"{{"Issues":[],"Report":{{"Linters":[{linters}]}}}}"#);
        for (command, stdout) in [
            ("eslint src", ""),
            ("golangci-lint run", ""),
            ("golangci-lint run --out-format json", report.as_str()),
        ] {
            assert!(respond(&call(command, stdout)).is_none(), "{command}");
        }
        let response = respond(&call("golangci-lint run", &report)).expect("must compress");
        assert_eq!(updated(&response)["stdout"], "golangci-lint OK 0 issues");
    }

    #[test]
    fn an_output_no_parser_understands_gives_no_view_and_a_panic_gives_no_response() {
        assert!(parsed_view(PostTool::CargoTest, "cargo test", "no tests here\n").is_none());
        assert!(parsed_view(PostTool::Pytest, "pytest", "hello\n").is_none());
        assert!(guarded(|| -> Value { panic!("boom") }).is_none());
        assert!(guarded(|| serde_json::json!(1)).is_some());
    }
}
