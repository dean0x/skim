//! Measure gaps from the tool results in agent sessions.

use std::process::ExitCode;

use super::execution::{
    StdoutStatus, pipe_closed_exit, write_bytes_to_stdout, write_line_to_stderr,
    write_line_to_stdout,
};
use super::{ux::with_spinner, wants_skim_help};
use analysis::{Analysis, PassPanicked};
use args::{Detail, DiscoverArgs};

mod analysis;
mod args;
mod measure;
mod report;

pub(super) use args::command;

pub(crate) fn run(
    args: &[String],
    _analytics: &crate::analytics::AnalyticsConfig,
) -> anyhow::Result<ExitCode> {
    if wants_skim_help(args) {
        return Ok(stdout_exit(write_line_to_stdout(&args::help_text())?));
    }

    let args = args::parse_args(args)?;
    let analysis = with_spinner(args.json_output, "Scanning agent sessions...", || {
        analysis::analyze(
            args.agent_filter,
            &args.filter,
            args.detail == Some(Detail::Files),
            args.debug_paths,
        )
    });
    finish(analysis, &args)
}

fn internal_error() -> ExitCode {
    let _ = write_line_to_stderr("skim discover: internal error in the analysis pass");
    ExitCode::FAILURE
}

fn finish(
    analysis: Result<Analysis, PassPanicked>,
    args: &DiscoverArgs,
) -> anyhow::Result<ExitCode> {
    let Ok(analysis) = analysis else {
        return Ok(internal_error());
    };
    let home = (args.debug_paths || args.detail == Some(Detail::Files))
        .then(dirs::home_dir)
        .flatten();
    let Ok(Ok(output)) = analysis::guard_pass(|| report::render(&analysis, args, home.as_deref()))
    else {
        return Ok(internal_error());
    };
    if args.debug_paths {
        report::write_debug_paths(&analysis, home.as_deref());
    }
    Ok(stdout_exit(write_bytes_to_stdout(&output)?))
}

fn stdout_exit(status: StdoutStatus) -> ExitCode {
    match status {
        StdoutStatus::Written => ExitCode::SUCCESS,
        StdoutStatus::PipeClosed => pipe_closed_exit(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{self, Command};

    #[test]
    fn panic_outside_the_guard_prints_the_fixed_line_in_a_child_process() {
        const ENV: &str = "SKIM_TEST_DISCOVER_PANIC";
        const PAYLOAD: &str = "test-only panic payload";
        fn fail() -> Analysis {
            panic!("{PAYLOAD}");
        }
        match std::env::var(ENV).as_deref() {
            Ok("control") => {
                fail();
            }
            Ok("guard") => {
                let status = finish(analysis::guard_pass(fail), &DiscoverArgs::default()).unwrap();
                process::exit(i32::from(status == ExitCode::FAILURE));
            }
            #[cfg(debug_assertions)]
            Ok("render") => {
                use analysis::Totals;
                use measure::CommandStatus;

                // Force a checked overflow when the report sums rows of one command.
                let mut analysis = Analysis::default();
                for status in [CommandStatus::Unhandled, CommandStatus::Rewritable] {
                    analysis.commands.insert(
                        ("sample".into(), status),
                        Totals {
                            calls: usize::MAX,
                            ..Totals::default()
                        },
                    );
                }
                let args = DiscoverArgs {
                    json_output: true,
                    ..DiscoverArgs::default()
                };
                let status = finish(Ok(analysis), &args).unwrap();
                process::exit(i32::from(status == ExitCode::FAILURE));
            }
            _ => {}
        }
        let bin = std::env::current_exe().unwrap();
        let run = |mode| {
            Command::new(&bin).args([
                "--exact",
                "cmd::discover::tests::panic_outside_the_guard_prints_the_fixed_line_in_a_child_process",
                "--nocapture",
            ]).env(ENV, mode).output().unwrap()
        };
        let control = run("control");
        assert!(!control.status.success());
        assert!(String::from_utf8_lossy(&control.stderr).contains(PAYLOAD));
        let assert_quiet_failure = |mode| {
            let guarded = run(mode);
            assert_eq!(guarded.status.code(), Some(1), "{mode}");
            assert_eq!(
                guarded.stderr, b"skim discover: internal error in the analysis pass\n",
                "{mode}"
            );
        };
        assert_quiet_failure("guard");
        #[cfg(debug_assertions)]
        assert_quiet_failure("render");
    }
}
