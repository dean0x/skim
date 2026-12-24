//! Build output compression (#51)
//!
//! Handles build tool output for cargo, clippy, make, and tsc using three-tier
//! parse degradation. Called via flat dispatch (`skim tsc`) or multi-category
//! dispatch (`skim cargo build`, `skim cargo clippy`). Supports both direct
//! invocation and piped stdin.

pub(crate) mod cargo;
pub(crate) mod gradle;
pub(crate) mod make;
pub(crate) mod maven;
pub(crate) mod tsc;

use std::borrow::Cow;
use std::process::ExitCode;

use crate::cmd::OutputFormat;
use crate::cmd::execution::{
    ExitSource, SavingsDecision, StdoutStatus, emit_raw_passthrough_split,
    emit_signal_notice_if_due, exit_code_from_status, hidden_warnings_notice, pipe_closed_exit,
    raw_unless_failure_is_shown, savings_decision, write_line_to_stdout, write_to_stderr,
};
use crate::output::ParseResult;
use crate::output::canonical::BuildResult;
use crate::runner::{CommandOutput, CommandRunner, Launch};

// ============================================================================
// Public dispatch
// ============================================================================

/// Dispatch build tool handlers.
///
/// Called by flat dispatch (`skim tsc`) or multi-category dispatch
/// (`skim cargo build`, `skim cargo clippy`). The `args` slice has the
/// tool name prepended by the caller.
pub(crate) fn run(
    args: &[String],
    analytics: &crate::analytics::AnalyticsConfig,
) -> anyhow::Result<ExitCode> {
    // Handle --help / -h
    if crate::cmd::wants_skim_help(args) {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }

    let (filtered_args, show_stats) = crate::cmd::extract_show_stats(args);

    let (sub, remaining) = match filtered_args.split_first() {
        Some((first, rest)) => (Some(first.as_str()), rest),
        None => (None, [].as_slice()),
    };

    let rec = crate::analytics::RecordingContext {
        enabled: analytics.enabled,
        command_type: crate::analytics::CommandType::Build,
        parse_tier: None,
        session_id: analytics.session_id.as_deref(),
    };
    match sub {
        Some("build") => cargo::run(remaining, show_stats, rec),
        Some("check") => cargo::run_check(remaining, show_stats, rec),
        Some("fmt") => cargo::run_fmt(remaining, show_stats, rec),
        Some("clippy") => cargo::run_clippy(remaining, show_stats, rec),
        Some(program @ ("gradle" | "gradlew")) => gradle::run(program, remaining, show_stats, rec),
        Some("make") => make::run(remaining, show_stats, rec),
        Some(program @ ("mvn" | "mvnw" | "maven")) => {
            maven::run(program, remaining, show_stats, rec)
        }
        Some("tsc") => tsc::run(remaining, show_stats, rec),
        Some(unknown) => {
            // Defensive branch: flat dispatch always prepends a known tool name
            // before calling this function, so this arm is only reachable via
            // internal routing bugs.
            let safe_unknown = crate::cmd::sanitize_for_display(unknown);
            eprintln!(
                "skim: unknown subcommand '{safe_unknown}'\n\
                 Supported tools: cargo (subcommands: build, check, fmt, clippy), gradle, gradlew, make, mvn, mvnw, tsc"
            );
            Ok(ExitCode::FAILURE)
        }
        None => {
            eprintln!(
                "skim: missing build tool\n\n\
                 Usage: skim cargo build [args...]\n\
                 Usage: skim cargo check [args...]\n\
                 Usage: skim cargo fmt [args...]\n\
                 Usage: skim gradle [args...]\n\
                 Usage: skim make [args...]\n\
                 Usage: skim mvn [args...]\n\
                 Usage: skim tsc [args...]\n\n\
                 Supported tools: cargo (subcommands: build, check, fmt, clippy), gradle, gradlew, make, mvn, mvnw, tsc"
            );
            Ok(ExitCode::FAILURE)
        }
    }
}

fn print_help() {
    println!(
        "skim {{cargo build|cargo check|cargo fmt|cargo clippy|gradle|make|mvn|tsc}} [args...]"
    );
    println!();
    println!("  Run build tools and compress output for AI context windows.");
    println!();
    println!("Available tools:");
    println!("  cargo            Run cargo with output compression");
    println!("    build          Run cargo build");
    println!("    check          Run cargo check");
    println!("    fmt            Run cargo fmt");
    println!("    clippy         Run cargo clippy");
    println!("  gradle           Run Gradle with output compression (also: gradlew)");
    println!("  make             Run GNU make with output compression");
    println!("  mvn              Run Maven with output compression (also: mvnw)");
    println!("  tsc              Run TypeScript compiler with output compression");
    println!();
    println!("Flags:");
    println!("  --show-stats    Show token statistics");
    println!();
    println!("Examples:");
    println!("  skim cargo build");
    println!("  skim cargo build --release");
    println!("  skim cargo check");
    println!("  skim cargo fmt");
    println!("  skim cargo clippy -- -W clippy::pedantic");
    println!("  skim gradle build");
    println!("  skim make");
    println!("  skim make -j4 all");
    println!("  skim mvn compile");
    println!("  skim tsc --noEmit");
}

// Shared helpers (user_has_flag, inject_flag_before_separator) are in crate::cmd

// ============================================================================
// Disclosure policy
// ============================================================================

/// Number of diagnostics the parser summarised, for the ADR-011 class-1
/// disclosure in [`run_parsed_command`]'s `Keep` arm.
///
/// Read from the parsed result rather than from the rendered text, so the count
/// is the parser's OWN and not a re-scan of its output — a re-scan would count
/// whatever the renderer happened to keep, which is the number the marker must
/// not report.
///
/// Both passthrough tiers report `0`, and that is a correctness requirement
/// rather than a default: they carry no parser verdict, the child's own bytes
/// reach the reader with every snippet, `help:` line and explain hint intact, so
/// a disclosure there would describe a loss that did not happen. The `Keep` arm
/// additionally gates on `> 0` — a build with nothing to report drops no
/// diagnostic bodies, so its summary line IS the whole truth.
#[must_use]
fn summarised_diagnostics(result: &ParseResult<BuildResult>) -> usize {
    match result {
        // An entry with the whole text of the tool lost nothing.
        ParseResult::Full(r) | ParseResult::Degraded(r, _) => {
            r.errors.saturating_sub(r.errors_in_full) + r.warnings
        }
        ParseResult::Passthrough(_) | ParseResult::RawPassthrough => 0,
    }
}

/// Warnings the parser replaced with a by-lint-code roll-up, or 0.
///
/// The second half of the same ADR-011 class-1 disclosure. Where
/// [`summarised_diagnostics`] sizes what was summarised,
/// this sizes a loss that fires only above `cargo::WARNING_DETAIL_MAX`: the
/// roll-up keeps every warning's COUNT and drops every warning's message text
/// and `file:line`. Naming only the parser's fixed discard set at that volume
/// is the misstatement ADR-011's 2026-09-24 amendment ranks below omission.
///
/// Gated on `warnings_rolled_up` rather than on the count crossing the bound,
/// because the parser's own choice is the fact — the flag is set by
/// [`crate::output::canonical::WarningChannel::RollUp`] together with the
/// strings it describes, so the two cannot disagree. Reading the bound here
/// would re-derive the verdict from a second place and could drift from it.
///
/// Returns `r.warnings` and not `r.warning_messages.len()`: the roll-up's
/// buckets are fewer than the warnings they stand for (51 warnings can be one
/// `dead_code` line), and the marker reports what the reader LOST, not how many
/// lines replaced it.
///
/// Both passthrough tiers report `0` for the same reason they do above: raw
/// carries every warning body, so there is no roll-up to disclose.
#[must_use]
fn rolled_up_warnings(result: &ParseResult<BuildResult>) -> usize {
    match result {
        ParseResult::Full(r) | ParseResult::Degraded(r, _) if r.warnings_rolled_up => r.warnings,
        _ => 0,
    }
}

/// How the output of a build tool is read.
pub(super) struct BuildParser {
    parse: fn(&CommandOutput) -> ParseResult<BuildResult>,
    /// The output of the command that the user typed, made from the output of the
    /// command that skim ran. `None` if skim added no format to the command.
    plain: Option<fn(&CommandOutput) -> CommandOutput>,
}

impl BuildParser {
    /// A parser for a command that runs as the user typed it.
    fn of(parse: fn(&CommandOutput) -> ParseResult<BuildResult>) -> Self {
        Self { parse, plain: None }
    }
}

/// Execute an external command, parse its output, and emit the result.
///
/// Three-tier degradation:
/// - `Full`: clean JSON/regex parse succeeded
/// - `Degraded`: partial parse with warnings
/// - `Passthrough`: raw output returned as-is
///
/// # Design note: divergence from [`super::run_parsed_command_with_mode`]
///
/// This function intentionally uses `bail!` on spawn failure rather than
/// returning `Ok(None)` as `execution::obtain_output` does. The difference is
/// semantic: build commands have no stdin-passthrough path, so a missing
/// executable is always a hard error rather than a soft "try stdin instead"
/// fallback. The two patterns are not consolidatable without changing that
/// behaviour.
///
/// # npx start (`skim tsc --via-npx`)
///
/// The start goes through [`Launch::resolve`], which turns `tsc <args>` into
/// `npx --no-install tsc <args>` when the run asked for it. A refused start
/// (project-local bin gone) returns exit 127 before anything runs. A failed npx
/// (non-zero exit, empty stdout) is forwarded raw before any parser runs.
///
/// # Arguments
///
/// * `program` - The executable name (e.g., "cargo", "tsc")
/// * `args` - Arguments to pass to the program
/// * `env_vars` - Environment variable overrides for the child process
/// * `install_hint` - Hint message shown if the program is not found
/// * `parser` - How to parse the output, and how to get the plain text from it
pub(super) fn run_parsed_command(
    program: &str,
    args: &[String],
    env_vars: &[(&str, &str)],
    install_hint: &str,
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
    parser: BuildParser,
) -> anyhow::Result<ExitCode> {
    let launch = match Launch::resolve(program, args) {
        Ok(launch) => launch,
        Err(gone) => return Ok(gone.report()),
    };
    let runner = CommandRunner::new();

    let output = match runner.run_with_env(&launch.spawn, &launch.argv_refs(), env_vars) {
        Ok(output) => output,
        Err(e) => {
            if crate::runner::is_spawn_error(&e) {
                match launch.install_hint(install_hint) {
                    Some(hint) => anyhow::bail!(
                        "{program}: command not found\n\
                         Hint: {hint}"
                    ),
                    // The line carries its own `error:` prefix. Print it here,
                    // as the lint path does, so that `main` does not add a
                    // second `Error:` in front of it.
                    None => {
                        eprintln!("{}", launch.spawn_error_line());
                        return Ok(ExitCode::FAILURE);
                    }
                }
            }
            return Err(e);
        }
    };

    emit_signal_notice_if_due(true, program, ExitSource::Process(output.exit_code));

    // A failed npx start is npm's text, not the tool's: nothing for a parser to
    // summarise. Forward both streams as they came and pass the exit code on.
    if launch.npx_failed(&output) {
        let (_, status) = emit_raw_passthrough_split(&output.stdout, &output.stderr)?;
        if status == StdoutStatus::PipeClosed {
            return Ok(pipe_closed_exit());
        }
        return Ok(ExitCode::from(exit_code_from_status(output.exit_code)));
    }

    // Strip ANSI escape codes before parsing. Some build tools emit color codes
    // even with NO_COLOR=1, matching the shared run_parsed_command_with_mode pattern.
    let output = CommandOutput {
        stdout: crate::output::strip_ansi(&output.stdout),
        stderr: crate::output::strip_ansi(&output.stderr),
        ..output
    };

    let source = ExitSource::Process(output.exit_code);
    // What the user gets without skim, each stream on its own descriptor.
    let plain = match parser.plain {
        Some(plain) => Cow::Owned(plain(&output)),
        None => Cow::Borrowed(&output),
    };
    let result =
        raw_unless_failure_is_shown((parser.parse)(&output), source.child_failed(), || {
            plain.stdout.clone()
        });

    // Emit markers to stderr (warnings, notices)
    let _ = result.emit_markers(&mut std::io::stderr().lock());

    // Both streams of the plain command: the size to beat, and the raw side of the
    // counts. Only the raw arm below writes them, apart from each other.
    let raw = format!("{}{}", plain.stdout, plain.stderr);

    let body = result.content();
    // The stderr of a failed child always shows, so both sides of the size
    // comparison and the counts hold it.
    let stderr_follows = source.child_failed() && !output.stderr.is_empty();
    let content = if stderr_follows {
        Cow::Owned(format!("{body}\n{}", output.stderr))
    } else {
        Cow::Borrowed(body)
    };

    // The lines that say what the summary does not show (ADR-011 class 1). They are
    // a part of the view, so they count in the size comparison.
    let mut notices = String::new();
    let diagnostics = summarised_diagnostics(&result);
    if diagnostics > 0 {
        let rolled_up = rolled_up_warnings(&result);
        notices.push_str(&crate::output::diagnostics_summary_marker(
            program,
            diagnostics,
            rolled_up,
        ));
        notices.push('\n');
    }
    if !stderr_follows
        && let Some(notice) =
            hidden_warnings_notice(program, OutputFormat::Text, &output.stderr, body)
    {
        notices.push_str(&notice);
        notices.push('\n');
    }

    let tier_name = result.tier_name();
    let keeps_view = tier_name != "passthrough"
        && savings_decision(&raw, &format!("{notices}{content}")) == SavingsDecision::Keep;
    let effective_tier = if keeps_view {
        // Before the summary: an agent harness can join both streams in write order
        // and show only the start of a large output.
        // A closed stderr is no reason to fail the command.
        let _ = write_to_stderr(&notices);
        if (!body.is_empty() && write_line_to_stdout(body)? == StdoutStatus::PipeClosed)
            || (stderr_follows && write_to_stderr(&output.stderr)? == StdoutStatus::PipeClosed)
        {
            return Ok(pipe_closed_exit());
        }
        tier_name
    } else {
        // The text of the tool, and not `content`: a tier-3 parser joins the two
        // streams, and `cargo fmt` trims them.
        let (tier, status) = emit_raw_passthrough_split(&plain.stdout, &plain.stderr)?;
        if status == StdoutStatus::PipeClosed {
            return Ok(pipe_closed_exit());
        }
        tier
    };

    // ========================================================================
    // TWO DELIBERATE, USER-VISIBLE DIVERGENCES FROM THE PRE-SPLIT EMISSION —
    // DO NOT "RESTORE" EITHER OF THEM
    // ========================================================================
    //
    // Both raw arms above hand `output.stdout`/`output.stderr` to
    // `emit_raw_passthrough_split`, which is byte-faithful by construction and
    // therefore differs from what this function used to write, in two ways a
    // reader will notice:
    //
    // (1) DESCRIPTORS. Diagnostics the child wrote to fd 2 now LEAVE on fd 2,
    //     where `combine_output` used to merge them onto fd 1. So
    //     `skim cargo fmt --check > out.txt` captures less than it did, and
    //     `2> err.txt` captures more. The relocation was the defect and the
    //     split is the fix — see `emit_raw_passthrough_split`'s own doc comment
    //     for why concatenating two streams into one descriptor is not a
    //     faithful forward.
    //
    // (2) NO TRAILING NEWLINE, on either arm. `emit_raw_passthrough_split`
    //     passes `ensure_trailing_newline: false` for both streams, so a child
    //     whose output does not end in `\n` is forwarded without one — where the
    //     previous path appended one unconditionally on the already-passthrough
    //     arm and conditionally on the other, and where `combine_output`'s join
    //     newline also no longer lands on fd 1. This is not an oversight and it
    //     is not fixable by adding a `writeln!`: a byte skim invents is a byte
    //     the raw tool did not emit, which is precisely what "forward raw
    //     verbatim" forbids. A later reader who finds the missing final newline
    //     surprising is looking at the contract, not at a bug.
    //
    // Both are observable to anyone piping or redirecting `skim cargo …`, so
    // they belong in the CHANGELOG and in CLAUDE.md — not only here.

    // Report token stats if requested. count_token_pair takes &str so we
    // borrow through the Cow without forcing an allocation.
    //
    // PRICE WHAT WAS EMITTED, NOT WHAT WAS PARSED. On both raw arms the reader
    // received `output.stdout` + `output.stderr` and never `content`, which
    // every tier-3 parser builds by merging the two streams and which
    // `cargo fmt` additionally TRIMS. Charging `content` against the raw
    // baseline there reports a saving no reader received; on the
    // already-passthrough arm that report is newly wrong, because pre-split
    // `content` WAS the emitted body. `effective_tier` is the record of which
    // arm ran, so it is also the correct selector: a raw arm served the child's
    // own bytes, whose honest pair is raw against raw — 0% saved.
    //
    // KNOWN REMAINING DIVERGENCE, recorded rather than left silent: the
    // analytics row below still passes `content` as its compressed body while
    // labelling the row `"passthrough"`, so such a row can persist a saving that
    // was never served. Not fixed here because it changes recorded
    // `token_savings` semantics — a wider blast radius than one `--show-stats`
    // stderr line, and it belongs with the analytics schema rather than with
    // this emission change.
    if show_stats {
        let served: &str = if effective_tier == "passthrough" {
            &raw
        } else {
            &content
        };
        let (orig, comp) = crate::tokens::count_token_pair(&raw, served);
        crate::process::report_token_stats(orig, comp, "");
    }

    // The exit code of the child is the truth, whatever the parser counts.
    //
    // FORWARDING THE CHILD'S CODE OVERLAPS SKIM'S OWN EXIT TABLE, deliberately.
    // `skim make` with no makefile now exits 2 — the code CLAUDE.md's exit-code
    // table reserves for skim's own parse error — and a failed compile through
    // `skim cargo check` exits 101. Forwarding is the point: a wrapper that
    // renumbers its child's status is not transparent, and a caller cannot tell
    // "make found no makefile" from "skim exits 1 for everything". So the
    // documented table is what has to widen, not this line. CLAUDE.md and the
    // CHANGELOG both have to say that the build family forwards the child's code
    // and that 2 is therefore no longer skim-exclusive.
    let code = exit_code_from_status(output.exit_code);

    // Record analytics (fire-and-forget, non-blocking).
    // Use effective_tier (may be "passthrough" if the net-savings guard fired).
    // try_record_command takes ownership, so convert to String here — the
    // single call site where ownership is actually required.
    crate::analytics::try_record_command(
        rec.with_tier(effective_tier),
        raw,
        content.into_owned(),
        super::format_analytics_label("build", program, &args.join(" ")),
        output.duration,
    );

    Ok(ExitCode::from(code))
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------------------------------
    // summarised_diagnostics
    // ------------------------------------------------------------------------

    #[test]
    fn test_summarised_diagnostics_counts_errors_and_warnings() {
        let inner = BuildResult::new(false, 3, 2, None, Vec::new());
        assert_eq!(summarised_diagnostics(&ParseResult::Full(inner)), 5);
        let inner = BuildResult::new(false, 3, 2, None, Vec::new()).with_errors_in_full(2);
        assert_eq!(summarised_diagnostics(&ParseResult::Full(inner)), 3);
    }

    #[test]
    fn test_summarised_diagnostics_is_zero_when_nothing_was_reported() {
        // The `Keep` arm gates the ADR-011 marker on `> 0`: a clean build drops
        // no diagnostic bodies, so a marker there would claim a loss that did
        // not happen.
        let result = ParseResult::Full(BuildResult::new(true, 0, 0, None, Vec::new()));
        assert_eq!(summarised_diagnostics(&result), 0);
    }

    #[test]
    fn test_summarised_diagnostics_is_zero_on_both_passthrough_arms() {
        let body = ParseResult::<BuildResult>::Passthrough("error: boom".into());
        assert_eq!(summarised_diagnostics(&body), 0);
        let raw = ParseResult::<BuildResult>::RawPassthrough;
        assert_eq!(summarised_diagnostics(&raw), 0);
    }
}
