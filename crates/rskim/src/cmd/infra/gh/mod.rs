//! `skim gh`: a view of `gh run watch`, and the output of `gh` for all else.
//!
//! No other command gets a view. Into a pipe, `gh` prints compact text and tables, and
//! a shorter form leaves out facts: the annotations of a run, the lines of a log, the
//! columns of a list, the fields of an API item.

pub(crate) mod run_watch;
pub(super) mod streaming;

use std::process::ExitCode;

use crate::analytics::CommandType;
use crate::cmd::{
    RunContext, ToolRunConfig, run_raw_passthrough, run_tool, should_read_stdin, user_has_flag,
};

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "gh",
    env_overrides: &[],
    install_hint: "Install gh: https://cli.github.com/",
    family: "infra",
    // The tables of `gh` use tabs, and no parser reads them (PF-006).
    skip_ansi_strip: true,
    command_type: CommandType::Infra,
    expected_exit_codes: &[],
    forward_stderr: false,
    skip_net_savings_guard: false,
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

/// Run `skim gh [args...]`.
pub(crate) fn run(args: &[String], ctx: &RunContext) -> anyhow::Result<ExitCode> {
    // With `--exit-status` the exit code is the answer, and `gh` gets no help from skim.
    if let [run, watch, rest @ ..] = args
        && run == "run"
        && watch == "watch"
        && !user_has_flag(
            crate::cmd::rewrite::args_before_separator(rest),
            &["--exit-status"],
        )
    {
        return run_watch::run_watch(rest, ctx);
    }

    // `skim gh` and `skim gh api` give piped text back. The runner reads it, and it
    // also makes the envelope of `--json` and the statistics. Else `gh` streams.
    let is_api = args.first().is_some_and(|arg| arg == "api");
    let words = if is_api { &args[1..] } else { args };
    if ctx.json_output || ctx.show_stats || should_read_stdin(words) {
        return run_tool(
            CONFIG,
            words,
            ctx,
            |command| {
                if is_api {
                    command.insert(0, "api".to_string());
                }
            },
            super::passthrough_parse,
        );
    }
    run_raw_passthrough(CONFIG.program, args, CONFIG.env_overrides)
}
