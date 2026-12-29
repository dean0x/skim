//! AWS CLI handler.
//!
//! The view of a JSON answer is the same JSON without its whitespace, so no key,
//! field or `NextToken` goes. Each other output is raw.
//!
//! Skim adds no flag: the typed command and the configuration of the user select
//! the form of the output.

use crate::output::ParseResult;
use crate::runner::CommandOutput;

use super::compact_json;
use crate::analytics::CommandType;
use crate::cmd::{ToolRunConfig, run_tool};

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "aws",
    env_overrides: &[],
    install_hint: "Install AWS CLI: https://aws.amazon.com/cli/",
    family: "infra",
    skip_ansi_strip: true,
    command_type: CommandType::Infra,
    expected_exit_codes: &[],
    forward_stderr: false,
    skip_net_savings_guard: false,
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

/// Run `skim aws [args...]`.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    let compactable = may_compact(args);
    run_tool(
        CONFIG,
        args,
        ctx,
        |_| {},
        move |output| parse_impl(output, compactable),
    )
}

/// Whether the typed command lets skim write its JSON in the compact form.
///
/// `aws s3` can print the bytes of a stored object, and those must not change. A
/// typed `--output` asks for one form, and only `json` is the one that skim
/// knows. A short spelling of the flag counts too.
fn may_compact(args: &[String]) -> bool {
    let typed_form_is_json = args.iter().enumerate().all(|(i, arg)| {
        let (flag, value) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (arg.as_str(), args.get(i + 1).map(String::as_str)),
        };
        let sets_form = flag.len() > "--".len() && "--output".starts_with(flag);
        !sets_form || value == Some("json")
    });
    typed_form_is_json && !args.iter().any(|arg| arg == "s3")
}

fn parse_impl(output: &CommandOutput, compactable: bool) -> ParseResult<String> {
    match compact_json(&output.stdout).filter(|_| compactable) {
        Some(view) => ParseResult::Full(view),
        None => ParseResult::Passthrough(output.stdout.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::{load_fixture, make_output};

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn the_compact_form_has_the_same_value() {
        let text = load_fixture("infra", "aws_ec2_describe.json");

        let ParseResult::Full(view) = parse_impl(&make_output(&text), true) else {
            panic!("a JSON answer must have a view");
        };

        let value = |json: &str| serde_json::from_str::<serde_json::Value>(json).unwrap();
        assert_eq!(value(&view), value(&text));
        assert!(!view.contains('\n'), "{view}");
    }

    #[test]
    fn a_text_that_is_not_one_json_document_is_raw() {
        for text in [
            "An error occurred: Access Denied",
            "{\"a\": 1}\n{\"b\": 2}\n",
            "\"a text value\"\n",
        ] {
            let result = parse_impl(&make_output(text), true);

            assert!(
                matches!(&result, ParseResult::Passthrough(raw) if raw == text),
                "{result:?}"
            );
        }
    }

    #[test]
    fn a_typed_form_or_an_s3_command_stops_the_compact_form() {
        assert!(may_compact(&strings(&["ec2", "describe-instances"])));
        assert!(may_compact(&strings(&["ec2", "list", "--output", "json"])));
        for args in [
            &["ec2", "list", "--output", "text"][..],
            &["ec2", "list", "--output=yaml"],
            &["ec2", "list", "--out", "table"],
            &["--region", "x", "s3", "cp", "s3://b/k", "-"],
        ] {
            assert!(!may_compact(&strings(args)), "{args:?}");
        }
    }
}
