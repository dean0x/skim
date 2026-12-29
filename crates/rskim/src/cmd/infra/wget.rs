//! wget handler.
//!
//! wget writes its log on stderr, and with `-O-` the body on stdout. The body is
//! raw. From the log of a run that passed, only whole progress lines of the dot
//! form go, behind a line that counts them. Each other line stays.

use std::sync::LazyLock;

use regex::Regex;

use crate::output::ParseResult;
use crate::runner::CommandOutput;

use super::without_known_lines;
use crate::analytics::CommandType;
use crate::cmd::ToolRunConfig;
use crate::cmd::execution::{run_tool_filtered, write_line_to_stderr};

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "wget",
    env_overrides: &[],
    install_hint: "Install wget via your package manager",
    family: "infra",
    // A body is content: its escape sequences stay.
    skip_ansi_strip: true,
    command_type: CommandType::Infra,
    expected_exit_codes: &[],
    forward_stderr: false,
    skip_net_savings_guard: false,
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

/// A whole line of the dot progress: the size, the dots, then the share, the
/// rate and the time.
static RE_DOT_PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^ *\d+[KMG] [ .,+]*\.[ .,+]*",
        r"(?:\d{1,3}%)? *\d+(?:\.\d+)?[KMG]?",
        r"(?:[= ](?:\d+(?:\.\d+)?[dhms] ?)+)?$",
    ))
    .unwrap()
});

/// Run `skim wget [args...]`.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    run_tool_filtered(CONFIG, args, ctx, drop_progress, parse_impl)
}

/// The body on stdout is raw.
fn parse_impl(output: &CommandOutput) -> ParseResult<String> {
    ParseResult::Passthrough(output.stdout.clone())
}

/// Take the progress lines out of the log of a run that passed.
fn drop_progress(output: CommandOutput) -> CommandOutput {
    if output.exit_code != Some(0) {
        return output;
    }
    match shorter_log(&output.stderr) {
        Some((marker, kept)) => {
            // A closed stderr is no reason to fail the command.
            let _ = write_line_to_stderr(&marker);
            CommandOutput {
                stderr: kept,
                ..output
            }
        }
        None => output,
    }
}

/// The marker and the log without its progress lines, if both together are
/// shorter than the log.
fn shorter_log(log: &str) -> Option<(String, String)> {
    without_known_lines("wget", "progress lines", log, |line| {
        RE_DOT_PROGRESS.is_match(line)
    })
    .filter(|(marker, kept)| marker.len() + 1 + kept.len() < log.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::load_fixture;

    #[test]
    fn only_a_whole_dot_line_is_progress() {
        let progress = [
            "     0K .......... .......... .......... .......... ..........  4% 1.23M 2s",
            "    50K .......... .......... ...                              100% 5.61M=0.9s",
            "  1024K .......... ..........                                    12.3K=1m4s",
            "   100K ,,,,,,,,,, ..........                                 60% 812K 3h 2m",
        ];
        let not_progress = [
            "     0K",
            "     0K .......... 4% 1.23M 2s, then a word",
            "file.bin            100%[===================>]   5.00M  1.23MB/s    in 4.1s",
            "Resolving files.example.test... 192.0.2.1",
            "2026-01-01 10:00:01 (1.2 MB/s) - 'a.bin' saved [307200/307200]",
        ];

        for line in progress {
            assert!(RE_DOT_PROGRESS.is_match(line), "{line}");
        }
        for line in not_progress {
            assert!(!RE_DOT_PROGRESS.is_match(line), "{line}");
        }
    }

    #[test]
    fn a_log_that_would_grow_stays() {
        assert_eq!(shorter_log("     0K .. 100% 1M=0s\n"), None);
        assert_eq!(
            shorter_log(&load_fixture("infra", "wget_download.txt")),
            None
        );
    }
}
