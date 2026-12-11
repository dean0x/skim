//! The `skim graph` command.

mod args;
mod build;
mod complete;
mod read;
mod render;
mod seeds;
mod walk;

use std::time::{Duration, Instant};

use super::execution::{
    StdoutStatus, pipe_closed_exit, write_generated_stdout, write_line_to_stderr,
    write_line_to_stdout,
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
        Ok(args::Action::Callers(flags)) => run_query(Query::Callers(&flags)),
        Ok(args::Action::Impact(flags)) => run_query(Query::Impact(&flags, flags.target)),
        Ok(args::Action::Path(flags)) => run_query(Query::Path(&flags)),
        Err(error) => fail(error.message(), wants_json(argv)),
    })
}

enum Query<'a, I> {
    Callers(&'a args::CallerFlags<'a>),
    Impact(&'a args::ImpactFlags<'a>, I),
    Path(&'a args::PathFlags<'a>),
}

struct Impact<'a> {
    seeds: seeds::SeedSet,
    scope: ImpactScope<'a>,
}

enum ImpactScope<'a> {
    Name(&'a str),
    Path {
        path: &'a std::path::Path,
        file: build::TargetFile,
        loss: seeds::SeedLoss,
    },
}

impl<'a> Impact<'a> {
    fn resolve(
        target: args::Target<'a>,
        source: &'a read::GraphSource,
    ) -> Result<Self, UsageError> {
        match target {
            args::Target::Name(name) => Ok(Self {
                seeds: seeds::SeedSet::from_query(name)?,
                scope: ImpactScope::Name(name),
            }),
            args::Target::Path(arg) => {
                Self::resolve_path(arg, source).map_err(|miss| miss.usage_error(arg))
            }
        }
    }

    fn resolve_path(arg: &str, source: &'a read::GraphSource) -> Result<Self, read::TargetMiss> {
        use read::TargetMiss;
        let index = source.target(arg)?;
        let path = source.path(index).ok_or(TargetMiss::NotInUniverse)?;
        let family = rskim_core::Language::from_path(path)
            .and_then(build::Family::of)
            .ok_or(TargetMiss::NotCode)?;
        let scan = seeds::seeds(source, index)?;
        let file = build::TargetFile {
            index,
            stamp: scan.stamp,
            family,
        };
        let (seeds, loss) = scan.select();
        Ok(Self {
            seeds,
            scope: ImpactScope::Path { path, file, loss },
        })
    }

    fn extract(&self) -> build::Extract<'_> {
        let mode = match self.scope {
            ImpactScope::Name(_) => build::ImpactMode::Name,
            ImpactScope::Path { file, .. } => build::ImpactMode::Path(file),
        };
        build::Extract::CallsAndUses(build::UseQuery {
            seeds: &self.seeds,
            mode,
        })
    }
}

fn run_query(query: Query<'_, args::Target<'_>>) -> ExitCode {
    let (root, json) = match &query {
        Query::Callers(flags) => (flags.root, flags.json),
        Query::Impact(flags, _) => (flags.root, flags.json),
        Query::Path(flags) => (flags.root, flags.json),
    };
    execute(query, root).unwrap_or_else(|error| fail(error.message(), json))
}

fn execute(
    query: Query<'_, args::Target<'_>>,
    root: Option<&std::path::Path>,
) -> Result<ExitCode, UsageError> {
    let start = Instant::now();
    let available = std::thread::available_parallelism().map_or(1, usize::from);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(pool_threads(available))
        .build()
        .map_err(|error| UsageError::new(format!("cannot start the scan pool: {error}")))?;
    let timer = debug_times();
    let source = read::GraphSource::open(root, &pool)?;
    debug_stage("root and universe", timer.map(|start| start.elapsed()));
    let query = match query {
        Query::Callers(flags) => Query::Callers(flags),
        Query::Impact(flags, target) => Query::Impact(flags, Impact::resolve(target, &source)?),
        Query::Path(flags) => Query::Path(flags),
    };
    let paths = source.paths();
    let extract = match &query {
        Query::Callers(flags) => build::Extract::Calls(build::QueryNames::callers(flags.name)),
        Query::Impact(_, impact) => impact.extract(),
        Query::Path(flags) => build::Extract::Calls(build::QueryNames::path(flags.from, flags.to)),
    };
    let graph = build::build(
        &paths,
        &|i| source.read(i),
        extract,
        build::Limits::default(),
        &pool,
    );
    let code_left_out = graph
        .left_out
        .iter()
        .map(|(_, n)| n as usize)
        .sum::<usize>();
    debug_line(|| {
        format!(
            "candidates={} not_code={} code_left_out={} listing_left_out={} admitted={} parsed={} parsed_bytes={} syntax_error={} unparsed={} unparsed_by_reason={:?} edges={} long_names={} long_import_names={} long_holder_keys={} definitions={} bytes_read_1={} bytes_read_2={} peak_records={} max_calls={} use_rows_extracted_max_file={} use_rows_extracted_total={} use_rows_retained={}",
            source.candidates,
            source.not_code,
            code_left_out,
            source.left_out.iter().map(|(_, n)| n).sum::<u64>(),
            graph.admitted,
            graph.files.len(),
            graph.parsed_bytes,
            graph.syntax_errors.len(),
            graph.unparsed.len(),
            graph.unparsed_by_reason(),
            graph.edge_count,
            graph.long_names,
            graph.long_import_names,
            graph.long_holders.len(),
            graph.definitions,
            graph.bytes_read_1,
            graph.bytes_read_2,
            graph.peak_records,
            graph.max_calls,
            graph.use_rows_extracted_max_file,
            graph.use_rows_extracted_total,
            graph.use_rows_retained,
        )
    });
    let timer = debug_times();
    let limits = walk::Limits::default();
    let (walk, view, seed_loss) = match query {
        Query::Callers(flags) => (
            walk::callers(&graph, flags.name, flags.depth, limits)?,
            render::View::Callers(flags),
            None,
        ),
        Query::Impact(flags, impact) => {
            let (target, loss) = match impact.scope {
                ImpactScope::Name(name) => (render::ImpactTarget::Name(name), None),
                ImpactScope::Path { path, file, loss } => (
                    render::ImpactTarget::Path {
                        path,
                        seed_bytes: file.stamp.len,
                    },
                    Some(loss),
                ),
            };
            (
                walk::impact(&graph, impact.seeds, flags.depth, limits),
                render::View::Impact(flags, target),
                loss,
            )
        }
        Query::Path(flags) => {
            let result = walk::path(&graph, &paths, flags.from, flags.to, limits)?;
            (result.walk, render::View::Path(flags, result.chain), None)
        }
    };
    debug_stage("walk", timer.map(|start| start.elapsed()));
    let timer = debug_times();
    let check = complete::check(&graph, &walk, complete::Limits::default(), seed_loss, |i| {
        source.read(i)
    })
    .with_accounting(&graph, source.not_code, code_left_out, source.candidates);
    debug_stage("completeness", timer.map(|start| start.elapsed()));
    debug_line(|| {
        format!(
            "complete={} nodes_visited={} edges_walked={} back_edges={} pattern_bytes={} reread_bytes={} read_failed={} now_left_out={} max_candidates_per_file={} class_a={:?}",
            check.complete,
            walk.nodes_visited,
            walk.edges_walked,
            walk.hops.iter().map(|hop| hop.back_edges).sum::<usize>(),
            check.pattern_bytes,
            check.reread_bytes,
            check.read_failed,
            check.now_left_out,
            check.max_candidates_per_file(),
            check.rows,
        )
    });
    let timer = debug_times();
    let report = render::Report::new(
        view,
        &graph,
        walk,
        &check,
        render::Context {
            paths: &paths,
            root_notice: source.notice.as_deref(),
            listing_left_out: source.left_out,
            not_code: source.not_code,
            duration_ms: start.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
        },
    );
    let mut reader = read::UsageRead::new(|index| source.read(index));
    let mut notices = Vec::new();
    let result = write_generated_stdout(|out| {
        notices = report.write(out, &mut reader)?;
        Ok(())
    });
    // Reports stream to stdout. Time render and output together, but count
    // verified usage reads and line lookup only in their own stage.
    let usage = reader.elapsed();
    let render = timer
        .zip(usage)
        .map(|(timer, usage)| timer.elapsed().saturating_sub(usage));
    // Keep notices after the full result when stdout and stderr share a pipe.
    if result.is_ok() {
        for notice in notices {
            let _ = write_line_to_stderr(&format!("skim graph: {notice}"));
        }
    }
    debug_stage("render", render);
    debug_stage("usage read", usage);
    Ok(match result {
        Ok(StdoutStatus::Written) => ExitCode::from(u8::from(!report.found())),
        Ok(StdoutStatus::PipeClosed) => pipe_closed_exit(),
        Err(error) => {
            let _ = write_line_to_stderr(&format!("skim graph: cannot write the result: {error}"));
            ExitCode::from(USAGE_EXIT_CODE)
        }
    })
}

fn debug_stage(stage: &str, elapsed: Option<Duration>) {
    if let Some(elapsed) = elapsed {
        debug_line(|| format!("{stage}: {} us", elapsed.as_micros()));
    }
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

/// Report the input error before any conversion can replace a path byte.
pub(crate) fn reject_non_utf8_graph_argument(argv: &[String], bad: &std::ffi::OsStr) -> ExitCode {
    let path = crate::output::quote_path(std::path::Path::new(bad));
    fail(
        &format!("argument {path} is not UTF-8 text"),
        wants_json(argv),
    )
}

/// Report a graph error. Only a closed stdout pipe changes the usage exit code.
fn fail(message: &str, json: bool) -> ExitCode {
    let message = escape_text(message);
    let _ = write_line_to_stderr(&format!("skim graph: {message}"));
    if json {
        let line = serde_json::json!({ "error": message });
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
