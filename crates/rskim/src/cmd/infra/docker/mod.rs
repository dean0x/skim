//! `skim docker`: a view of the logs, and the text of the tool for all else.
//!
//! - `docker logs`, `docker compose logs` → [`super::run_log`]
//!
//! No other command gets a view. A table (`ps`, `images`, `compose ps`), the JSON
//! of `inspect` and the text of `build` hold the cause in fields that a shorter
//! view would leave out.

use std::process::ExitCode;

use crate::analytics::CommandType;
use crate::cmd::{ToolRunConfig, run_tool};

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "docker",
    env_overrides: &[],
    install_hint: "Install Docker: https://docs.docker.com/get-docker/",
    family: "infra",
    skip_ansi_strip: false,
    command_type: CommandType::Infra,
    expected_exit_codes: &[],
    forward_stderr: false,
    skip_net_savings_guard: false,
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

/// Global docker flags that accept a value in the following token.
///
/// Used by [`super::find_subcommand_index`] to skip global flags before the
/// actual subcommand when dispatching (e.g. `docker --host tcp://h:2376 ps`).
const DOCKER_VALUE_FLAGS: &[&str] = &["--host", "-H", "--context", "--config", "--log-level", "-l"];

/// Run `skim docker [args...]`.
pub(crate) fn run(args: &[String], ctx: &crate::cmd::RunContext) -> anyhow::Result<ExitCode> {
    let sub_idx = super::find_subcommand_index(args, DOCKER_VALUE_FLAGS);
    let subcmd = args.get(sub_idx).map(|s| s.as_str()).unwrap_or("");
    let action = args.get(sub_idx + 1).map(|s| s.as_str()).unwrap_or("");

    match (subcmd, action) {
        ("logs", _) => super::run_log(CONFIG, args, ctx, "logs"),
        ("compose", "logs") => super::run_log(CONFIG, args, ctx, "compose logs"),
        _ => run_tool(CONFIG, args, ctx, |_| {}, super::passthrough_parse),
    }
}
