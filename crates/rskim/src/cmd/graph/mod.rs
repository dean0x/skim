//! The `skim graph` command.

mod args;

use std::process::ExitCode;

use super::execution::{
    StdoutStatus, pipe_closed_exit, write_line_to_stderr, write_line_to_stdout,
};
use super::search::args::{USAGE_EXIT_CODE, wants_json};
use crate::analytics::AnalyticsConfig;
use crate::output::escape_text;

/// Run graph without an external program or an analytics row.
pub(super) fn run(argv: &[String], _analytics: &AnalyticsConfig) -> anyhow::Result<ExitCode> {
    Ok(match args::parse_flags(argv) {
        Ok(args::Action::Help) => print_help(),
        Ok(args::Action::Callers(flags)) => {
            fail("callers is not available in this build", flags.json)
        }
        Err(error) => fail(error.message(), wants_json(argv)),
    })
}

fn print_help() -> ExitCode {
    match write_line_to_stdout(&args::help_text()) {
        Ok(StdoutStatus::Written) => ExitCode::SUCCESS,
        Ok(StdoutStatus::PipeClosed) => pipe_closed_exit(),
        Err(error) => fail(&format!("cannot write the help text: {error}"), false),
    }
}

/// Report a graph error. Only a closed stdout pipe changes the usage exit code.
fn fail(message: &str, json: bool) -> ExitCode {
    let message = escape_text(message);
    let _ = write_line_to_stderr(&format!("skim graph: {message}"));
    if json
        && write_line_to_stdout(&serde_json::json!({ "error": message }).to_string())
            .is_ok_and(|status| status == StdoutStatus::PipeClosed)
    {
        return pipe_closed_exit();
    }
    ExitCode::from(USAGE_EXIT_CODE)
}
