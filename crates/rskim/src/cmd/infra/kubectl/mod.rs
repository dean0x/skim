//! `skim kubectl`: a view of the logs, and the text of the tool for all else.
//!
//! - `kubectl logs` → [`super::run_log`]
//!
//! No other command gets a view. The table of `get` is compact, and each field of
//! it and of `describe` can tell the cause.

use std::process::ExitCode;

use crate::analytics::CommandType;
use crate::cmd::{ToolRunConfig, run_tool};

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "kubectl",
    env_overrides: &[],
    install_hint: "Install kubectl: https://kubernetes.io/docs/tasks/tools/",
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

/// Global kubectl flags that accept a value in the following token.
///
/// Used by [`find_subcommand_index`] to skip global flags before the
/// actual subcommand when dispatching (e.g. `kubectl -n ns get pods`).
const KUBECTL_VALUE_FLAGS: &[&str] = &[
    "--context",
    "-n",
    "--namespace",
    "--kubeconfig",
    "--server",
    "--as",
    "--as-group",
    "-v",
    "--v",
    "--request-timeout",
    "--cache-dir",
    "--cluster",
    "--token",
    "--user",
];

/// Run `skim kubectl [args...]`.
pub(crate) fn run(args: &[String], ctx: &crate::cmd::RunContext) -> anyhow::Result<ExitCode> {
    let sub_idx = super::find_subcommand_index(args, KUBECTL_VALUE_FLAGS);
    let subcmd = args.get(sub_idx).map(|s| s.as_str()).unwrap_or("");

    match subcmd {
        "logs" => super::run_log(CONFIG, args, ctx, "logs"),
        _ => run_tool(CONFIG, args, ctx, |_| {}, super::passthrough_parse),
    }
}
