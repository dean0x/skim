//! The `skim graph` command.

mod args;
mod build;
mod complete;
mod read;
mod walk;

use std::time::Instant;

use super::execution::{
    StdoutStatus, pipe_closed_exit, write_line_to_stderr, write_line_to_stdout,
};
use super::search::args::{USAGE_EXIT_CODE, UsageError, wants_json};
use super::search::scan::pool_threads;
use crate::ExitCode;
use crate::analytics::AnalyticsConfig;
use crate::debug::is_debug_enabled;
use crate::output::escape_text;

/// Run graph without an external program or an analytics row.
pub(super) fn run(argv: &[String], _analytics: &AnalyticsConfig) -> anyhow::Result<ExitCode> {
    Ok(match args::parse_flags(argv) {
        Ok(args::Action::Help) => print_help(),
        Ok(args::Action::Callers(flags)) => run_callers(&flags),
        Err(error) => fail(error.message(), wants_json(argv)),
    })
}

fn run_callers(flags: &args::CallerFlags<'_>) -> ExitCode {
    match build_callers(flags) {
        Ok(notice) => {
            fail_with_notice("callers is not available in this build", flags.json, notice)
        }
        Err(error) => fail(error.message(), flags.json),
    }
}

fn build_callers(flags: &args::CallerFlags<'_>) -> Result<Option<String>, UsageError> {
    let available = std::thread::available_parallelism().map_or(1, usize::from);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(pool_threads(available))
        .build()
        .map_err(|error| UsageError::new(format!("cannot start the scan pool: {error}")))?;
    let timer = debug_times();
    let source = read::GraphSource::open(flags.root, &pool)?;
    if let Some(notice) = &source.notice {
        let _ = write_line_to_stderr(&format!("skim graph: {}", escape_text(notice)));
    }
    if let Some(timer) = timer {
        debug_line(|| format!("root and universe: {} us", timer.elapsed().as_micros()));
    }
    let graph = build::build(
        &source.paths(),
        &|i| source.read(i),
        flags.name,
        build::Limits::default(),
        &pool,
    );
    let code_left_out = graph
        .left_out
        .iter()
        .map(|(_, n)| n as usize)
        .sum::<usize>();
    debug_assert_eq!(
        source.not_code + code_left_out + graph.admitted,
        source.candidates
    );
    debug_line(|| {
        format!(
            "candidates={} not_code={} code_left_out={} listing_left_out={} admitted={} parsed={} parsed_bytes={} syntax_error={} unparsed={} edges={} long_names={} long_import_names={} long_holder_keys={} definitions={} bytes_read_1={} bytes_read_2={} peak_records={} max_calls={}",
            source.candidates,
            source.not_code,
            code_left_out,
            source.left_out.iter().map(|(_, n)| n).sum::<u64>(),
            graph.admitted,
            graph.files.len(),
            graph.parsed_bytes,
            graph.syntax_errors.len(),
            graph.unparsed.len(),
            graph.edge_count,
            graph.long_names,
            graph.long_import_names,
            graph.long_holders.len(),
            graph.definitions,
            graph.bytes_read_1,
            graph.bytes_read_2,
            graph.peak_records,
            graph.max_calls,
        )
    });
    let walk = walk::callers(&graph, flags.name, flags.depth, walk::Limits::default());
    let check = complete::check(&graph, &walk, complete::Limits::default(), |i| {
        source.read(i)
    });
    if let Some(notice) = check.notice() {
        let _ = write_line_to_stderr(&format!("skim graph: {notice}"));
    }
    debug_line(|| {
        format!(
            "complete={} nodes_visited={} edges_walked={} back_edges={} pattern_bytes={} reread_bytes={} read_failed={} now_left_out={} class_a={:?}",
            check.complete,
            walk.nodes_visited,
            walk.edges_walked,
            walk.hops.iter().map(|hop| hop.back_edges).sum::<usize>(),
            check.pattern_bytes,
            check.reread_bytes,
            check.read_failed,
            check.now_left_out,
            check.rows,
        )
    });
    Ok(source.notice)
}

fn debug_times() -> Option<Instant> {
    is_debug_enabled().then(Instant::now)
}

fn debug_line(message: impl FnOnce() -> String) {
    if is_debug_enabled() {
        let _ = write_line_to_stderr(&format!("skim graph [debug]: {}", message()));
    }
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
    fail_with_notice(message, json, None)
}

fn fail_with_notice(message: &str, json: bool, notice: Option<String>) -> ExitCode {
    let message = escape_text(message);
    let _ = write_line_to_stderr(&format!("skim graph: {message}"));
    if json {
        let mut line = serde_json::json!({ "error": message });
        if let Some(notice) = notice {
            line["notices"] = serde_json::json!([notice]);
        }
        if write_line_to_stdout(&line.to_string())
            .is_ok_and(|status| status == StdoutStatus::PipeClosed)
        {
            return pipe_closed_exit();
        }
    }
    ExitCode::from(USAGE_EXIT_CODE)
}

#[cfg(test)]
mod contract_tests;
