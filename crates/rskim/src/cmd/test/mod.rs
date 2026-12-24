//! Test handler — dispatches to test runner parsers (#46, #47, #48, #49, #118)
//!
//! Routes `skim <runner> [args...]` to the appropriate test parser.
//! Supported runners: `cargo`, `go`, `vitest`, `jest`, `pytest`, `playwright`,
//! `cypress`, `swift`, `dotnet`.

pub(crate) mod cargo;
pub(crate) mod cypress;
pub(crate) mod dotnet;
pub(crate) mod go;
pub(crate) mod playwright;
pub(crate) mod pytest;
mod report_file;
mod shared;
pub(crate) mod swift;
pub(crate) mod vitest;
mod vitest_reporter;

use std::process::ExitCode;

/// Known test runners that the test handler can dispatch to.
pub(crate) const KNOWN_RUNNERS: &[&str] = &[
    "cargo",
    "cypress",
    "dotnet",
    "go",
    "jest",
    "playwright",
    "pytest",
    "swift",
    "vitest",
];

/// Entry point for `skim <runner> [args...]` (test runners).
///
/// If no runner is specified or `--help` / `-h` is passed, prints usage
/// and exits. Otherwise dispatches to the runner-specific handler.
pub(crate) fn run(
    args: &[String],
    analytics: &crate::analytics::AnalyticsConfig,
) -> anyhow::Result<ExitCode> {
    if args.is_empty() || crate::cmd::wants_skim_help(args) {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }

    let (filtered_args, show_stats) = crate::cmd::extract_show_stats(args);

    let Some((runner_name, runner_args)) = filtered_args.split_first() else {
        print_help();
        return Ok(ExitCode::SUCCESS);
    };

    let runner = runner_name.as_str();
    let rec = crate::analytics::RecordingContext {
        enabled: analytics.enabled,
        command_type: crate::analytics::CommandType::Test,
        parse_tier: None,
        session_id: analytics.session_id.as_deref(),
    };

    match runner {
        "cargo" => {
            // UNREACHABLE via production dispatch: since the A1 fix,
            // `dispatch_cargo` routes the "test" and "nextest" arms directly to
            // `cargo::run` with is_nextest threaded from the dispatch arm — never
            // re-derived from args position.  This unreachable guard surfaces any
            // accidental regression where a new call-site bypasses dispatch_cargo.
            // (A2 contract: is_nextest is threaded from the dispatcher, never
            // sniffed from args.)
            unreachable!(
                "cargo runner is dispatched directly via dispatch_cargo → cargo::run \
                 (A1 fix); reaching this arm means a new call-site bypassed dispatch_cargo"
            )
        }
        "cypress" => cypress::run(runner_args, show_stats, rec),
        "dotnet" => dotnet::run(runner_args, show_stats, rec),
        "go" => go::run(runner_args, show_stats, rec),
        "playwright" => playwright::run(runner_args, show_stats, rec),
        "vitest" | "jest" => vitest::run(runner, runner_args, show_stats, rec),
        "pytest" => pytest::run(runner_args, show_stats, rec),
        "swift" => swift::run(runner_args, show_stats, rec),
        _ => {
            let safe_runner = crate::cmd::sanitize_for_display(runner);
            eprintln!(
                "skim: unknown runner '{safe_runner}'\n\
                 Available runners: {}\n\
                 Run 'skim <runner> --help' for usage information",
                KNOWN_RUNNERS.join(", ")
            );
            Ok(ExitCode::FAILURE)
        }
    }
}

fn print_help() {
    println!("skim <runner> [args...]");
    println!();
    println!("  Run tests through a runner and parse the output.");
    println!();
    println!("Available runners:");
    for runner in KNOWN_RUNNERS {
        println!("  skim {runner}");
    }
    println!();
    println!("Examples:");
    println!("  skim cargo test                Run cargo test");
    println!("  skim go test ./...             Run all Go tests");
    println!("  skim vitest                    Run vitest");
    println!("  skim pytest                    Run pytest");
    println!("  cargo test 2>&1 | skim cargo test  Pipe cargo output");
}
