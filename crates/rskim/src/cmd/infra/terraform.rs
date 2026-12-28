//! Terraform handler: `terraform plan` and `terraform apply`.
//!
//! The view is the text of terraform without its progress lines and the legend
//! of the action symbols. Each other line stays byte for byte, so the resources
//! with their reasons, the attribute changes, the warnings, the drift, the ids
//! and the outputs all reach the reader. With no such line, the output is raw.
//!
//! # SAFETY INVARIANTS
//!
//! `prepare_args` is ALWAYS a no-op for terraform. NEVER inject `-json`:
//! - `-json` for `terraform plan` bypasses interactive approval prompts
//! - `-json` for `terraform apply` bypasses safety confirmations
//! - Injecting these flags could silently trigger infrastructure changes

use std::sync::LazyLock;

use regex::Regex;

use crate::output::ParseResult;
use crate::runner::CommandOutput;

use super::{find_subcommand_index, without_known_lines};
use crate::analytics::CommandType;
use crate::cmd::{ToolRunConfig, run_tool};

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "terraform",
    env_overrides: &[],
    install_hint: "Install Terraform: https://developer.hashicorp.com/terraform/downloads",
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

/// A whole progress line: a resource address at the start of the line, then a
/// known state of a run that is not complete.
static RE_PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"^(?:module\.[\w-]+(?:\[(?:\d+|"[^"]*")\])?\.)*"#,
        r#"(?:data\.)?[\w-]+\.[\w-]+(?:\[(?:\d+|"[^"]*")\])?: "#,
        r"(?:Refreshing state\.\.\.(?: \[id=[^\]]*\])?",
        r"|Reading\.\.\.",
        r"|Still (?:creating|modifying|destroying|reading)\.\.\. ",
        r"\[(?:id=[^\]]*, )?[0-9hms]+ elapsed\])$",
    ))
    .unwrap()
});

/// The sentence before the legend. It is on two lines.
const LEGEND_SENTENCE: [&str; 2] = [
    "Terraform used the selected providers to generate the following execution",
    "plan. Resource actions are indicated with the following symbols:",
];

/// The lines of the legend.
const LEGEND_SYMBOLS: &[&str] = &[
    "  + create",
    "  ~ update in-place",
    "  - destroy",
    "-/+ destroy and then create replacement",
    "+/- create replacement and then destroy",
    " <= read (data resources)",
    "  . forget",
];

/// Run `skim terraform [args...]`.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    match subcommand(args) {
        "plan" => run_tool(plan_config(args), args, ctx, prepare_args, parse_impl),
        "apply" => run_tool(CONFIG, args, ctx, prepare_args, parse_impl),
        _ => run_tool(CONFIG, args, ctx, prepare_args, |output| {
            ParseResult::<String>::Passthrough(output.stdout.clone())
        }),
    }
}

/// The first argument that is no flag. Each global flag of terraform is one word,
/// such as `-chdir=DIR`.
fn subcommand(args: &[String]) -> &str {
    args.get(find_subcommand_index(args, &[]))
        .map_or("", String::as_str)
}

/// Exit code 2 means "changes found" only with `-detailed-exitcode`. In each
/// other run it is a failure.
fn plan_config(args: &[String]) -> ToolRunConfig<'static> {
    let detailed = args
        .iter()
        .any(|arg| arg.trim_start_matches('-').starts_with("detailed-exitcode"));
    ToolRunConfig {
        expected_exit_codes: if detailed { &[2] } else { &[] },
        ..CONFIG
    }
}

/// No-op: NEVER inject `-json` for terraform.
///
/// # Safety invariant
/// Injecting `-json` to `terraform plan` or `terraform apply` bypasses interactive
/// safety prompts. This function MUST remain a no-op for all terraform subcommands.
pub(crate) fn prepare_args(_args: &mut Vec<String>) {
    // Intentionally empty: NEVER inject -json for terraform.
}

/// The view of a `plan` or an `apply`, or the raw text if no line can go.
fn parse_impl(output: &CommandOutput) -> ParseResult<String> {
    match view(&output.stdout) {
        Some(view) => ParseResult::Full(view),
        None => ParseResult::Passthrough(output.stdout.clone()),
    }
}

fn view(text: &str) -> Option<String> {
    let mut in_legend = false;
    let mut in_outputs = false;
    let is_noise = |line: &str| {
        // An output value can be a text of several lines that are not indented.
        in_outputs |= line.starts_with("Outputs:") || line.starts_with("Changes to Outputs:");
        if in_outputs {
            return false;
        }
        if line == LEGEND_SENTENCE[1] {
            in_legend = true;
            return true;
        }
        in_legend &= LEGEND_SYMBOLS.contains(&line);
        in_legend || line == LEGEND_SENTENCE[0] || RE_PROGRESS.is_match(line)
    };
    without_known_lines("terraform", "progress and legend lines", text, is_noise)
        .map(|(marker, kept)| format!("{marker}\n{kept}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::{load_fixture, make_output};

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_text_with_no_known_line_is_raw() {
        for fixture in [
            "terraform_plan_text.txt",
            "terraform_plan_no_changes.txt",
        ] {
            let text = load_fixture("infra", fixture);

            let result = parse_impl(&make_output(&text));

            assert!(
                matches!(&result, ParseResult::Passthrough(raw) if *raw == text),
                "{fixture}: {result:?}"
            );
        }
    }

    #[test]
    fn only_a_whole_progress_line_goes() {
        let gone = [
            "aws_instance.web: Refreshing state... [id=i-1]",
            "module.a[0].module.b[\"x y\"].data.aws_ami.base: Reading...",
            "aws_instance.web[1]: Still destroying... [id=i-1, 1m0s elapsed]",
        ];
        let stay = [
            "  aws_instance.web: Reading...",
            "aws_instance.web: Reading... failed",
            "aws_instance.web (local-exec): Reading...",
            "aws_instance.web: Creating...",
            "aws_instance.web: Creation complete after 1s [id=i-1]",
            "data.aws_ami.base: Read complete after 1s [id=ami-1]",
        ];

        for line in gone {
            assert!(RE_PROGRESS.is_match(line), "{line}");
        }
        for line in stay {
            assert!(!RE_PROGRESS.is_match(line), "{line}");
        }
    }

    #[test]
    fn the_subcommand_follows_the_global_flags() {
        assert_eq!(subcommand(&strings(&["-chdir=infra", "plan"])), "plan");
        assert_eq!(subcommand(&strings(&["-version"])), "");
    }

    #[test]
    fn exit_code_2_is_expected_only_with_detailed_exitcode() {
        let detailed = plan_config(&strings(&["plan", "-detailed-exitcode"]));
        let plain = plan_config(&strings(&["plan"]));

        assert_eq!(detailed.expected_exit_codes, &[2]);
        assert!(plain.expected_exit_codes.is_empty());
    }

    /// Safety invariant: verify no -json flag appears in args after prepare_args.
    #[test]
    fn test_prepare_args_never_injects_json_flag() {
        for subcmd in &["plan", "apply", "destroy"] {
            let mut args = strings(&[subcmd, "-var-file=prod.tfvars"]);
            let original = args.clone();
            prepare_args(&mut args);
            assert_eq!(
                args, original,
                "prepare_args must never inject -json for terraform {subcmd}"
            );
        }
    }
}
