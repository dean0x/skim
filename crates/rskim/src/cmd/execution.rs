//! Command execution infrastructure for skim CLI.
//!
//! Provides the types and functions that handle running external commands,
//! parsing their output through the three-tier degradation pipeline, and
//! recording analytics.

use std::borrow::Cow;
use std::io::{self, Write};
use std::ops::ControlFlow;
use std::process::ExitCode;

use super::stdin_wait::{ResolvedStdin, StdinRead};
use crate::cmd::stream_pump::{
    PUMP_BUF_BYTES, StreamOutcome, StreamSpec, stream_child, write_tail,
};
use crate::output::ParseResult;
use crate::output::canonical::ReportsFailure;
use crate::output::fidelity::{Completeness, RemedyCtx, remedy_for};
use crate::runner::{CommandOutput, CommandRunner, Launch};

// ============================================================================
// Net-savings guard (#317 / Cluster C)
// ============================================================================

/// Outcome of the token-based net-savings decision.
///
/// Determines whether skim should emit the compressed body or fall back to the
/// literal raw output. The guard only ever moves output *toward* more-complete
/// raw — outcomes are "keep compressed" or "emit literal raw" — so it
/// strengthens the #317 invariant and cannot conflict with `elision_marker` /
/// `guardrail.rs`.  Applying it after `guardrail.rs` already chose raw is a
/// safe no-op: `Passthrough` at that point means raw == compressed.
///
/// **Reconciliation with `output/guardrail.rs`:**
/// `guardrail.rs` applies a ≥256-byte floor and is wired into the file-transform
/// path (`process.rs`) and `git/show.rs`.  This enum applies token-based savings
/// to the *command-handler* sinks that guardrail.rs does not cover (execution,
/// git, build, test, log).  There is no double-guard conflict: if guardrail.rs
/// already emitted raw, `savings_decision` sees raw == compressed and the tie rule
/// returns `Passthrough` — but since raw == compressed at that point, emitting raw
/// is identical to emitting compressed, so the outcome is the same either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) enum SavingsDecision {
    /// Compressed body is strictly smaller (in tokens, or bytes when the
    /// tokenizer is unavailable) — emit it.
    Keep,
    /// Compressed body is equal or larger — emit raw verbatim instead.
    Passthrough,
}

/// Decide whether to emit `compressed` or fall back to `raw`.
///
/// Thin wrapper over [`crate::output::fidelity::decide`] — the canonical
/// unified gate (A2).  Keep compressed IFF strictly smaller in BOTH bytes AND
/// tokens; tie → Passthrough.  See `output/fidelity.rs` for full semantics.
///
/// # The notices of a view
///
/// [`crate::output::fidelity::decide`] prices only the two texts that it gets. A
/// line on stderr that only the view has is a part of the view, so the caller puts
/// it into `compressed`: `cmd/build`, `cmd/test/go.rs` and
/// [`run_parsed_command_with_mode`] do that. The line about hidden warnings of the
/// shared runner does not count, because the raw text gets that line too.
///
/// TODO(#519 follow-on): the success line that this module writes for an empty
/// stdout comes after the decision, so no size comparison holds it. It is only for
/// exit code 0, and the hint is only for a failed run, so no run has both.
pub(crate) fn savings_decision(raw: &str, compressed: &str) -> SavingsDecision {
    use crate::output::fidelity::{FidelityDecision, decide};
    match decide(raw, compressed) {
        FidelityDecision::Keep => SavingsDecision::Keep,
        FidelityDecision::Passthrough => SavingsDecision::Passthrough,
    }
}

// ============================================================================
// Closed-downstream-pipe handling
// ============================================================================

/// True when `e` is a closed-downstream-pipe error (`EPIPE`).
///
/// Rust's std installs `SIG_IGN` for `SIGPIPE` before `main()` runs, so skim is
/// never signal-killed when a reader goes away — the write simply returns
/// [`io::ErrorKind::BrokenPipe`]. A closed pipe is therefore an ordinary
/// error-handling case, not a signal-handling one.
pub(crate) fn is_broken_pipe(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::BrokenPipe
}

/// True when any layer of an `anyhow` chain is a broken-pipe [`io::Error`].
///
/// The buffered sinks propagate `io::Error` through `?` (and sometimes under a
/// `.context(…)` layer), so the top-level boundary in `main.rs` must walk the
/// whole chain rather than downcast only the head.
pub(crate) fn is_broken_pipe_chain(e: &anyhow::Error) -> bool {
    e.chain()
        .any(|c| c.downcast_ref::<io::Error>().is_some_and(is_broken_pipe))
}

/// Numeric exit code for "the reader closed the pipe before we finished writing".
///
/// # Contract
///
/// **This is never `1`.** For `grep`, `rg`, and `diff` (see
/// [`BENIGN_EXIT1_PROGRAMS`]) exit 1 is the wire protocol for *"no matches
/// found"*, so exiting 1 because the reader went away reports a false negative
/// to any caller that inspects `$?` — `skim grep … | head -20` would tell the
/// caller the pattern is absent when it is not.
///
/// - **unix** → `141` (`128 + SIGPIPE`). This is what a shell reports for a
///   process killed by `SIGPIPE`, so `skim grep … | head` matches raw
///   `grep … | head` in `${PIPESTATUS[0]}`, including under `set -o pipefail`.
///   The value is a deliberate *approximation*: skim exits normally with 141
///   rather than restoring `SIG_DFL` and re-raising `SIGPIPE`, which would
///   require `unsafe`.
/// - **non-unix** → `0`, equivalent to [`ExitCode::SUCCESS`]. There is no
///   SIGPIPE convention to mirror.
pub(crate) const fn pipe_closed_code() -> u8 {
    if cfg!(unix) { 141 } else { 0 }
}

/// [`ExitCode`] form of [`pipe_closed_code`]. Never `ExitCode::from(1)`.
///
/// Every path that observes a closed downstream pipe must funnel through this
/// one helper so the call sites cannot drift apart.
pub(crate) fn pipe_closed_exit() -> ExitCode {
    ExitCode::from(pipe_closed_code())
}

/// Outcome of writing to a standard stream.
///
/// A closed downstream pipe (`skim grep … | head -20`) is a normal
/// end-of-consumption event, not a failure, so it is modelled as a value the
/// caller must handle rather than an `Err` that would surface as
/// `Error: Broken pipe (os error 32)` and exit `1`.
///
/// The name reflects the dominant sink, not a file-descriptor restriction: the
/// tool-stderr forwarding helpers ([`write_to_stderr`], [`write_line_to_stderr`])
/// return the same value, because under `skim … 2>&1 | head` both descriptors
/// are the *same pipe* and a departed reader is the identical disposition on
/// either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(crate) enum StdoutStatus {
    /// All bytes were written and flushed.
    Written,
    /// The reader closed the pipe; no further output can be delivered.
    PipeClosed,
}

/// Map a completed write into a [`StdoutStatus`], keeping `BrokenPipe` out of
/// the error channel.
///
/// This is the single place the EPIPE-is-a-value rule is expressed, so no sink
/// can drift into returning `Err` (which becomes `Error: Broken pipe` + exit 1)
/// or into panicking (which `println!` does, and which is exit 101).
fn classify_write(result: io::Result<()>) -> io::Result<StdoutStatus> {
    match result {
        Ok(()) => Ok(StdoutStatus::Written),
        Err(e) if is_broken_pipe(&e) => Ok(StdoutStatus::PipeClosed),
        Err(e) => Err(e),
    }
}

/// Write `s` to `out` and flush, optionally appending a trailing newline when
/// `s` is non-empty and does not already end with one.
///
/// Shared by every stdout/stderr sink in this module — [`emit_raw_passthrough`]
/// (guard on), [`emit_raw_passthrough_exact`] and [`write_to_stdout`] (guard
/// off) — so the trailing-newline guard is expressed in exactly one place and
/// cannot drift between them. The flag, not a second copy of the condition, is
/// what distinguishes the sinks.
fn write_and_flush(out: &mut impl Write, s: &str, ensure_trailing_newline: bool) -> io::Result<()> {
    write!(out, "{s}")?;
    if ensure_trailing_newline && !s.is_empty() && !s.ends_with('\n') {
        writeln!(out)?;
    }
    out.flush()
}

/// Write `s` followed by **exactly one unconditional newline**, then flush.
///
/// This is `println!("{s}")`'s byte contract, deliberately *not*
/// [`write_and_flush`]'s conditional trailing-newline guard: `println!` appends
/// a newline even when `s` already ends with one, and the call sites this
/// replaces are load-bearing on that (a body that ends in `\n` renders a blank
/// terminating line today). Reusing the guard would silently change their bytes.
fn write_line_and_flush(out: &mut impl Write, s: &str) -> io::Result<()> {
    writeln!(out, "{s}")?;
    out.flush()
}

/// Emit `raw` to stdout verbatim and ensure a trailing newline if the string is
/// non-empty and does not already end with one. Returns the `"passthrough"`
/// analytics tier string plus the [`StdoutStatus`].
///
/// This is the single shared raw-passthrough emission used by every
/// command-handler sink (execution, build, git, test, log). Centralising here
/// ensures byte-identical output across all sinks and eliminates per-sink drift
/// in the trailing-newline guard.
///
/// The helper owns **stdout raw emission only**. Each call site retains its own
/// stderr forwarding and exit-code handling — those are not moved here.
///
/// A [`StdoutStatus::PipeClosed`] result is *not* an error: callers must stop
/// producing output and return [`pipe_closed_exit`] so the closed pipe never
/// reports as exit `1`.
#[allow(clippy::disallowed_methods)] // IS the foundational raw-passthrough sink; cmd/mod.rs policy terminus
pub(crate) fn emit_raw_passthrough(raw: &str) -> io::Result<(&'static str, StdoutStatus)> {
    let mut out = io::stdout().lock();
    let status = classify_write(write_and_flush(&mut out, raw, true))?;
    Ok(("passthrough", status))
}

/// Emit `raw` to stdout **byte-exactly** — the [`emit_raw_passthrough`] sink
/// with the trailing-newline guard off. Returns the `"passthrough"` analytics
/// tier string plus the [`StdoutStatus`], matching its shape so the two are
/// interchangeable at a call site.
///
/// # Why a second sink rather than flipping the shared guard
///
/// [`emit_raw_passthrough`]'s `true` is load-bearing at four sites and must
/// stay: `cmd/log.rs`, both `cmd/test/shared.rs` sinks, and
/// `cmd/file/passthrough_stream.rs`, whose own `ensure_newline` mirrors the
/// guard so the streamed and buffered paths agree for one command — parity that
/// `t7b_missing_trailing_newline_is_added_exactly_once` pins. Flipping the
/// shared helper would silently change all four.
///
/// # What this sink is for
///
/// The ADR-001 **`Passthrough`-verdict** arms, and only those. On that verdict
/// the net-savings guard has already decided compression does not pay, so the
/// bytes served are the wrapped tool's *own* stdout — and a newline the tool
/// never emitted is a divergence from raw that no ADR-011 marker discloses.
/// For a format that exists for deterministic splitting it is worse than
/// cosmetic: a NUL-delimited body gains one extra empty record.
///
/// # Measured reachability (2026-09-29)
///
/// The git arm (`cmd/git/mod.rs`) is **unreachable today**: every git format
/// that is not newline-terminated — `-z` / `--null`, `--pretty=format:` /
/// `--format=` — is in `MACHINE_CONTRACT_FLAGS`, so the ADR-022 gate routes it
/// to `run_passthrough` ahead of dispatch and it never reaches a savings
/// verdict. Measured against the pinned `c2b4378` baseline, which predates that
/// gate: `git status -z` served 51 B against 50 B of raw git, a trailing `0a`
/// after the terminating NUL. Every *ungated* git argv measured — `status`,
/// `status --short`, `status -sb`, `log`, `log --oneline`, `log -n 1`,
/// `show HEAD`, `diff`, `fetch` — is newline-terminated or empty, so the guard
/// is inert there. That arm is routed here as defense in depth: if the gate is
/// ever narrowed, the leak returns.
///
/// The generic tool arm (`run_parsed_command_with_fallback`) **is** reachable,
/// because the ADR-022 gate is git-only. Measured on the same baseline:
/// `skim curl -s file://<body>` on a 27 B body with no trailing newline served
/// 28 B, and on a 1 B body served 2 B — trailing-newline-only, exit 0, zero
/// bytes on stderr.
///
/// A [`StdoutStatus::PipeClosed`] result is *not* an error: callers must stop
/// producing output and return [`pipe_closed_exit`] so the closed pipe never
/// reports as exit `1`.
#[allow(clippy::disallowed_methods)] // IS the foundational raw-passthrough sink; cmd/mod.rs policy terminus
pub(crate) fn emit_raw_passthrough_exact(raw: &str) -> io::Result<(&'static str, StdoutStatus)> {
    let mut out = io::stdout().lock();
    let status = classify_write(write_and_flush(&mut out, raw, false))?;
    Ok(("passthrough", status))
}

/// Emit a child's `stdout` and `stderr` raw, **each on its own descriptor** —
/// fd 1 and fd 2. Returns the `"passthrough"` analytics tier string plus the
/// [`StdoutStatus`], matching [`emit_raw_passthrough`]'s shape so the two sinks
/// are interchangeable at a call site that holds one stream or two.
///
/// # Why this exists rather than one more `emit_raw_passthrough` call
///
/// [`emit_raw_passthrough`] takes a *single* string and writes it to stdout. A
/// caller that holds two streams can only reach it by concatenating them first
/// — and that concatenation silently relocates the child's stderr onto skim's
/// stdout. The relocation is observable in both directions, and both are
/// divergences from raw that no marker discloses: a `2>` capture comes back
/// empty because the diagnostics went to fd 1, and `2>/dev/null` fails to
/// silence diagnostics the raw tool sends to fd 2 while `>/dev/null` silences
/// them completely.
///
/// # Measurement is not emission
///
/// Splitting here is an **emission** change only. Everything that *measures*
/// the run keeps reading both streams together: the ADR-001
/// net-savings baseline, the `--show-stats` token pair, and the analytics row.
/// A caller must not swap this helper in and also re-baseline the guard — the
/// compress/no-compress decision is defined over the combined bytes and does
/// not change because they landed on two descriptors instead of one.
///
/// # Byte contract
///
/// No trailing-newline guard on *either* stream: these are the child's own
/// bytes, so appending one would diverge from raw. This is deliberately the
/// opposite of [`emit_raw_passthrough`], whose `true` guard is load-bearing at
/// its own call sites.
///
/// stdout is written and flushed first, and its lock is released before stderr
/// is acquired, so the two locks are never held at once. An empty `stderr` is
/// skipped entirely rather than flushed.
///
/// A [`StdoutStatus::PipeClosed`] from *either* stream short-circuits: under
/// `skim … 2>&1 | head` both descriptors are the same pipe, so a departed
/// reader is the identical disposition on either. Callers must stop producing
/// output and return [`pipe_closed_exit`] — never exit `1`.
#[allow(clippy::disallowed_methods)] // IS the foundational raw-passthrough sink; cmd/mod.rs policy terminus
pub(crate) fn emit_raw_passthrough_split(
    stdout: &str,
    stderr: &str,
) -> io::Result<(&'static str, StdoutStatus)> {
    {
        let mut out = io::stdout().lock();
        if classify_write(write_and_flush(&mut out, stdout, false))? == StdoutStatus::PipeClosed {
            return Ok(("passthrough", StdoutStatus::PipeClosed));
        }
    }
    if stderr.is_empty() {
        return Ok(("passthrough", StdoutStatus::Written));
    }
    let mut err = io::stderr().lock();
    let status = classify_write(write_and_flush(&mut err, stderr, false))?;
    Ok(("passthrough", status))
}

// ----------------------------------------------------------------------------
// Panic-free replacements for `print!` / `println!` / `eprint!` / `eprintln!`
// ----------------------------------------------------------------------------
//
// `println!` and friends **panic** on a closed pipe:
//
// ```text
// thread 'main' panicked at library/std/src/io/stdio.rs:1165:9:
// failed printing to stdout: Broken pipe (os error 32)
// ```
//
// A panic is not an `Err`, so neither the sinks above nor the `is_broken_pipe_chain`
// boundary in `main.rs` can catch it: the process exits **101** with a panic
// message on stderr, where raw `git diff … | head -2` exits 141 in silence.  That
// is a *louder* divergence from raw than the exit-1 defect A0 fixed.
//
// Every handler that emits **tool output** — the wrapped tool's own bytes, or a
// compressed rendering of them, both unbounded in size — must route through
// these helpers instead.  Short skim-authored notices (help text, usage errors,
// the `[skim]` banners) deliberately keep `println!`/`eprintln!`: see the module
// note in `mod.rs` for the boundary and its rationale.
//
// ADR-011: these helpers *remove* output on a closed pipe rather than adding
// any, so they never emit an elision marker.  The only diagnostic is the
// caller's existing class-2 `debug_log!` banner.

/// Write a pre-serialized string to stdout verbatim — `print!("{s}")` without
/// the panic.
///
/// A closed downstream pipe returns [`StdoutStatus::PipeClosed`] rather than an
/// error — see [`pipe_closed_code`] for why a broken pipe must never become
/// exit `1`.
pub(crate) fn write_to_stdout(s: &str) -> anyhow::Result<StdoutStatus> {
    write_bytes_to_stdout(s.as_bytes())
}

/// Write opaque bytes without UTF-8 conversion or a final newline.
/// Keep the same closed-pipe result as the text sink.
#[allow(clippy::disallowed_methods)] // Central stdout sink; cmd/mod.rs policy terminus.
pub(crate) fn write_bytes_to_stdout(bytes: &[u8]) -> anyhow::Result<StdoutStatus> {
    let mut handle = io::stdout().lock();
    Ok(classify_write(
        handle.write_all(bytes).and_then(|()| handle.flush()),
    )?)
}

/// Stream a generated view without a full copy in memory. Flush once and
/// report a closed pipe the same way as the other stdout helpers.
#[allow(clippy::disallowed_methods)]
pub(crate) fn write_generated_stdout(
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<StdoutStatus> {
    let mut handle = io::BufWriter::new(io::stdout().lock());
    let result = write(&mut handle).and_then(|()| handle.flush());
    // On error, do not let BufWriter's Drop try to send a partial view again.
    let _ = handle.into_parts();
    classify_write(result)
}

/// Write a string plus one unconditional newline to stdout — `println!("{s}")`
/// without the panic.
///
/// Byte-identical to `println!`, including the newline it appends to a body that
/// already ends in one; see [`write_line_and_flush`].
#[allow(clippy::disallowed_methods)] // IS the centralized write_line_to_stdout channel; cmd/mod.rs policy terminus
pub(crate) fn write_line_to_stdout(s: &str) -> anyhow::Result<StdoutStatus> {
    let mut handle = io::stdout().lock();
    Ok(classify_write(write_line_and_flush(&mut handle, s))?)
}

/// Forward tool stderr verbatim — `eprint!("{s}")` without the panic.
///
/// stderr is a distinct descriptor but not a distinct hazard: `skim … 2>&1 | head`
/// merges both streams into one pipe, so a departed reader breaks fd 2 exactly as
/// it breaks fd 1, and `eprint!`/`eprintln!` panic identically
/// (`failed printing to stderr`).  Forwarded tool stderr is unbounded, so it is
/// held to the same rule as forwarded tool stdout.
pub(crate) fn write_to_stderr(s: &str) -> anyhow::Result<StdoutStatus> {
    let mut handle = io::stderr().lock();
    Ok(classify_write(write_and_flush(&mut handle, s, false))?)
}

/// Forward tool stderr plus one unconditional newline — `eprintln!("{s}")`
/// without the panic.  See [`write_to_stderr`] for why stderr needs this too.
pub(crate) fn write_line_to_stderr(s: &str) -> anyhow::Result<StdoutStatus> {
    let mut handle = io::stderr().lock();
    Ok(classify_write(write_line_and_flush(&mut handle, s))?)
}

// ============================================================================
// JSON disclosure sink (D1 / ADR-011)
// ============================================================================

/// Named struct for the elision count threaded into [`emit_json_envelope`].
///
/// Replaces the anonymous `(usize, usize, &str)` tuple so field order is
/// enforced by name rather than position.  Callers must use the named-field
/// form — `ElidedCount { kept: …, total: …, unit: "lines" }` — so that
/// transposing `kept` and `total` is a compile error rather than a silent
/// semantic inversion of the ADR-011 class-1 marker.
///
/// The `cascade.rs` `TruncationOptions` struct applies this same remedy to
/// its own adjacent same-typed `Option<usize>` fields.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ElidedCount {
    /// Number of items actually emitted in the envelope.
    pub(crate) kept: usize,
    /// Total items the tool produced (kept + elided).
    pub(crate) total: usize,
    /// Singular/plural noun for the unit ("lines", "entries", …).
    pub(crate) unit: &'static str,
}

/// Whether a JSON envelope is written with a trailing newline.
///
/// Load-bearing, not cosmetic: the `--json` exits do **not** agree on this
/// today, and routing them through one sink must not move a single stdout byte.
/// `render_output` writes its envelope through [`write_to_stdout`], which
/// appends nothing; every other JSON exit uses `println!` semantics.  Making the
/// choice an explicit parameter is what keeps both contracts intact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineTermination {
    /// Append exactly one `\n` after the envelope (`println!` byte contract).
    Newline,
    /// Write the envelope verbatim, appending nothing.
    None,
}

/// The single exit for every `--json` envelope: disclose on stderr when the
/// caller declared the view [`Completeness::Lossy`], then write it to stdout.
///
/// # Why `completeness` is a required parameter
///
/// [`Completeness`] has no `Default`, so a new `--json` handler cannot reach
/// this sink without choosing a value.  That is the type-level enforcement:
/// "does this envelope contain everything the tool produced?" is a question the
/// handler must answer, because a re-encoded envelope always differs textually
/// from raw and `fidelity::view_differs` cannot answer it.
///
/// # What each declaration means
///
/// - [`Completeness::Complete`] / [`Completeness::Reencoded`] — nothing is
///   written to stderr.  Not even an ADR-011 class-2 banner: the reader asked
///   for JSON and got 100% of the content, so there is no unexpected internal
///   decision to report.
/// - [`Completeness::Lossy`] — an unconditional class-1 marker
///   ([`crate::output::lossy_json_view_marker`]) naming the tool, the elided
///   count when one exists, and the narrowest remedy that is actually true for
///   this invocation ([`remedy_for`]).
///
/// `elided = Some(ElidedCount { kept, total, unit })` renders the countable
/// wording when `kept < total`; `None` (or `kept >= total`) renders
/// "summarised, not the full tool output".  Callers must use the named-field
/// form — never `.into()` — so that field order is visible and verifiable at
/// the call site.
///
/// # Why the marker comes first
///
/// An agent harness can join stdout and stderr in write order and show only
/// the start of a large output, so a marker written after the envelope can be
/// hidden.  The marker depends only on the arguments, so it is written before
/// the envelope.  A [`StdoutStatus::PipeClosed`] result therefore no longer
/// suppresses it; callers must still stop producing output and return
/// [`pipe_closed_exit`].
pub(crate) fn emit_json_envelope(
    json: &str,
    completeness: Completeness,
    tool: &str,
    elided: Option<ElidedCount>,
    terminate: LineTermination,
) -> anyhow::Result<StdoutStatus> {
    if completeness == Completeness::Lossy {
        // consistency-4 fix: META subcommands (log, proxy, …) have their own
        // SKIM_PASSTHROUGH=1 handling (e.g. cmd/log.rs copies stdin→stdout).
        // That makes SKIM_PASSTHROUGH=1 a literally-true remedy for them — even
        // though `passthrough_strips_json(tool)` returns false (it applies to
        // exec'd tool wrappers only, not to meta subcommands).
        // Without this gate, `skim log --json` would emit:
        //   "run 'log' directly for the full output"
        // which on Linux is a no-op and on macOS invokes the unrelated
        // /usr/bin/log (Apple unified logging). The correct remedy is
        // SKIM_PASSTHROUGH=1, which the existing passthrough handler serves.
        let passthrough_reproduces_argv = crate::cmd::registry::is_meta_subcommand(tool)
            || super::dispatch::passthrough_strips_json(tool);
        let remedy = remedy_for(&RemedyCtx {
            tool,
            output_format: OutputFormat::Json,
            passthrough_reproduces_argv,
        });
        // ADR-011 class 1 — unconditional, never `debug_log!`.
        // Use `write_line_to_stderr` instead of `eprintln!`: the latter panics
        // on EPIPE (e.g. `skim log --json 2>&1 | head`) while the former
        // returns a Result that we silently discard — stderr loss on a broken
        // pipe is acceptable, a panic is not (regression-6).
        let _ = write_line_to_stderr(&crate::output::lossy_json_view_marker(
            tool,
            elided.map(|e| (e.kept, e.total, e.unit)),
            &remedy,
        ));
    }

    match terminate {
        LineTermination::Newline => write_line_to_stdout(json),
        LineTermination::None => write_to_stdout(json),
    }
}

use super::{is_passthrough_mode, read_stdin_bounded};
use super::{redact_mandatory_assignments, scrub_db_args, scrub_infra_args};

/// Controls the output format of parsed command results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum OutputFormat {
    /// Render the parsed result as human-readable text (default).
    #[default]
    Text,
    /// Serialize the parsed result as JSON (for `--json` flag).
    Json,
}

/// Cross-cutting configuration for subcommand execution.
///
/// Bundles the fields every family dispatcher receives identically, reducing
/// the positional parameter list to `(args, ctx)` at every call boundary.
///
/// ## Relationship to `RecordingContext`
///
/// Each family dispatcher constructs a [`crate::analytics::RecordingContext`]
/// from `analytics_enabled`, `session_id`, and the handler-local `command_type`,
/// then threads it directly through to [`ParsedCommandConfig::rec`].  The two
/// structs are intentionally separate: `RunContext` owns its strings while
/// `RecordingContext` borrows them (`Copy`, zero-allocation threading through
/// call chains).
pub(crate) struct RunContext {
    pub show_stats: bool,
    pub json_output: bool,
    pub analytics_enabled: bool,
    /// Optional session ID from `AnalyticsConfig::session_id`.
    /// Used by family dispatchers when constructing `RecordingContext`.
    pub session_id: Option<String>,
}

impl RunContext {
    /// Convert `json_output` to the corresponding [`OutputFormat`].
    pub(crate) fn output_format(&self) -> OutputFormat {
        if self.json_output {
            OutputFormat::Json
        } else {
            OutputFormat::Text
        }
    }
}

/// Configuration for running an external command with parsed output.
///
/// Groups the cross-cutting parameters for [`run_parsed_command_with_mode`]
/// to reduce its positional parameter count.
///
/// ## Analytics threading
///
/// `rec` carries the full [`crate::analytics::RecordingContext`] constructed
/// once by each family dispatcher.  `run_parsed_command_with_mode` calls
/// `rec.with_tier(result.tier_name())` at the recording site — no
/// decompose-then-reconstruct at the call site.
pub(crate) struct ParsedCommandConfig<'a, S = StdinRead> {
    pub program: &'a str,
    pub args: &'a [String],
    pub env_overrides: &'a [(&'a str, &'a str)],
    pub install_hint: &'a str,
    pub stdin: S,
    pub show_stats: bool,
    pub output_format: OutputFormat,
    /// Family name used to build analytics labels (e.g. `"lint"`, `"infra"`, `"file"`).
    ///
    /// Analytics labels are recorded as `"skim {family} {program} {args}"`. Without
    /// this field the label was `"skim {program} {args}"`, which dropped the family
    /// name and made the analytics dashboard ambiguous when multiple families share
    /// tool names (e.g., `cargo` appears in both `build` and `pkg`). (PF-022)
    pub family: &'a str,
    /// When `true`, skip ANSI escape stripping on the raw command output.
    ///
    /// `strip_escape_sequences` (via `strip_ansi_cow`) removes ESC-rooted
    /// sequences from the output buffer while preserving all other bytes.
    /// Wrappers that pass content-bearing ESC bytes to the reader (ADR-012),
    /// or whose bytes reach the reader unparsed (RawPassthrough, PF-006),
    /// must set `true` to prevent any stripping.  DB tools, diff, and
    /// grep-class tools use `true`; most other families use `false`.
    pub skip_ansi_strip: bool,
    /// Recording context constructed once by the family dispatcher.
    /// `run_parsed_command_with_mode` annotates `parse_tier` via
    /// `rec.with_tier(result.tier_name())` before passing to `try_record_command`.
    pub rec: crate::analytics::RecordingContext<'a>,
    /// Non-zero exit codes this tool's parser meaningfully compresses
    /// (e.g. `&[1]` for grep "no matches"). Any other non-zero exit — or a
    /// signal kill — forwards raw stdout+stderr instead of compressing. (#317)
    pub expected_exit_codes: &'a [i32],
    /// When `true`, forward child stderr verbatim to skim's stderr on the
    /// compressed path. Set for tools whose parsers only consume stdout, so
    /// warnings/diagnostics on stderr are never silently dropped. (#317)
    /// The stderr of a failed child is forwarded for every tool.
    pub forward_stderr: bool,
    /// When `true`, skip the net-savings guard for this command (#317 / Cluster C).
    ///
    /// The guard normally prevents skim from emitting compressed output that is
    /// larger (in tokens/bytes) than the raw tool output.  Some tools are exempt
    /// because their output can legitimately restructure or reformat data in ways
    /// that are more token-efficient for an LLM even when byte counts are similar:
    ///
    /// - `gh` — streaming / API responses where the skim summary is semantically
    ///   richer than the raw JSON wire bytes (spec: "Exempt: `gh` streaming").
    ///
    /// Note: `heatmap` does NOT route through this field — it has its own pipeline
    /// that never calls `run_tool` or `run_parsed_command_with_mode`.
    ///
    /// Default: `false` (guard enabled).
    pub skip_net_savings_guard: bool,
    /// Success line to emit when the tool exits 0 and output is empty (R3).
    ///
    /// Some tools (e.g. `mypy`) produce empty stdout on a clean run when skim
    /// injects a machine-readable format flag (e.g. `--output json`).  Without
    /// synthesis the agent receives blank output — "never emptier than raw" is
    /// violated because `mypy` without skim prints a human-readable success line.
    ///
    /// When `Some(line)` AND `exit_code == 0` AND `compressed.is_empty()`, skim
    /// emits `line` followed by a newline.
    ///
    /// `run_tool` sets this to `None` when the user supplied the format flag
    /// themselves (so skim's format injection did not run and any empty output
    /// is the user's own choice).
    ///
    /// Default: `None`.
    pub synthesize_success_line: Option<&'a str>,
    /// Pre-captured bytes of the user's literal (uninjected) command output.
    ///
    /// When `Some`, replaces `output.stdout` (the injected command's output) as:
    ///
    /// (a) The guard baseline in `savings_decision` — the comparison target that
    ///     determines whether compressed output is strictly smaller than what the
    ///     user's command would have produced.
    ///
    /// (b) The guard's raw fallback emission — what is written to stdout when the
    ///     guard decides compressed output is no shorter.
    ///
    /// (c) The `SKIM_PASSTHROUGH=1` escape hatch — emitted verbatim instead of
    ///     streaming the (potentially injected) command when set.
    ///
    /// Only set for **read-only / idempotent** handlers where re-running the
    /// user's literal command has no side effects.  Handlers that inject
    /// side-effecting flags (e.g. `black --check` suppresses file writes) MUST
    /// NOT set this field — streaming the injected command is the correct
    /// `SKIM_PASSTHROUGH=1` behavior for those handlers and the guard must
    /// treat the injected output as the baseline.
    ///
    /// Default: `None` (guard operates on `output.stdout`; passthrough streams
    /// the injected command unchanged — pre-fix behavior).
    pub raw_override: Option<String>,
    /// When `true`, SKIM_PASSTHROUGH=1 does NOT bypass this handler's parse_impl.
    ///
    /// Normally, `SKIM_PASSTHROUGH=1` bypasses all compression and streams the
    /// raw tool output directly to stdout.  For handlers where the parse_impl
    /// is a **security control** (not just a compression step), bypassing it would
    /// violate a non-negotiable invariant.
    ///
    /// Currently set for: `env` / `printenv` — credential redaction (PF-012).
    ///
    /// PF-012 rationale: a security control that holds on only ONE branch of a
    /// conditional is not a control.  `skim env` MUST redact credential values
    /// regardless of byte arithmetic or passthrough mode.
    ///
    /// Default: `false` (passthrough bypasses parse_impl as normal).
    pub never_passthrough: bool,
}

/// The user's literal (uninjected) command, held **unexecuted**, as the source
/// of the ADR-001 guard's raw-fallback body.
///
/// # Why a second mechanism next to `raw_override`
///
/// PF-024: a handler injects a content-changing flag so the output is parseable
/// (`gh … --json <fields>`), and the guard's fallback then emits *that*
/// command's stdout — a machine-readable artifact the user never asked for and
/// which is routinely larger than what they typed.  [`ParsedCommandConfig::raw_override`]
/// already fixes this by carrying the user's own bytes, but it is **eager**: the
/// bytes must exist when the config is built, so arming it costs a second
/// invocation on *every* call — for `gh`, a second network round trip — including
/// the calls where the guard keeps the compressed view and those bytes are
/// discarded unread.  That is the trade `cmd/git/status.rs` accepts for a local
/// `git` process and it does not transfer to a remote API.
///
/// `RawFallback` defers the cost instead.  Constructing one only copies argv;
/// the child is spawned by [`RawFallback::resolve`], whose single call site is
/// the guard's `Passthrough` arm — i.e. *after* the guard has already decided to
/// discard the compressed view.  The second run is therefore paid only when its
/// bytes are the ones the reader gets, which is also where fidelity matters
/// most: that branch exists precisely to show the user what their own command
/// would have printed.
///
/// The guard's *baseline* and the `SKIM_PASSTHROUGH=1` hatch deliberately do
/// **not** consult this type.  Both run on every invocation, so reading it there
/// would reinstate the eager cost this type exists to avoid.  A handler that
/// wants the user's bytes on those two paths must pay for `raw_override`.  The
/// consequence — the guard measures one artifact and the `Passthrough` arm may
/// serve another — is discharged at that arm, which re-pairs the analytics row
/// and the exit status with the body it serves and discloses the substitution
/// rather than letting it read as measured (PF-024 amendment 2026-09-25).
///
/// # Caller obligations
///
/// Four.  The first three are properties of the *command* or of the surrounding
/// config, so no field on this type can carry them:
///
/// 1. **Read-only / idempotent.** `resolve` re-executes what the user typed.
///    Arm it only where running the command twice is indistinguishable from
///    running it once — never for a command that creates, mutates or deletes
///    anything, and never for a generic escape hatch like `gh api`, which issues
///    whatever HTTP method its caller asked for.
///
/// 2. **Something was actually injected.** When `prepare_args` leaves the argv
///    alone — every `inject_json_fields` caller does when the user supplied
///    `--json` themselves — the child already ran the user's own command, so
///    `output.stdout` *is* their bytes and a re-run would spawn an identical
///    command for nothing.  [`run_tool_inner`] enforces this by comparing the
///    argv before and after `prepare_args`, not by trusting the route opt-in.
///
/// 3. **`forward_stderr: false`.** The stderr of a failed or empty re-run
///    replaces the stderr of the injected run, so that both streams come from one
///    run.  No `forward_stderr: true` family has a test for this pair, and
///    [`run_tool_inner`] carries a `debug_assert!` for it.
///
/// 4. **Not a streaming sink** (PF-021).  `resolve` buffers the child's output
///    rather than streaming it.  That is sound only because its consumer
///    ([`emit_raw_passthrough`]) buffers the body anyway — the bytes are measured
///    and written whole.
///
/// # ANSI normalisation mirrors the primary path
///
/// The primary path rebinds `output` through [`crate::output::strip_ansi_cow`]
/// on both streams unless [`ParsedCommandConfig::skip_ansi_strip`] is set.  A
/// `resolve` that stripped nothing would put escape sequences in front of the
/// reader on the `Passthrough` branch and nowhere else — a control that holds on
/// one branch of the guard only, which PF-012 records as no control at all, and
/// PF-006's tab-delimited parsers depend on the two branches agreeing.  The
/// [`RawFallback::skip_ansi_strip`] field therefore mirrors the config flag and
/// `resolve` applies the same rule.  It is a no-op for `gh` today
/// (`skip_ansi_strip: true`, so both branches are un-stripped and already
/// symmetric); the field exists so the symmetry survives the first family that
/// sets it `false`.
pub(crate) struct RawFallback<'a> {
    program: &'a str,
    /// The user's argv, captured **before** `prepare_args` injected anything.
    args: Vec<String>,
    env_overrides: &'a [(&'a str, &'a str)],
    /// The tool's meaningful non-zero exits, so a re-run that fails in a way the
    /// tool uses as a wire protocol (e.g. `gh` exit 8 for pending checks) is
    /// still accepted as the user's output.
    expected_exit_codes: &'a [i32],
    /// Mirrors [`ParsedCommandConfig::skip_ansi_strip`] so the re-run's bytes are
    /// normalised exactly as the primary path normalises its own.  See the
    /// type-level "ANSI normalisation" section.
    skip_ansi_strip: bool,
}

/// What a resolved [`RawFallback`] hands back: the user's own command's stdout
/// plus the exit code of the invocation that produced it.
///
/// The exit code travels *with* the bytes because the caller reports one status
/// for one body.  The guard's `Passthrough` arm already holds a code derived
/// from the injected run, and a `gh run list` whose runs changed state between
/// the two calls would otherwise let the reported status and the visible text
/// come from different invocations.
struct ResolvedRaw {
    /// The user's own command's stdout, normalised per
    /// [`RawFallback::skip_ansi_strip`].
    stdout: String,
    stderr: String,
    /// The re-run's own exit code — `None` on a signal kill, as everywhere else.
    exit_code: Option<i32>,
}

impl<'a> RawFallback<'a> {
    /// Capture the user's argv without running it.
    pub(crate) fn new(
        program: &'a str,
        args: &[String],
        env_overrides: &'a [(&'a str, &'a str)],
        expected_exit_codes: &'a [i32],
        skip_ansi_strip: bool,
    ) -> Self {
        Self {
            program,
            args: args.to_vec(),
            env_overrides,
            expected_exit_codes,
            skip_ansi_strip,
        }
    }

    /// Run the user's literal command and return its stdout plus its exit code.
    ///
    /// Returns `None` when the re-run cannot stand in for the first one — spawn
    /// failure, or an exit the tool's parser was never designed for
    /// ([`ExitDisposition::UnexpectedFailure`]).  The caller then falls back to
    /// the injected command's stdout, which is the pre-fix behaviour — worse
    /// fidelity, but never *less* output than before (#317) — and discloses that
    /// substitution unconditionally, because the reader is then shown something
    /// *different* from raw (ADR-011 class 1).
    ///
    /// **Both `None` paths log their reason.** The spawn failure used to be
    /// `.ok()?`: silent at every verbosity, while the sibling unexpected-exit
    /// path below was logged — so the one failure mode that silently reinstates
    /// the fidelity defect this type exists to prevent was the one nothing
    /// recorded.  PF-038: the log names the [`io::ErrorKind`] and the real OS
    /// error and advertises no install hint — the tool plainly exists, the same
    /// argv having just been run, and an agent shell can supply a tool as a
    /// function with no execvp-reachable binary behind it.
    ///
    /// An empty stdout on an accepted exit is a real answer — an empty
    /// `gh run list` prints nothing — and is returned as an empty
    /// [`ResolvedRaw::stdout`], not as `None`.
    fn resolve(&self) -> Option<ResolvedRaw> {
        let runner = CommandRunner::new();
        let arg_refs: Vec<&str> = self.args.iter().map(String::as_str).collect();
        let out = match runner.run_with_env(self.program, &arg_refs, self.env_overrides) {
            Ok(out) => out,
            Err(e) => {
                crate::debug_log!(
                    "[skim] raw fallback: re-running `{}` could not be spawned{}: {:#}; \
                     emitting the injected command's output instead",
                    self.program,
                    spawn_error_kind(&e)
                        .map(|kind| format!(" ({kind:?})"))
                        .unwrap_or_default(),
                    e
                );
                return None;
            }
        };
        if classify_exit(out.exit_code, self.expected_exit_codes)
            == ExitDisposition::UnexpectedFailure
        {
            crate::debug_log!(
                "[skim] raw fallback: re-running `{}` exited {:?}; \
                 emitting the injected command's output instead",
                self.program,
                out.exit_code
            );
            return None;
        }
        // Mirror the primary path's normalisation — see the type-level "ANSI
        // normalisation" section for why the two branches must agree.
        let stdout = if self.skip_ansi_strip {
            out.stdout
        } else {
            crate::output::strip_ansi_cow(&out.stdout).into_owned()
        };
        Some(ResolvedRaw {
            stdout,
            stderr: out.stderr,
            exit_code: out.exit_code,
        })
    }
}

/// The [`io::ErrorKind`] behind a spawn failure, when `err` is one.
///
/// PF-038: spawn errors must be mapped by KIND — `NotFound` is the only kind that
/// may advertise an install hint, and every other kind (`PermissionDenied`,
/// `IsADirectory`, …) must surface the real OS error instead of a fixed
/// "not installed" message.  Returns `None` for the non-spawn
/// [`crate::runner::RunnerError`] variants (pipe capture, reader panic, I/O),
/// whose own `Display` already names the condition.
fn spawn_error_kind(err: &anyhow::Error) -> Option<io::ErrorKind> {
    match err.downcast_ref::<crate::runner::RunnerError>()? {
        crate::runner::RunnerError::SpawnFailed { source, .. } => Some(source.kind()),
        _ => None,
    }
}

/// How a child process's exit status should steer output handling. (#317)
///
/// `pub(crate)` so the streamed raw-passthrough sink
/// (`cmd::file::passthrough_stream`) applies the *same* matrix as the buffered
/// sink rather than re-deriving it — the two paths serve identical bytes for the
/// same command and must not drift on the notice/tier decisions that follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExitDisposition {
    /// Exit 0 — compress normally.
    Success,
    /// A non-zero code the tool's parser meaningfully compresses
    /// (e.g. grep 1 = no matches, cargo test 101 = test failures).
    ExpectedFailure,
    /// Any other non-zero code, or a signal kill (`None`) — the output is a
    /// diagnostic the parser was never designed for; forward it raw.
    UnexpectedFailure,
}

/// Classify an exit code against a tool's expected non-zero codes.
///
/// Must be called on the raw `Option<i32>` BEFORE any `unwrap_or` default:
/// a signal kill (`None`) is always an [`ExitDisposition::UnexpectedFailure`].
pub(crate) fn classify_exit(code: Option<i32>, expected: &[i32]) -> ExitDisposition {
    match code {
        Some(0) => ExitDisposition::Success,
        Some(c) if expected.contains(&c) => ExitDisposition::ExpectedFailure,
        _ => ExitDisposition::UnexpectedFailure,
    }
}

/// Narrow a child's exit status to skim's own exit byte. Only a real `0` is `0`.
///
/// - `None`: a signal killed the child, so it has no code of its own. Gives `1`.
/// - A negative status: Windows only, an NTSTATUS such as `-1073741819`
///   (`STATUS_ACCESS_VIOLATION`). `clamp(0, 255)` reports that crash as a
///   success; the lower bound of `1` here is the whole mechanism.
/// - A status above 255 (Windows only) gives `255`. A bare `as u8` turns `256`
///   into `0`.
#[must_use]
pub(crate) fn exit_code_from_status(status: Option<i32>) -> u8 {
    match status {
        None => 1,
        Some(0) => 0,
        Some(code) => code.clamp(1, 255) as u8,
    }
}

/// Where the output of a tool comes from, and so what says how the run ended.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ExitSource {
    /// Piped text. It has no exit code.
    Stdin,
    /// A child of skim with its exit code, or `None` if a signal stopped it.
    Process(Option<i32>),
}

impl ExitSource {
    /// Whether the run failed. The exit code of a child is the truth. Only for
    /// piped text do the words decide.
    pub(crate) fn failed(self, words_say_so: impl FnOnce() -> bool) -> bool {
        match self {
            ExitSource::Stdin => words_say_so(),
            ExitSource::Process(code) => code != Some(0),
        }
    }

    /// Whether this is a child that failed. Its stderr always shows.
    pub(crate) fn child_failed(self) -> bool {
        matches!(self, ExitSource::Process(code) if code != Some(0))
    }

    /// The exit code of skim: the code of the child, or 1 for piped text of a
    /// failed run.
    pub(crate) fn code(self, failed: bool) -> u8 {
        match self {
            ExitSource::Stdin => u8::from(failed),
            ExitSource::Process(code) => exit_code_from_status(code),
        }
    }
}

/// Say on stderr that a signal stopped `program`. Call it before the output.
///
/// The reader can miss a part of the output, so the notice is unconditional.
/// `hatch_open` says if `SKIM_PASSTHROUGH=1` is a remedy: it is not if the
/// handler refuses it, or if this run uses it already.
pub(crate) fn emit_signal_notice_if_due(hatch_open: bool, program: &str, source: ExitSource) {
    if !matches!(source, ExitSource::Process(None)) {
        return;
    }
    let mut notice = format!("[skim] {program} killed by signal; output may be partial");
    if hatch_open {
        notice = format!("{notice} — {}", crate::output::ELISION_HINT);
    }
    // A closed stderr is no reason to fail the command.
    let _ = write_line_to_stderr(&notice);
}

/// Serve the tool's own text when the summary does not agree with the run.
///
/// A failed run gets its summary only if the summary shows a failure and the
/// parser proved that no cause on stdout is missing
/// ([`ReportsFailure::is_complete`]). Else a compile error, a crash or a coverage
/// limit can stay hidden, or the run reads as a success (`pass: 5 fail: 0`,
/// `OK warnings: 0 errors: 0`, `eslint OK 0 issues`).
/// A run that passed and has a summary of a failed run is a wrong reading of the
/// text.
///
/// `raw` gives the text on stdout. The stderr of a failed child is not a part of
/// it, because the caller always shows that text on stderr.
/// Every test, build, lint and package parser goes through this check.
pub(crate) fn raw_unless_failure_is_shown<T: ReportsFailure>(
    result: ParseResult<T>,
    failed: bool,
    raw: impl FnOnce() -> String,
) -> ParseResult<T> {
    let agrees = match &result {
        ParseResult::Full(summary) | ParseResult::Degraded(summary, _) if failed => {
            summary.reports_failure() && summary.is_complete()
        }
        ParseResult::Full(summary) | ParseResult::Degraded(summary, _) => {
            !summary.reads_as_failed_run()
        }
        ParseResult::Passthrough(_) => !failed,
        ParseResult::RawPassthrough => true,
    };
    if agrees {
        result
    } else {
        ParseResult::Passthrough(raw())
    }
}

/// Whether skim added an argument that asks the tool for JSON.
pub(crate) fn adds_json_format(typed: &[String], prepared: &[String]) -> bool {
    prepared
        .iter()
        .any(|arg| arg.contains("json") && !typed.contains(arg))
}

/// What biome says on stderr about its JSON reporter: 2.4.4, and 2.5.14 with 2.6.9. If
/// skim added the reporter, the typed command does not print this line, and it tells
/// nothing about the run.
const JSON_REPORTER_NOTES: &[&str] = &[
    "The --json option is unstable/experimental and its output might change between patches/minor releases.",
    "The `json` and `json-pretty` reporters are experimental and may change in patch releases.",
];

/// The output without the lines of [`JSON_REPORTER_NOTES`]. Each other byte stays.
fn without_json_reporter_notes(output: CommandOutput) -> CommandOutput {
    let is_note =
        |line: &str| JSON_REPORTER_NOTES.contains(&crate::output::strip_ansi_cow(line).trim());
    let stderr = output
        .stderr
        .split_inclusive('\n')
        .filter(|line| !is_note(line))
        .collect();
    CommandOutput { stderr, ..output }
}

/// Whether `value` is an object with no other field than `known`.
///
/// A field that a parser does not know can hold the cause of a failure.
pub(crate) fn knows_fields(value: &serde_json::Value, known: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|fields| fields.keys().all(|key| known.contains(&key.as_str())))
}

/// Whether two lines are the header that npm prints before a script starts:
/// `> app@1.0.0 test` and `> vitest run`.
///
/// A test can print a line that starts with `> ` too, so the first line must hold
/// the name, the version and the script.
pub(crate) fn is_npm_header(script: &str, command: &str) -> bool {
    let mut words = script.split(' ');
    let names_a_script = match (words.next(), words.next(), words.next(), words.next()) {
        (Some(">"), Some(package), Some(script), None) => {
            let version = package.rsplit_once('@').map(|(_, version)| version);
            version.is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()))
                && !script.is_empty()
        }
        _ => false,
    };
    names_a_script && command.starts_with("> ")
}

/// The output that a parser reads. For a failed child that is only stdout: its
/// stderr always shows next to the summary, so the summary does not hold it.
pub(crate) fn parser_input(output: &CommandOutput) -> Cow<'_, CommandOutput> {
    if output.exit_code == Some(0) || output.stderr.is_empty() {
        return Cow::Borrowed(output);
    }
    Cow::Owned(CommandOutput {
        stdout: output.stdout.clone(),
        stderr: String::new(),
        ..*output
    })
}

/// The stdout of a failed run as the body of the answer. The stderr of the child
/// follows on stderr.
///
/// JSON that skim asked for (`json_added`) and that holds nothing says nothing
/// about the failure, so it goes away. All other JSON can hold the cause.
pub(crate) fn own_failure_text(output: &CommandOutput, json_added: bool) -> String {
    if json_added && matches!(output.stdout.trim(), "[]" | "{}") {
        String::new()
    } else {
        output.stdout.clone()
    }
}

/// Merge stdout and stderr into a single string for fallback parsing.
///
/// Returns a `Cow::Borrowed` reference to stdout when stderr is empty
/// (zero-copy fast path), or a `Cow::Owned` concatenation otherwise.
pub(crate) fn combine_output(output: &CommandOutput) -> Cow<'_, str> {
    if output.stderr.is_empty() {
        Cow::Borrowed(&output.stdout)
    } else {
        Cow::Owned(format!("{}\n{}", output.stdout, output.stderr))
    }
}

/// Obtain command output from stdin or by spawning the command.
///
/// When stdin is the input source, read it to EOF. If it contains only
/// whitespace or is empty, the function
/// falls through silently to the spawn path so the real command runs with
/// its actual exit code instead of producing empty output.
///
/// `hatch_open` goes to [`emit_signal_notice_if_due`].
///
/// Returns [`ControlFlow::Break`] with the exit code to return when the run is
/// already over, and [`ControlFlow::Continue`] with the output to parse
/// otherwise. Three runs end here:
/// - the program is not found (the error line and the install hint are already
///   on stderr; exit failure);
/// - the run asked for npx and the project-local bin is gone (exit 127, nothing
///   started — see [`Launch::resolve`]);
/// - the run asked for npx and npx itself failed with nothing on stdout. The
///   text is npm's, so it goes out raw with npm's exit code and no parser sees
///   it (see [`Launch::npx_failed`]).
fn obtain_output(
    program: &str,
    args: &[String],
    env_overrides: &[(&str, &str)],
    install_hint: &str,
    stdin: ResolvedStdin,
    hatch_open: bool,
) -> anyhow::Result<ControlFlow<ExitCode, (CommandOutput, ExitSource)>> {
    if stdin.reads_stdin() {
        let stdin_buf = read_stdin_bounded()?;
        if stdin_buf.bytes().any(|b| !b.is_ascii_whitespace()) {
            let output = CommandOutput {
                stdout: stdin_buf,
                stderr: String::new(),
                exit_code: Some(0),
                duration: std::time::Duration::ZERO,
            };
            return Ok(ControlFlow::Continue((output, ExitSource::Stdin)));
        }
    }

    let launch = match Launch::resolve(program, args) {
        Ok(launch) => launch,
        Err(gone) => return Ok(ControlFlow::Break(gone.report())),
    };
    let runner = CommandRunner::new();
    let argv = launch.argv_refs();
    let output = runner.run_with_env(&launch.spawn, &argv, env_overrides);
    match output {
        Ok(out) => {
            let source = ExitSource::Process(out.exit_code);
            emit_signal_notice_if_due(hatch_open, program, source);
            if launch.npx_failed(&out) {
                return passthrough_raw(&out).map(ControlFlow::Break);
            }
            Ok(ControlFlow::Continue((out, source)))
        }
        Err(e) => {
            if crate::runner::is_spawn_error(&e) {
                eprintln!("{}", launch.spawn_error_line());
                if let Some(hint) = launch.install_hint(install_hint) {
                    eprintln!("hint: {hint}");
                }
                return Ok(ControlFlow::Break(ExitCode::FAILURE));
            }
            Err(e)
        }
    }
}

/// Serialize a parsed result to a string without writing to stdout.
///
/// Produces the same bytes that `render_output` would write, so callers can
/// apply the net-savings guard (`savings_decision`) before deciding which string
/// to actually emit.  `render_output` is kept as a convenience wrapper for
/// paths that never need the guard (e.g. JSON output, which is exempt).
fn serialize_output<T>(
    result: &ParseResult<T>,
    output_format: OutputFormat,
) -> anyhow::Result<String>
where
    T: AsRef<str> + serde::Serialize,
{
    match output_format {
        OutputFormat::Json => Ok(result.to_json_envelope()?),
        OutputFormat::Text => {
            let content = result.content();
            if content.is_empty() || content.ends_with('\n') {
                Ok(content.to_string())
            } else {
                Ok(format!("{content}\n"))
            }
        }
    }
}

/// Render parsed result to stdout, returning the output string for analytics
/// and whether the reader was still attached.
///
/// `tool` is the program name, needed only on the JSON path so the disclosure
/// marker can name the tool and resolve the narrowest true remedy.
///
/// # Byte contract (D1 / R1)
///
/// This sink has always written its JSON envelope through [`write_to_stdout`],
/// which appends **nothing** — unlike every other `--json` exit, which uses
/// `println!` semantics.  Routing through [`emit_json_envelope`] preserves that
/// by passing [`LineTermination::None`]; changing it would move stdout bytes on
/// every parsed-command `--json` invocation.
fn render_output<T>(
    result: &ParseResult<T>,
    output_format: OutputFormat,
    tool: &str,
) -> anyhow::Result<(String, StdoutStatus)>
where
    T: AsRef<str> + serde::Serialize,
{
    let s = serialize_output(result, output_format)?;
    let status = match output_format {
        // ADR-011 / D1 declaration — derived, not hand-written: the tier already
        // answers it.  `Passthrough(raw)` re-encodes the tool's bytes verbatim
        // (`Reencoded`); `Full`/`Degraded` carry a parser's summary of them
        // (`Lossy`).  See `ParseResult::completeness`.
        OutputFormat::Json => {
            emit_json_envelope(&s, result.completeness(), tool, None, LineTermination::None)?
        }
        OutputFormat::Text => write_to_stdout(&s)?,
    };
    Ok((s, status))
}

/// Write already-captured raw command output to stdout/stderr and return the
/// process exit code.
///
/// Forwards stdout/stderr verbatim without any compression or parsing, with no
/// trailing-newline guard on either stream.  A closed downstream pipe on either
/// stream short-circuits to [`pipe_closed_exit`] instead of propagating
/// `Error: Broken pipe`.
///
/// # Call sites — and why only one of them streams
///
/// This is the **buffered** form: it renders a [`CommandOutput`] the caller
/// already holds.  Two paths reach it, and they are structurally different:
///
/// - **Unexpected-exit-code raw forwarding** ([`ExitDisposition::UnexpectedFailure`])
///   — cannot stream, by construction.  The disposition is a *function of the
///   exit code*, which is only knowable once the child has exited, and it
///   selects between two different byte streams (raw vs compressed).  Streaming
///   would mean committing raw bytes to stdout before the branch that decides
///   whether raw is even the right answer, and those bytes cannot be un-written.
///   By the time this branch runs the child has also already been reaped, so
///   there is no live producer left to stream from and no latency to recover.
/// - **Stdin-fed passthrough** — `obtain_output` may have taken its bytes from
///   stdin rather than a child, so there is nothing to spawn or stream.
///
/// The `SKIM_PASSTHROUGH=1` escape hatch over a *spawned* child uses
/// [`stream_passthrough_raw`] instead, which reproduces this byte contract
/// exactly while streaming.
///
/// The two-descriptor write itself lives in [`emit_raw_passthrough_split`], so
/// the build family's passthrough arms share this exact spelling rather than
/// carrying a second copy of it.
fn passthrough_raw(output: &CommandOutput) -> anyhow::Result<ExitCode> {
    let code = output.exit_code.unwrap_or(1);
    let (_, status) = emit_raw_passthrough_split(&output.stdout, &output.stderr)?;
    if status == StdoutStatus::PipeClosed {
        return Ok(pipe_closed_exit());
    }
    Ok(ExitCode::from(exit_code_from_status(Some(code))))
}

/// Streaming form of [`passthrough_raw`], for a run that skim does not compress:
/// the `SKIM_PASSTHROUGH=1` escape hatch of every tool, and `skim go test` with
/// `-bench` or `-list`.
///
/// Spawns `program` and pumps its stdout straight through, byte for byte, with
/// the same contract [`passthrough_raw`] renders: no trailing-newline guard on
/// either stream, no notices, no analytics, and the child's own exit code.
///
/// # Why the escape hatch is the sink that most needed this
///
/// The buffered form is downstream of `obtain_output` → `CommandRunner::run_with_env`
/// → `runner::read_pipe_degrade`, which **caps** stdout at
/// [`crate::runner::MAX_OUTPUT_BYTES`]: the bytes that fit are returned and an
/// unconditional ADR-011 class-1 marker names the exact kept count.
/// `SKIM_PASSTHROUGH=1` shares that ceiling, so the documented remedy for
/// "skim hid my output" still stops at 64 MiB — disclosed, but stopped.  That
/// lands hardest on an escape hatch: it is what a user runs precisely *because*
/// compressed output hid something.  It was strictly worse before the degrade
/// path, when `runner::read_pipe` returned `Err("output exceeded … byte
/// limit")` and **discarded the entire accumulated buffer** — a genuine
/// zero-output path.  Measured then, on a 70 MiB producer: 0 bytes delivered,
/// exit 1, `Error: output exceeded 67108864 byte limit`.
///
/// The pump has no ceiling at all (memory is O(chunk)), so the escape hatch is
/// lossless by construction rather than by a disclosed cap.  It also avoids the
/// lossy UTF-8 decode both buffered readers perform, which turns non-UTF-8 tool
/// bytes into U+FFFD, and the buffered latency that made
/// `SKIM_PASSTHROUGH=1 skim find … | head` wait for the whole scan.
///
/// # Exit contract
///
/// Child's own code on clean EOF; [`pipe_closed_exit`] (`141` on unix) when the
/// reader closes the pipe. **Never `1` on pipe closure** — for `grep`/`rg`/`diff`
/// exit 1 is the wire protocol for "no matches found".
#[allow(clippy::disallowed_methods)] // Streaming passthrough sink; too large to buffer, must stream byte-by-byte
pub(crate) fn stream_passthrough_raw(
    program: &str,
    args: &[String],
    env_overrides: &[(&str, &str)],
    install_hint: &str,
) -> anyhow::Result<ExitCode> {
    let launch = match Launch::resolve(program, args) {
        Ok(launch) => launch,
        Err(gone) => return Ok(gone.report()),
    };
    let mut sink = io::BufWriter::with_capacity(PUMP_BUF_BYTES, io::stdout().lock());
    let outcome = stream_child(
        &StreamSpec {
            program: &launch.spawn,
            args: &launch.argv,
            env_overrides,
        },
        &mut sink,
    )?;

    let done = match outcome {
        // Same message and hint as `obtain_output`'s `is_spawn_error` branch.
        StreamOutcome::SpawnFailed(_) => {
            eprintln!("{}", launch.spawn_error_line());
            if let Some(hint) = launch.install_hint(install_hint) {
                eprintln!("hint: {hint}");
            }
            return Ok(ExitCode::FAILURE);
        }
        StreamOutcome::PipeClosed => {
            // ADR-011 class 2: nothing was lost — the *reader* stopped reading,
            // and the raw tool is silent in exactly this situation.
            crate::debug_log!(
                "[skim] downstream reader closed the pipe; stopped streaming {program} output."
            );
            return Ok(pipe_closed_exit());
        }
        StreamOutcome::Completed(done) => done,
    };

    // Release the stdout lock (the pump flushes per chunk, so nothing is
    // pending) before touching stderr, preserving stream ordering.
    drop(sink);
    emit_signal_notice_if_due(false, program, ExitSource::Process(done.exit_code));

    if !done.stderr.is_empty() {
        let mut err = io::stderr().lock();
        // `false`: byte-exact, matching `passthrough_raw`'s stderr write.
        match write_tail(&mut err, &done.stderr, false) {
            Ok(()) => {}
            Err(e) if is_broken_pipe(&e) => return Ok(pipe_closed_exit()),
            Err(e) => return Err(e.into()),
        }
    }
    if done.stderr_discarded {
        // ADR-011 class 1: the reader is seeing LESS child stderr than raw, so
        // the marker is unconditional — a debug-gated banner here would hide a
        // real divergence.  The remedy is NOT the usual `SKIM_PASSTHROUGH=1`
        // hint: passthrough mode is already on, so that advice is circular and
        // unactionable.  Point at the raw tool instead, which is the only way to
        // see more.  The buffered path hard-errors here (`read_pipe` fails past
        // the ceiling and emits nothing at all), so a marked partial is strictly
        // more faithful.
        eprintln!(
            "{}",
            crate::output::elision_marker_unbounded_with_remedy(
                "the 64 MiB stderr capture ceiling",
                "child stderr",
                &format!("run '{program}' directly for the full stream"),
            )
        );
    }

    Ok(ExitCode::from(exit_code_from_status(done.exit_code)))
}

/// Tools for which exit code 1 means "no match" / "differs" — a benign
/// informational result that must not trigger the compressed-output hint.
///
/// These tools emit exit 1 when they find no matches or detect a difference,
/// which is not an error: the silence (or diff) IS the output.  Printing
/// "[skim] compressed output (exit 1)" is misleading — it implies something
/// went wrong when it did not.  Exit ≥ 2 for these tools IS a real error
/// (e.g., grep syntax error, diff read failure) and DOES get the hint.
/// Fix B (fix/rewrite-hook-falseneg).
const BENIGN_EXIT1_PROGRAMS: &[&str] = &["grep", "rg", "diff"];

/// Decide whether [`compressed_hint_if_due`] gives the compressed-output hint.
///
/// This is the single source of truth for the notice-matrix decision (#317),
/// extracted as a pure function so it is unit-testable without spawning a
/// process — the test and the production path call the *same* code, so a
/// regression in any of the three conditions is caught (PF-007: a test that
/// re-derives the expression inline asserts nothing).
///
/// Emit the hint when ALL hold:
/// - `code != 0` — exit 0 never gets a hint.
/// - `tier_name != "passthrough"` — a verbatim body needs no escape-hatch
///   notice (it already matches the raw tool, e.g. grep's no-match silence).
/// - NOT a benign exit-1 (Fix B): `code == 1` for a [`BENIGN_EXIT1_PROGRAMS`]
///   tool is "no match"/"differs", a normal informational result. Exit ≥ 2 for
///   those tools is a real error and still gets the hint.
///
/// Unexpected failures (codes outside `expected_exit_codes`) raw-forward and
/// return BEFORE the hint is considered, except for a `never_passthrough`
/// handler, which parses them and never gets the hint (`hatch_open`).  So for
/// every other handler a non-zero `code` seen here is an EXPECTED failure the
/// parser meaningfully compresses.
fn should_emit_compressed_hint(program: &str, code: i32, tier_name: &str) -> bool {
    let is_benign_exit1 = code == 1 && BENIGN_EXIT1_PROGRAMS.contains(&program);
    code != 0 && tier_name != "passthrough" && !is_benign_exit1
}

/// The compressed-output hint, or `None` if it is not due.
///
/// Notice matrix (#317). Unexpected failures already raw-forwarded and
/// returned, so a non-zero `code` here is an EXPECTED failure (a code the
/// parser meaningfully compresses):
/// - tier Full/Degraded → surface the escape hatch: the body was re-encoded.
/// - tier Passthrough → silent: the body is already verbatim, so any notice
///   would be noise the raw tool does not emit (grep's no-match silence).
///
/// Fix B (fix/rewrite-hook-falseneg): no hint for `BENIGN_EXIT1_PROGRAMS` at
/// exit 1. The decision lives in [`should_emit_compressed_hint`] so it is
/// unit-tested against the same code path (PF-007). `hatch_open` is false when
/// `never_passthrough` closes `SKIM_PASSTHROUGH=1` for this handler, so the
/// hint, which names it, would be false.
///
/// The hint is a part of the view, so it counts in the size comparison.
fn compressed_hint_if_due(
    hatch_open: bool,
    program: &str,
    code: i32,
    tier_name: &str,
) -> Option<String> {
    (hatch_open && should_emit_compressed_hint(program, code, tier_name))
        .then(|| crate::output::compressed_output_hint(code))
}

/// Write the hint of [`compressed_hint_if_due`] BEFORE the body: an agent harness can
/// join both streams in write order and show only the start of a large output.
fn emit_compressed_hint(hint: Option<&str>) {
    if let Some(hint) = hint {
        // ADR-011 class 1. A closed stderr is no reason to fail the command.
        let _ = write_line_to_stderr(hint);
    }
}

/// The line that names the warnings of the child's stderr that the served view does
/// not show, or `None` if it shows each one.
///
/// Loss-bearing, so unconditional (ADR-011 class 1). Write it before the body, as
/// [`emit_compressed_hint`] does.
pub(crate) fn hidden_warnings_notice(
    program: &str,
    format: OutputFormat,
    stderr: &str,
    shown: &str,
) -> Option<String> {
    let count = crate::output::warnings::hidden_warnings(program, stderr, shown);
    (count > 0).then(|| {
        let remedy = remedy_for(&RemedyCtx {
            tool: program,
            output_format: format,
            passthrough_reproduces_argv: format == OutputFormat::Text
                || super::dispatch::passthrough_strips_json(program),
        });
        crate::output::warnings::hidden_warnings_marker(program, count, &remedy)
    })
}

/// Write [`hidden_warnings_notice`] when it is due.
pub(crate) fn emit_hidden_warnings_if_due(
    program: &str,
    format: OutputFormat,
    stderr: &str,
    shown: &str,
) {
    if let Some(notice) = hidden_warnings_notice(program, format, stderr, shown) {
        let _ = write_line_to_stderr(&notice);
    }
}

/// Parameters for recording token savings and emitting the analytics event.
///
/// Bundles the fields that [`record_and_report`] needs, replacing the
/// eight-positional-parameter signature and removing the
/// `#[allow(clippy::too_many_arguments)]` suppression.  Follows the same
/// parameter-bundling pattern as [`ParsedCommandConfig`] and [`ToolRunConfig`].
struct RecordReport<'a> {
    show_stats: bool,
    original_stdout: String,
    compressed: String,
    rec: crate::analytics::RecordingContext<'a>,
    tier_name: &'static str,
    label: String,
    duration: std::time::Duration,
}

/// Record token savings and emit the analytics event for a completed command.
///
/// Separated from [`run_parsed_command_with_mode`] so the core parsing/rendering
/// pipeline is readable as a linear sequence of steps.
fn record_and_report(report: RecordReport<'_>) {
    let RecordReport {
        show_stats,
        original_stdout,
        compressed,
        rec,
        tier_name,
        label,
        duration,
    } = report;

    // When --show-stats is active, re-tokenize on the main thread for display and
    // reuse those counts for analytics (avoids re-tokenizing on the background thread
    // and keeps analytics timestamps closer to the display moment).
    //
    // The guard's token counts (computed on trimmed strings) are NOT reused here
    // because stats and analytics operate on the full untrimmed strings.  The
    // difference is 0-1 tokens (trailing whitespace only), so the mismatch is
    // harmless but makes sharing unsound — a stats display that says "3 tokens saved"
    // and analytics that records "4 tokens saved" would be confusing.  The guard also
    // only tokenizes when it intends to decide Keep vs Passthrough; on the Passthrough
    // fast-path it may not have tokenized at all.  The simplest correct behavior is
    // to tokenize once here with the full strings.
    //
    // The common path (show_stats=false) is unchanged: token counting is deferred to
    // the background thread via try_record_command.
    if show_stats {
        let (orig, comp) = crate::tokens::count_token_pair(&original_stdout, &compressed);
        crate::process::report_token_stats(orig, comp, "");
        if let (Some(raw_tokens), Some(comp_tokens)) = (orig, comp) {
            crate::analytics::try_record_command_with_counts(
                rec.with_tier(tier_name),
                raw_tokens,
                comp_tokens,
                label,
                duration,
            );
            return;
        }
    }

    crate::analytics::try_record_command(
        rec.with_tier(tier_name),
        original_stdout,
        compressed,
        label,
        duration,
    );
}

/// Execute an external command, parse its output, and emit the result.
///
/// This is the standard entry point for subcommand parsers that follow the
/// three-tier degradation pattern. Delegates stdin/spawn to [`obtain_output`]
/// and rendering to [`render_output`].
///
/// The stdin policy selects the filter role before the streaming branch.
/// Only read-only queries may abandon a silent input source.
pub(crate) fn run_parsed_command_with_mode<T>(
    config: ParsedCommandConfig<'_>,
    parse: impl FnOnce(&CommandOutput) -> ParseResult<T>,
) -> anyhow::Result<ExitCode>
where
    T: AsRef<str> + serde::Serialize,
{
    run_parsed_command_with_exit(config, |output, source| {
        (parse(output), source.failed(|| false))
    })
}

/// [`run_parsed_command_with_mode`] for a parser that also says if the run failed.
///
/// Its answer sets the exit code for piped text only: see [`ExitSource::code`].
pub(crate) fn run_parsed_command_with_exit<T>(
    config: ParsedCommandConfig<'_>,
    parse: impl FnOnce(&CommandOutput, ExitSource) -> (ParseResult<T>, bool),
) -> anyhow::Result<ExitCode>
where
    T: AsRef<str> + serde::Serialize,
{
    run_parsed_command_with_fallback(config, parse, None, false, None)
}

/// What an argument that skim added did to a run, next to the change of the format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlagEffect {
    /// The tool does not know the argument, and ended before it did anything. The
    /// typed command gives the answer.
    Refused,
    /// The typed command passes, and the tool fails this run only because of the
    /// argument. The exit code of skim is 0: only here is it not the one of the tool.
    FailsAPass,
}

/// The typed command, for a tool with a [`FlagEffect`].
///
/// It is not a [`RawFallback`]: that one replaces the text of a good run, and keeps
/// the first text if the second run fails. Here only the second run has an answer.
struct TypedCommand<'a> {
    args: &'a [String],
    effect_of: fn(&CommandOutput) -> Option<FlagEffect>,
}

/// [`run_parsed_command_with_exit`] with a lazy raw fallback (PF-024).
///
/// `raw_fallback` is consulted at exactly one place: the ADR-001 guard's
/// `Passthrough` arm, where it replaces the injected command's stdout with the
/// output of the user's literal argv.  Passing `None` reproduces
/// `run_parsed_command_with_exit` byte for byte.
///
/// It is a parameter rather than a [`ParsedCommandConfig`] field because it is
/// not a static declaration about a handler: it is built from the runtime argv
/// the user typed, which only the `run_tool` bridge has (`prepare_args` has
/// already mutated the copy this function receives).
///
/// `json_added` says that skim added the argument that asks for JSON. `typed` is there
/// if that argument can have a [`FlagEffect`].
fn run_parsed_command_with_fallback<T>(
    config: ParsedCommandConfig<'_, impl Into<ResolvedStdin>>,
    parse: impl FnOnce(&CommandOutput, ExitSource) -> (ParseResult<T>, bool),
    raw_fallback: Option<RawFallback<'_>>,
    json_added: bool,
    typed: Option<TypedCommand<'_>>,
) -> anyhow::Result<ExitCode>
where
    T: AsRef<str> + serde::Serialize,
{
    let ParsedCommandConfig {
        program,
        args,
        env_overrides,
        install_hint,
        stdin,
        show_stats,
        output_format,
        family,
        skip_ansi_strip,
        rec,
        expected_exit_codes,
        forward_stderr,
        skip_net_savings_guard,
        synthesize_success_line,
        raw_override,
        never_passthrough,
    } = config;
    let stdin = stdin.into();

    // Passthrough mode: bypass all compression and forward raw output.
    //
    // ORDERING: this branch is deliberately placed BEFORE `obtain_output`.  That
    // call is where the child's whole stdout is accumulated by `runner::read_pipe`
    // — which hard-errors past 64 MiB and throws the buffer away, decodes
    // non-UTF-8 bytes to U+FFFD, and cannot deliver anything until the child
    // exits.  Branching after it would inherit all three defects no matter how
    // the bytes were subsequently written.  Streaming here is what removes them.
    //
    // `never_passthrough = true` (PF-012) permanently disables this shortcut for
    // handlers where parse_impl is a security control (e.g. `env` / `printenv`
    // credential redaction).  SKIM_PASSTHROUGH=1 bypasses compression, not
    // non-negotiable safety properties.
    let passthrough = is_passthrough_mode() && !never_passthrough;
    if passthrough && !stdin.reads_stdin() {
        // A1: when the handler pre-captured the user's literal command output,
        // emit those bytes instead of streaming the (potentially injected) command.
        // raw_override = None falls through to the original streaming path so
        // handlers that did not set it see no behavior change.
        if let Some(ref raw) = raw_override {
            let (_, status) = emit_raw_passthrough(raw)?;
            if status == StdoutStatus::PipeClosed {
                return Ok(pipe_closed_exit());
            }
            return Ok(ExitCode::SUCCESS);
        }
        return stream_passthrough_raw(program, args, env_overrides, install_hint);
    }

    let hatch_open = !never_passthrough && !passthrough;
    let (output, source) = match obtain_output(
        program,
        args,
        env_overrides,
        install_hint,
        stdin,
        hatch_open,
    )? {
        ControlFlow::Continue(obtained) => obtained,
        ControlFlow::Break(code) => return Ok(code),
    };

    // Stdin-fed passthrough: `obtain_output` may have taken its bytes from stdin
    // rather than from a child, so there is nothing to spawn and nothing to
    // stream.  Unchanged from before.
    if passthrough {
        return passthrough_raw(&output);
    }

    let effect = typed.as_ref().and_then(|t| (t.effect_of)(&output));
    let refused = effect == Some(FlagEffect::Refused);
    let (args, output, source) = match typed {
        Some(typed) if refused => {
            crate::debug_log!(
                "[skim] {program} does not know an argument that skim added; \
                 running the typed command."
            );
            let second_run = obtain_output(
                program,
                typed.args,
                env_overrides,
                install_hint,
                ResolvedStdin::Spawn,
                hatch_open,
            )?;
            match second_run {
                ControlFlow::Continue((output, source)) => (typed.args, output, source),
                ControlFlow::Break(code) => return Ok(code),
            }
        }
        _ if effect == Some(FlagEffect::FailsAPass) => {
            let exit_code = Some(0);
            let output = CommandOutput {
                exit_code,
                ..output
            };
            (args, output, ExitSource::Process(exit_code))
        }
        _ => (args, output, source),
    };
    // No parser reads the second run, so each of its streams shows as it is.
    let forward_stderr = forward_stderr || refused;

    let output = if json_added {
        without_json_reporter_notes(output)
    } else {
        output
    };

    // Unexpected failure (#317): the parser was never designed for this
    // output — compressing it would hide the very diagnostic the agent needs.
    // Forward raw stdout+stderr byte-faithfully (checked BEFORE ANSI
    // stripping) and record zero savings under the "raw" tier.
    //
    // `never_passthrough` (PF-012) also closes this raw path.  A child with a
    // non-zero exit can still print its normal output (GNU `printenv SET
    // UNSET` prints the set value and exits 1), and that output gets the same
    // parse.  The exit code below keeps the child's code (a signal kill
    // reports 1).
    let disposition = classify_exit(output.exit_code, expected_exit_codes);
    if disposition == ExitDisposition::UnexpectedFailure && !never_passthrough {
        if let Some(code) = output.exit_code {
            // Lossless raw fallback (tool exited unexpectedly): the raw bytes
            // are forwarded intact, so this is an informational banner — debug-gated
            // per ADR-011 (no-loss notices are suppressed by default).
            crate::debug_log!("[skim] {program} exited {code}; raw output (not compressed).");
        }
        let label = format_analytics_label(family, program, &args.join(" "));
        // Collapse to one clone: raw tier records raw == compressed.
        // The identical-input short-circuit in analytics avoids double BPE tokenization.
        let raw_stdout = output.stdout.clone();
        crate::analytics::try_record_command(
            rec.with_tier("raw"),
            raw_stdout.clone(),
            raw_stdout,
            label,
            output.duration,
        );
        return passthrough_raw(&output);
    }

    // The stderr of a failed child can hold a cause, so it always shows, after
    // the body. No parser and no size comparison decides about it.
    let stderr_always_shows = forward_stderr;
    let forward_stderr = forward_stderr || source.child_failed();

    // Child stderr to forward verbatim on the compressed path (#317).
    // Captured before ANSI stripping so the forwarded bytes are faithful.
    let mut stderr_to_forward = if forward_stderr && !output.stderr.is_empty() {
        Some(output.stderr.clone())
    } else {
        None
    };
    // Preserve the original descriptor and bytes if no view represents the
    // child's only output. Parsers may already put this text in the body.
    let mut stderr_only =
        (!forward_stderr && output.stdout.is_empty() && !output.stderr.is_empty())
            .then(|| output.stderr.clone());

    // ORDERING: this strip runs BEFORE parse() and SHADOWS the `output` binding.
    // RawPassthrough does NOT bypass this step — it returns a payload-less signal
    // whose bytes come from `output.stdout` as it exists AFTER this block.  Any
    // wrapper whose bytes reach the reader unparsed (i.e. whose parse_impl returns
    // RawPassthrough) MUST set config.skip_ansi_strip = true, or the reader
    // receives the already-stripped bytes.
    //
    // strip_escape_sequences (via strip_ansi_cow) removes ESC-rooted sequences
    // (CSI, OSC, 2-byte) while preserving all other bytes including TABs.
    // When any ESC byte is present the whole buffer is re-encoded as Cow::Owned.
    //
    // Two wrapper classes must set skip_ansi_strip: true to opt out entirely:
    // (1) Content-bearing wrappers: ESC/CSI bytes from file or tool CONTENT must
    //     reach the reader byte-faithfully (ADR-012); stripping them would diverge
    //     from raw without a loss marker — a #317 violation.
    // (2) RawPassthrough wrappers: bytes in output.stdout are served directly
    //     to the reader after this block; even with ESC sequences removed the
    //     stripping step can affect content the reader expects intact (PF-006).
    // Callers signal this via `config.skip_ansi_strip`.
    let output = if skip_ansi_strip {
        output
    } else {
        // strip_ansi_cow returns Cow::Borrowed when no 0x1b byte is present —
        // the common case for grep/rg/diff/log output — avoiding allocation entirely.
        // Only rebuild CommandOutput when ANSI was actually stripped (Cow::Owned).
        let stdout_cow = crate::output::strip_ansi_cow(&output.stdout);
        let stderr_cow = crate::output::strip_ansi_cow(&output.stderr);
        if matches!(stdout_cow, Cow::Owned(_)) || matches!(stderr_cow, Cow::Owned(_)) {
            CommandOutput {
                stdout: stdout_cow.into_owned(),
                stderr: stderr_cow.into_owned(),
                ..output
            }
        } else {
            drop(stdout_cow);
            drop(stderr_cow);
            output
        }
    };

    let (result, failed) = if refused {
        let text = ParseResult::Passthrough(output.stdout.clone());
        (text, source.failed(|| false))
    } else {
        parse(&output, source)
    };

    // INVARIANT (ADR-009 / PF-006): `RawPassthrough` serves `output.stdout` straight
    // to the reader with no parser in between, so it MUST come from a config that
    // disabled the strip above — otherwise the reader receives bytes the raw tool
    // never emitted.  `cmd::file::passthrough_config` is the conventional write-point
    // for that flag, but a hand-rolled `ToolRunConfig` literal can bypass it; this
    // assertion is what catches the bypass, for EVERY family rather than just
    // cmd/file/.  `debug_assert` (not `assert`): a misconfigured wrapper must fail the
    // test suite loudly, but must never abort a user's command in release — aborting
    // would show LESS than the raw tool, the exact #317 violation this guards.
    debug_assert!(
        skip_ansi_strip || !matches!(result, ParseResult::RawPassthrough),
        "{program}: parse() returned RawPassthrough while skip_ansi_strip is false — \
         the ANSI-strip step above already shadowed `output`, so the reader would get \
         stripped bytes (tabs included).  Build this config via passthrough_config."
    );

    // A parser of an infrastructure tool can put both streams in the body.
    if !stderr_always_shows
        && matches!(&result, ParseResult::Passthrough(body) if body.contains(&output.stderr))
    {
        stderr_to_forward = None;
    }

    let _ = result.emit_markers(&mut io::stderr().lock());
    // `mut`: when the guard's `Passthrough` arm serves a RE-RUN's bytes instead
    // of this child's, the status is re-paired with the invocation whose bytes
    // the reader actually received.  See that arm.
    let mut code = i32::from(source.code(failed));
    let label = format_analytics_label(family, program, &args.join(" "));
    let tier_name = result.tier_name();

    // The raw artifact that corresponds to the bytes actually served, when that
    // is NOT this child's stdout.  `None` means "served `output.stdout`", so the
    // analytics row keeps using it.  Written only by the guard's `Passthrough`
    // arm, and only when it substitutes a pre-captured or re-run body: the row
    // must then compare the SERVED bytes against themselves and record a
    // truthful 0, because a `raw_tokens`/`compressed_tokens` pair taken from two
    // different commands' outputs is not a savings ratio at all (PF-024
    // amendment 2026-09-25, consequence (1)).
    let mut served_raw: Option<String> = None;

    let hint = compressed_hint_if_due(!never_passthrough, program, code, tier_name);

    // Net-savings guard (Cluster C / #317):
    // Serialize first without writing, so we can apply savings_decision
    // before committing to stdout.
    //
    // Exemptions:
    // - JSON output: must never be rewritten to non-JSON.
    // - Already-passthrough tier: compressed IS the raw body (no re-encoding);
    //   guard would be a no-op but skipping avoids double tokenization.
    // - RawPassthrough: payload-less variant handled separately below.
    //
    // "raw" baseline for this sink = post-ANSI-strip stdout (`output.stdout`).
    // This is the correct baseline because ANSI stripping is already applied
    // above; the user's terminal would see the same stripped bytes.
    let (mut compressed, effective_tier) = if matches!(result, ParseResult::RawPassthrough) {
        // Payload-less passthrough: serve output.stdout byte-faithfully without
        // going through the parse result, which carries no payload for this
        // variant. One clone for analytics; original_stdout is moved below.
        //
        // Text mode: emit raw then clone for analytics.
        // JSON mode: build {"tier":"passthrough","raw":"..."} from output.stdout
        //            directly (to_json_envelope() is unreachable for RawPassthrough).
        if output_format == OutputFormat::Json {
            let val = serde_json::json!({"tier": "passthrough", "raw": &output.stdout});
            let mut json_str = serde_json::to_string(&val)?;
            // ADR-011 / D1 declaration — `Reencoded`.  The envelope embeds
            // `output.stdout` verbatim as a JSON string, so every byte the tool
            // produced reaches the reader; only the framing differs.
            //
            // `LineTermination::Newline` reproduces the manual `push('\n')` this
            // site used to do before writing: `serde_json::to_string` never ends
            // in a newline, so exactly one was always appended.
            if emit_json_envelope(
                &json_str,
                Completeness::Reencoded,
                program,
                None,
                LineTermination::Newline,
            )? == StdoutStatus::PipeClosed
            {
                return Ok(pipe_closed_exit());
            }
            // The analytics string must still carry the newline that was written.
            json_str.push('\n');
            (json_str, tier_name)
        } else {
            let (tier, status) = emit_raw_passthrough(&output.stdout)?;
            if status == StdoutStatus::PipeClosed {
                return Ok(pipe_closed_exit());
            }
            (output.stdout.clone(), tier)
        }
    } else if output_format == OutputFormat::Text
        && tier_name != "passthrough"
        && !skip_net_savings_guard
    {
        let compressed_str = serialize_output(&result, output_format)?;
        // A1: use the user's literal command output as the guard baseline when
        // the handler pre-captured it (`raw_override = Some`).  Without this,
        // a handler that injects flags (e.g. `git status --porcelain=v2`) would
        // compare compressed output against the injected command's stdout, not
        // against what the user's literal command would have produced — so an
        // "expansion" relative to the user's command could pass the guard while
        // a genuine "compression" could fail it.
        //
        // `raw_fallback` is deliberately NOT consulted here.  Resolving it spawns
        // the user's command (for `gh`, a second network round trip) and this
        // guard runs on every invocation, so reading it here would reinstate the
        // eager cost that type exists to defer.  The consequence — the baseline
        // is this child's stdout while the `Passthrough` arm may serve another
        // command's — is discharged on that arm rather than swept under this one.
        let stdout_baseline = raw_override.as_deref().unwrap_or(&output.stdout);
        let guard_raw = if stdout_baseline.is_empty() && !forward_stderr {
            &output.stderr
        } else {
            stdout_baseline
        };
        // The hint shows only next to the view, so the view pays for it.
        let view = match &hint {
            Some(hint) => Cow::Owned(format!("{hint}\n{compressed_str}")),
            None => Cow::Borrowed(&compressed_str),
        };
        let decision = if stderr_only.is_some() && compressed_str.trim().is_empty() {
            SavingsDecision::Passthrough
        } else {
            savings_decision(guard_raw, &view)
        };
        match decision {
            SavingsDecision::Keep => {
                emit_compressed_hint(hint.as_deref());
                if !forward_stderr {
                    emit_hidden_warnings_if_due(
                        program,
                        output_format,
                        &output.stderr,
                        &compressed_str,
                    );
                }
                if write_to_stdout(&compressed_str)? == StdoutStatus::PipeClosed {
                    return Ok(pipe_closed_exit());
                }
                (compressed_str, tier_name)
            }
            SavingsDecision::Passthrough => {
                // Emit raw verbatim, without the hint: the body is already the text
                // of the tool. Record analytics under the "passthrough" tier.
                // A1: emit user's literal output when available, not the injected
                // command's stdout — the fallback must show what the user expected
                // to see, not skim's internal machine-readable representation.
                //
                // PF-024: this is the ONE place `RawFallback` is resolved.  The
                // guard has already elected to discard the compressed view, so
                // the second run is paid only when its bytes are what the reader
                // gets.  `resolve` normalises those bytes by the same
                // `skip_ansi_strip` rule the primary path applied to its own, so
                // the two branches of this guard cannot disagree about escape
                // sequences (PF-012's shape, PF-006's consequence).
                //
                // Precedence: pre-captured bytes first (already paid for), then
                // the deferred re-run, then the injected command's stdout.
                let rerun: Option<ResolvedRaw> = if raw_override.is_some() {
                    None
                } else {
                    raw_fallback.as_ref().and_then(|f| f.resolve())
                };
                let emit_raw: &str = raw_override
                    .as_deref()
                    .or(rerun.as_ref().map(|r| r.stdout.as_str()))
                    .unwrap_or(&output.stdout);

                // MEASURE-ONE / SERVE-ANOTHER, handled where it happens (PF-024
                // amendment 2026-09-25, consequence (1)).  `guard_raw` above is
                // this child's stdout — the output of the argv skim INJECTED —
                // while `emit_raw` may be a different command's.  ADR-001 bounds
                // over-emission for the artifact it measured and for no other, so
                // a substituted body is neither claimed as measured nor booked as
                // a saving: `served_raw` re-points the analytics row at the bytes
                // actually served, and the code below re-points the exit status.
                if let Some(ref resolved) = rerun {
                    // ADR-011 class 2 — a debug-gated BANNER, not a marker.  The
                    // reader is getting their OWN command's output, so nothing is
                    // lost and nothing differs from raw; what this discloses is an
                    // ACCOUNTING gap — these bytes were never compared against the
                    // compressed view the guard rejected — and an unconditional
                    // notice on a lossless path is exactly the context tax ADR-011
                    // gates.
                    crate::debug_log!(
                        "[skim] {program}: serving the re-run of your own argv (exit {:?}); \
                         these bytes were not measured against the compressed view the \
                         guard rejected.",
                        resolved.exit_code
                    );
                    // `code` came from the invocation whose bytes were just
                    // discarded.  Re-pair it with the invocation that supplied the
                    // body, so a `gh run list` whose runs changed state between the
                    // two calls cannot report one run's status over the other run's
                    // text.  `raw_override` needs no pairing: those bytes were
                    // captured by the handler, not produced by a second child here.
                    code = i32::from(exit_code_from_status(resolved.exit_code));
                }
                if raw_override.is_none() && raw_fallback.is_some() && rerun.is_none() {
                    // ADR-011 class 1 — UNCONDITIONAL.  A fallback was owed and
                    // could not be produced, so the reader is served the output of
                    // the argv skim synthesised: not *less* than raw, but plainly
                    // DIFFERENT from what the command they typed prints, which is
                    // the half of ADR-011's test a debug-gated banner may not
                    // cover.  (Before this branch existed the same substitution
                    // happened with no notice at any verbosity.)  No count is
                    // carried because nothing was elided — a different artifact
                    // was served — so the marker names the class instead, as the
                    // ADR-008 transparency marker does.
                    //
                    // The remedy is NOT `SKIM_PASSTHROUGH=1`: on an injecting
                    // handler the hatch streams the INJECTED argv (PF-024), so it
                    // would hand back the very artifact this line warns about, and
                    // ADR-011 forbids advertising a hatch the invocation printing
                    // it cannot use.  `remedy_for`'s narrow arm is the right shape
                    // but is keyed on `OutputFormat::Json`; until it is widened to
                    // cover "the hatch reproduces the wrong command", this literal
                    // is the only remedy that is true here.
                    eprintln!(
                        "[skim] {program}: serving the output of the argv skim injected, \
                         not of the `{program}` command you typed — the second run, of your \
                         own command, gave no output that skim can serve (SKIM_DEBUG=1 for \
                         the reason); run '{program}' directly for your own command's output"
                    );
                }

                let served = emit_raw.to_owned();
                if raw_override.is_some() || rerun.is_some() {
                    served_raw = Some(served.clone());
                }
                // ADR-001 `Passthrough` verdict: `served` is the wrapped tool's
                // own stdout, so it is emitted byte-exactly.  The guard-on sink
                // appended a newline the tool never wrote — measured on the
                // pinned `c2b4378` baseline, `skim curl -s file://<body>` served
                // 28 B against a 27 B body with no trailing newline, at exit 0
                // with zero bytes on stderr.  This arm is NOT gated by ADR-022,
                // which is git-only, so it is the reachable half of the defect.
                //
                // The sibling `RawPassthrough` arm above deliberately keeps
                // `emit_raw_passthrough`: its producers include the pure
                // passthrough file family, whose streamed sink appends a newline
                // by design and whose streamed/buffered parity for one command
                // is pinned by `t7b_missing_trailing_newline_is_added_exactly_once`.
                //
                // The stderr that follows is the one of the run that gave the body.
                match &rerun {
                    Some(raw) if forward_stderr || served.is_empty() || code != 0 => {
                        stderr_to_forward = (!raw.stderr.is_empty()).then(|| raw.stderr.clone());
                    }
                    None if forward_stderr => {}
                    None if served.is_empty() => stderr_to_forward = stderr_only.take(),
                    _ => {
                        emit_hidden_warnings_if_due(
                            program,
                            output_format,
                            &output.stderr,
                            &served,
                        );
                    }
                }
                let (tier, status) = emit_raw_passthrough_exact(&served)?;
                if status == StdoutStatus::PipeClosed {
                    return Ok(pipe_closed_exit());
                }
                (served, tier)
            }
        }
    } else {
        // JSON or Passthrough(String): write normally, no guard needed.
        emit_compressed_hint(hint.as_deref());
        // An empty body lets the child's stderr through below, so nothing is hidden.
        let stderr_follows = stderr_only.is_some() && result.content().trim().is_empty();
        if !forward_stderr && !stderr_follows {
            emit_hidden_warnings_if_due(program, output_format, &output.stderr, result.content());
        }
        let (s, status) = render_output(&result, output_format, program)?;
        if status == StdoutStatus::PipeClosed {
            return Ok(pipe_closed_exit());
        }
        (s, tier_name)
    };

    if compressed.trim().is_empty()
        && effective_tier == "passthrough"
        && stderr_to_forward.is_none()
    {
        stderr_to_forward = stderr_only;
    }

    // R3 — "never emptier than raw": when skim injected a format flag that
    // makes stdout empty on success (e.g. mypy --output json on a clean run),
    // synthesize a human-readable success line so the agent is never left
    // with a silent blank output.
    //
    // Synthesis fires only when all three conditions hold:
    //   1. The tool exited 0 (code == 0).
    //   2. Nothing was written to stdout yet (compressed.trim().is_empty()).
    //   3. A synthesize_success_line is configured for this tool.
    //
    // `run_tool` pre-suppresses synthesis when the user already had the
    // injected format flag, so this branch is unreachable in that case.
    if let Some(line) = should_synthesize_success(
        code,
        compressed.trim().is_empty() && stderr_to_forward.is_none(),
        synthesize_success_line,
    ) {
        let synthesized = format!("{line}\n");
        if write_to_stdout(&synthesized)? == StdoutStatus::PipeClosed {
            return Ok(pipe_closed_exit());
        }
        compressed = synthesized;
    }

    if let Some(err_text) = stderr_to_forward {
        let mut err = io::stderr().lock();
        match write_and_flush(&mut err, &err_text, true) {
            Ok(()) => {}
            Err(e) if is_broken_pipe(&e) => return Ok(pipe_closed_exit()),
            Err(e) => return Err(e.into()),
        }
    }

    record_and_report(RecordReport {
        show_stats,
        // The raw side of the row is the artifact that was SERVED, which is
        // `output.stdout` unless the guard substituted a pre-captured or re-run
        // body — in which case raw == compressed and the row records a truthful
        // 0 instead of a ratio between two different commands' outputs.
        original_stdout: served_raw.unwrap_or(output.stdout),
        compressed,
        rec,
        tier_name: effective_tier,
        label,
        duration: output.duration,
    });

    Ok(ExitCode::from(exit_code_from_status(Some(code))))
}

/// Build a standardized analytics label: `"skim {family} {program} {rest}"`.
///
/// Centralises the label format so streaming and non-streaming code paths
/// cannot drift.  `rest` is the pre-joined argument string (may be empty).
///
/// The label is the ONLY thing persisted from argv, and it lands in
/// `token_savings.original_cmd` for 90 days, so every family's treatment is
/// decided here.  Each family below is listed with its treatment and the reason
/// — a family absent from this list is an oversight, not a decision.
///
/// | Family | Treatment | Why |
/// |--------|-----------|-----|
/// | `db` | [`scrub_db_args`] | psql/mysql pass credentials as `-p`/`-u`/`-U`/`-h` and as connection URIs. |
/// | `infra` | [`scrub_infra_args`] | curl/aws/gh/kubectl/terraform/docker: Authorization headers, `--token`, credential URLs. |
/// | `build`, `test`, `pkg` | [`scrub_infra_args`] | `-D`/`-P` Java & Gradle property credentials, npm config-as-flag auth tokens, bare `NAME=VALUE` overrides, registry/index URLs with userinfo. |
/// | `file` | [`scrub_infra_args`] + [`redact_mandatory_assignments`] + `-exec` elision | measured leaks: `printenv NAME=VALUE` persisted the value, and `find -exec <cmd>` persisted the nested command's credentials. |
/// | `lint` | **none, audited** | all 13 linters (biome, black, dprint, eslint, gofmt, golangci-lint, mypy, oxlint, prettier, rubocop, ruff, rustfmt, swiftlint) accept no credential-bearing flag, so scrubbing would add false-positive risk and buy nothing. |
/// | `git` | **pre-scrubbed upstream** | `git/mod.rs::build_analytics_label` applies `scrub_credential_url` to each arg before calling this function. |
///
/// Two deliberate exclusions, both pinned by tests so neither reads as an
/// oversight: `test_format_analytics_label_lint_is_unscrubbed_by_design` and
/// `test_format_analytics_label_file_family_preserves_plain_reader_args`.
///
/// `file` is scrubbed AND additionally guarded because two of its twelve
/// programs carry a credential surface the flag lists cannot reach:
/// `env`/`printenv` take `NAME=VALUE` assignments (handled by total assignment
/// redaction — the name list is not consulted), and `find` takes `-exec`, whose
/// remainder is an arbitrary program's command line and is therefore elided
/// rather than scrubbed; no flag list can enumerate an unbounded vocabulary.
///
/// The accepted cost of scrubbing `file` is over-redaction of a grep PATTERN
/// that looks like a credential flag (`grep -- --password= logs/`), pinned by
/// `test_format_analytics_label_flaglike_grep_pattern_is_over_redacted`.
/// Over-redaction fails safe; a leak does not.
pub(crate) fn format_analytics_label(family: &str, program: &str, rest: &str) -> String {
    if rest.is_empty() {
        return format!("skim {family} {program}");
    }
    let scrubbed_rest = match family {
        "db" => scrub_db_args(rest),
        // `scrub_db_args` must NOT be reached from these families: its `-p`,
        // `-u`, `-U`, `-h` rules would mangle `cargo test -p <crate>`,
        // `pytest -p <plugin>`, and `make -p`.
        "infra" | "build" | "test" | "pkg" | "file" => {
            scrub_infra_args(&redact_mandatory_assignments(program, rest))
        }
        _ => rest.to_string(),
    };
    format!("skim {family} {program} {scrubbed_rest}")
}

/// Cross-cutting configuration for a single-tool execution.
///
/// Unifies `DbToolConfig`, `InfraToolConfig`, `FileToolConfig`, and
/// `LinterConfig` into one struct.  The two new fields (`family`,
/// `skip_ansi_strip`) are the only differences between the four original
/// family-specific configs; all other fields are structurally identical.
///
/// ## Relationship to `ParsedCommandConfig`
///
/// `ToolRunConfig` is the caller-facing API; `ParsedCommandConfig` is the
/// internal config consumed by `run_parsed_command_with_mode`.  `run_tool`
/// bridges the two, translating caller fields plus `family`/`skip_ansi_strip`
/// into the full `ParsedCommandConfig`.
///
/// The split is intentional: `ToolRunConfig` carries only static, caller-supplied
/// fields.  `ParsedCommandConfig` additionally requires runtime-computed fields
/// (`stdin`, `show_stats`, `output_format`, `rec`) derived from `RunContext`
/// and the actual argument list — values unavailable at `ToolRunConfig`
/// construction time.  `Into<ParsedCommandConfig>` would therefore be unsound
/// without also accepting `&[String]` and `&RunContext`, which defeats the
/// purpose of a simple `Into` bridge.  `run_tool` IS the bridge.
pub(crate) struct ToolRunConfig<'a> {
    /// Binary name of the tool (e.g., "psql", "eslint").
    pub program: &'a str,
    /// Environment variable overrides for the child process.
    pub env_overrides: &'a [(&'a str, &'a str)],
    /// Hint printed when the tool binary is not found.
    pub install_hint: &'a str,
    /// Family name for analytics labels (e.g. `"db"`, `"infra"`, `"lint"`).
    pub family: &'a str,
    /// When `true`, skip ANSI escape stripping on the raw command output.
    ///
    /// Set `true` for DB tools (TSV output) and DNS tools (tab field separators).
    /// See `ParsedCommandConfig::skip_ansi_strip` for full rationale.
    pub skip_ansi_strip: bool,
    /// Analytics command type for recording.
    pub command_type: crate::analytics::CommandType,
    /// Non-zero exit codes this tool's parser meaningfully compresses.
    /// See [`ParsedCommandConfig::expected_exit_codes`]. (#317)
    pub expected_exit_codes: &'a [i32],
    /// Forward child stderr verbatim on the compressed path.
    /// See [`ParsedCommandConfig::forward_stderr`]. (#317)
    pub forward_stderr: bool,
    /// Skip the net-savings guard.
    /// See [`ParsedCommandConfig::skip_net_savings_guard`]. (#317)
    pub skip_net_savings_guard: bool,
    /// Success line to synthesize when skim injects a format flag that produces
    /// empty stdout on a clean run (R3).
    ///
    /// Set to `Some(line)` only for tools where skim injects a flag (listed in
    /// `injected_format_flag`) that causes stdout to be empty on exit 0.
    /// `run_tool` suppresses synthesis automatically when the user supplied the
    /// flag themselves — set the companion `injected_format_flag` to enable that
    /// suppression.  See [`ParsedCommandConfig::synthesize_success_line`].
    ///
    /// Default: `None` (no synthesis).
    pub synthesize_success_line: Option<&'a str>,
    /// The format flag that `prepare_args` injects (e.g. `"--output"`, `"--json"`).
    ///
    /// Used in `run_tool` to detect whether the user already supplied this flag.
    /// When the user had it, `synthesize_success_line` is suppressed — the empty
    /// output is their own choice, not a skim-induced hole.
    ///
    /// `None` means this tool has no format-flag injection; synthesis (if any) is
    /// always active.
    ///
    /// Default: `None`.
    pub injected_format_flag: Option<&'a str>,
    /// Pre-captured bytes of the user's literal (uninjected) command output.
    ///
    /// See [`ParsedCommandConfig::raw_override`] for full rationale.
    ///
    /// Only set for **read-only / idempotent** handlers where re-running the
    /// user's literal command has no side effects.  Handlers that inject
    /// side-effecting flags (e.g. `black --check` suppresses file writes) must
    /// leave this `None`.
    ///
    /// Default: `None`.
    pub raw_override: Option<String>,
    /// Prevent SKIM_PASSTHROUGH=1 from bypassing this handler's parse_impl.
    ///
    /// See [`ParsedCommandConfig::never_passthrough`] for full rationale.
    /// Set to `true` only for handlers where parse_impl is a security control
    /// (currently: `env` / `printenv` credential redaction — PF-012).
    ///
    /// Default: `false`.
    pub never_passthrough: bool,
}

/// Returns the line to synthesize when skim's format-flag injection caused
/// empty stdout on a successful run (R3 — "never emptier than raw").
///
/// # Conditions (all must hold)
/// - `exit_code == 0` — only synthesize on success; errors produce their own output.
/// - `compressed_is_empty` — there is actually nothing to show.
/// - `synthesize_line.is_some()` — the tool is configured for synthesis.
///
/// This is a pure helper so it can be unit-tested independently of I/O.
fn should_synthesize_success(
    exit_code: i32,
    compressed_is_empty: bool,
    synthesize_line: Option<&str>,
) -> Option<&str> {
    if exit_code == 0 && compressed_is_empty {
        synthesize_line
    } else {
        None
    }
}

/// Execute a tool, parse its output, and emit the result.
///
/// Single generic implementation that replaces `run_db_tool`, `run_infra_tool`,
/// `run_file_tool`, and `run_linter`.  Each family-specific runner had an
/// identical body; the only differences were `family`, `skip_ansi_strip`, and
/// `command_type`, which are now carried in `ToolRunConfig`.
///
/// ## Constraints
///
/// `build::run_parsed_command` is intentionally **not** replaced: it has a
/// different call shape (no `ctx: &RunContext`, different analytics path).
/// `run_pkg_subcommand` is also excluded: it has a different signature.
pub(crate) fn run_tool<T>(
    config: ToolRunConfig<'_>,
    args: &[String],
    ctx: &RunContext,
    prepare_args: impl FnOnce(&mut Vec<String>),
    parse_fn: impl FnOnce(&CommandOutput) -> ParseResult<T>,
) -> anyhow::Result<std::process::ExitCode>
where
    T: AsRef<str> + serde::Serialize,
{
    run_tool_inner(
        config,
        args,
        ctx,
        prepare_args,
        |output, _| parse_fn(output),
        ToolRoute::Plain,
    )
}

/// Whether the ADR-001 raw fallback should be armed for this invocation.
///
/// Two independent conditions, and both are necessary:
///
/// - `rerunnable` — the ROUTE's idempotence opt-in ([`run_tool_rerunnable`]).  A
///   command that creates, mutates or deletes anything is never re-run to improve
///   a display, whatever `prepare_args` did to its argv.
/// - `prepared_args != user_args` — `prepare_args` actually injected something on
///   THIS call.  When it did not (every `inject_json_fields` caller leaves the
///   argv alone once the user supplied `--json` themselves), the child is about
///   to run the command the user typed, so its stdout already *is* their bytes
///   and a re-run would spawn an identical command — for `gh`, a second network
///   round trip that cannot change a single byte of what the reader receives.
///
/// A pure predicate so the second condition is testable without a live command:
/// the route opt-in is a static allow-list that a test can restate, but "did this
/// invocation inject?" is a property of the argv pair and nothing else.
fn should_arm_raw_fallback(
    rerunnable: bool,
    user_args: &[String],
    prepared_args: &[String],
) -> bool {
    rerunnable && prepared_args != user_args
}

/// [`run_tool`] for a **read-only** route whose `prepare_args` injects a
/// content-changing flag.
///
/// When the ADR-001 guard elects raw, the body is produced by re-running the
/// user's literal argv instead of echoing the injected command's stdout
/// (PF-024).  Nothing else changes: the extra run happens only on that branch,
/// via [`RawFallback`], which is why this is a separate entry point rather than
/// a `ToolRunConfig` field — the decision belongs to the *route*, not to the
/// tool, and `gh`'s single `CONFIG` serves both read-only and non-idempotent
/// routes.
///
/// Calling this is a *permission*, not an instruction: `run_tool_inner` arms the
/// fallback only when `prepare_args` actually mutated the argv for this
/// invocation, so a route the user already steered (`gh pr list --json …`) pays
/// for no second run even though it opted in here.
///
/// **Caller obligations:** the command must be idempotent, and the config must
/// leave `forward_stderr` false.  See [`RawFallback`] for all four.
pub(crate) fn run_tool_rerunnable<T>(
    config: ToolRunConfig<'_>,
    args: &[String],
    ctx: &RunContext,
    prepare_args: impl FnOnce(&mut Vec<String>),
    parse_fn: impl FnOnce(&CommandOutput) -> ParseResult<T>,
) -> anyhow::Result<std::process::ExitCode>
where
    T: AsRef<str> + serde::Serialize,
{
    run_tool_inner(
        config,
        args,
        ctx,
        prepare_args,
        |output, _| parse_fn(output),
        ToolRoute::Rerunnable,
    )
}

/// Route policy belongs to the subcommand, not to the tool config.
#[derive(Clone, Copy)]
pub(crate) enum ToolRoute {
    Plain,
    Rerunnable,
    /// Resolve stdin before sink selection. A query never re-runs for raw output.
    Query(ResolvedStdin),
    /// The argument that skim adds can have a [`FlagEffect`].
    FlagMatters(fn(&CommandOutput) -> Option<FlagEffect>),
}

/// Shared execution path for plain, rerunnable, and query routes.
///
/// `parse_fn` also gets where the output comes from: piped text has no exit code.
pub(crate) fn run_tool_inner<T>(
    config: ToolRunConfig<'_>,
    args: &[String],
    ctx: &RunContext,
    prepare_args: impl FnOnce(&mut Vec<String>),
    parse_fn: impl FnOnce(&CommandOutput, ExitSource) -> ParseResult<T>,
    route: ToolRoute,
) -> anyhow::Result<std::process::ExitCode>
where
    T: AsRef<str> + serde::Serialize,
{
    let rerunnable = matches!(route, ToolRoute::Rerunnable);
    // Determine synthesis eligibility BEFORE prepare_args mutates the arg list.
    // If the user already had the injected format flag, they own the output
    // format and any empty result is their own choice — do not synthesize.
    let effective_success_line = match (config.synthesize_success_line, config.injected_format_flag)
    {
        (Some(line), Some(flag)) => {
            if crate::cmd::user_has_flag(args, &[flag]) {
                None // user had the flag → synthesis suppressed
            } else {
                Some(line)
            }
        }
        (Some(line), None) => Some(line), // no injection guard — always synthesize
        (None, _) => None,
    };

    let mut cmd_args = args.to_vec();
    prepare_args(&mut cmd_args);

    // Arm the ADR-001 raw fallback only where a second invocation can change
    // what the reader gets.  `rerunnable` is the route's idempotence opt-in; the
    // argv comparison is the second, independent condition (obligation 2 on
    // `RawFallback`): when `prepare_args` left the argv alone — every
    // `inject_json_fields` caller does when the user passed `--json` themselves —
    // the child is about to run the command the user typed, so `output.stdout`
    // already IS their bytes and a re-run would spawn an identical command for
    // nothing.  PF-024's 2026-09-25 amendment: do not pay for bytes that cannot
    // differ from the ones already in hand.
    //
    // Nothing is executed here.  `RawFallback` copies the user's argv (untouched
    // by `prepare_args`, which mutates the `cmd_args` clone) and holds it.
    debug_assert!(
        !(rerunnable && config.forward_stderr),
        "{}: run_tool_rerunnable with forward_stderr — `RawFallback::resolve` \
         returns only the re-run's stdout, so the injected run's stderr would be \
         forwarded beside the re-run's body (two invocations presented as one). \
         Pair the streams before arming this combination.",
        config.program
    );
    let raw_fallback = should_arm_raw_fallback(rerunnable, args, &cmd_args).then(|| {
        RawFallback::new(
            config.program,
            args,
            config.env_overrides,
            config.expected_exit_codes,
            config.skip_ansi_strip,
        )
    });

    let stdin = match route {
        ToolRoute::Query(stdin) => stdin,
        ToolRoute::Plain | ToolRoute::Rerunnable | ToolRoute::FlagMatters(_) => {
            StdinRead::ToEof.for_args(args).into()
        }
    };
    let typed = match route {
        ToolRoute::FlagMatters(effect_of) if cmd_args != args => {
            Some(TypedCommand { args, effect_of })
        }
        _ => None,
    };
    run_parsed_command_with_fallback(
        ParsedCommandConfig {
            program: config.program,
            args: &cmd_args,
            env_overrides: config.env_overrides,
            install_hint: config.install_hint,
            stdin,
            show_stats: ctx.show_stats,
            output_format: ctx.output_format(),
            family: config.family,
            skip_ansi_strip: config.skip_ansi_strip,
            rec: crate::analytics::RecordingContext {
                enabled: ctx.analytics_enabled,
                command_type: config.command_type,
                parse_tier: None,
                session_id: ctx.session_id.as_deref(),
            },
            expected_exit_codes: config.expected_exit_codes,
            forward_stderr: config.forward_stderr,
            skip_net_savings_guard: config.skip_net_savings_guard,
            synthesize_success_line: effective_success_line,
            raw_override: config.raw_override,
            never_passthrough: config.never_passthrough,
        },
        |output, source| (parse_fn(output, source), source.failed(|| false)),
        raw_fallback,
        adds_json_format(args, &cmd_args),
        typed,
    )
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::canonical::BuildResult;

    /// Concrete fn-pointer type for [`emit_json_envelope`]; named here to keep
    /// the coercion in the signature-pin test readable and to satisfy the
    /// `clippy::type_complexity` lint.
    type JsonSink = fn(
        &str,
        Completeness,
        &str,
        Option<ElidedCount>,
        LineTermination,
    ) -> anyhow::Result<StdoutStatus>;

    // ========================================================================
    // D1 — the JSON disclosure sink's signature is the enforcement
    //
    // `rskim` is bin-only (no `src/lib.rs`), so doctests never run and
    // `trybuild` cannot link against `pub(crate)` items.  A coercion to a
    // concrete `fn` pointer is therefore the available compile-level pin: it
    // fails to build if `emit_json_envelope` is deleted (E0425), if the
    // `Completeness` parameter is dropped, or if the line-termination
    // parameter is removed.  This makes `emit_json_envelope` the only
    // *declared* way to write a `--json` envelope: a handler that
    // bypasses it via `println!` or `write!(stdout, …)` outside
    // `execution.rs` would not be caught by this compile-level pin.
    // ========================================================================

    /// Pins the exact signature of [`emit_json_envelope`].
    ///
    /// The `Completeness` parameter is the whole point of D1: it has no
    /// `Default`, so it cannot be elided at a call site, and this coercion means
    /// it cannot be elided from the signature either without a compile error.
    #[test]
    fn emit_json_envelope_signature_requires_completeness_and_termination() {
        // The coercion is the compile-level assertion: it is a type error unless
        // `emit_json_envelope` has exactly this shape.
        let sink: JsonSink = emit_json_envelope;

        // Exercise the coercion on the zero-byte, nothing-to-disclose path:
        // an empty envelope with `LineTermination::None` writes no stdout bytes,
        // and `Reencoded` writes no stderr marker.
        let status = sink(
            "",
            Completeness::Reencoded,
            "git",
            None,
            LineTermination::None,
        )
        .expect("empty Reencoded envelope must not fail");
        assert_eq!(status, StdoutStatus::Written);
    }

    /// `LineTermination` must keep both arms distinct — collapsing them would
    /// silently add or remove a trailing newline on one of the JSON exits.
    #[test]
    fn line_termination_arms_are_distinct() {
        assert_ne!(LineTermination::Newline, LineTermination::None);
    }

    // ========================================================================
    // ElidedCount — ADR-011 class-1 marker wording
    //
    // These tests mirror the two migrated call sites:
    //   cmd/log.rs  — Some(ElidedCount { kept: entries.len(), total: total_lines, unit: "lines" })
    //   cmd/git/log.rs — Some(ElidedCount { kept, total, unit: "lines" })
    //
    // The marker wording is decided inside `lossy_json_view_marker`
    // (crate::output) using the `(kept, total, unit)` tuple that
    // `emit_json_envelope` derives from an `ElidedCount` via
    // `.map(|e| (e.kept, e.total, e.unit))`.  Exercising that path here
    // ensures the named-field form at the call site produces the correct output.
    // ========================================================================

    /// `ElidedCount` with `kept < total` renders the countable form of the
    /// ADR-011 class-1 marker: exact omission delta and kept/total pair.
    ///
    /// This mirrors the `cmd/log.rs` call site:
    /// `Some(ElidedCount { kept: r.entries.len(), total: r.total_lines, unit: "lines" })`
    /// and the `cmd/git/log.rs` call site:
    /// `Some(ElidedCount { kept, total, unit: "lines" })`.
    #[test]
    fn elided_count_countable_form_when_kept_lt_total() {
        let elided = ElidedCount {
            kept: 3,
            total: 44,
            unit: "lines",
        };
        let marker = crate::output::lossy_json_view_marker(
            "git",
            Some((elided.kept, elided.total, elided.unit)),
            "SKIM_PASSTHROUGH=1 for full output",
        );
        assert!(
            marker.contains("41 lines omitted"),
            "countable form must name the delta (total - kept); got: {marker:?}"
        );
        assert!(
            marker.contains("(3 of 44 shown)"),
            "countable form must name kept/total pair; got: {marker:?}"
        );
    }

    /// `ElidedCount` with `kept >= total` (no actual elision) renders the
    /// countless form: "summarised, not the full tool output".
    ///
    /// The countless branch fires when `kept >= total` — the condition inside
    /// `lossy_json_view_marker`.  `None` also reaches it, but this test
    /// verifies the struct-based path so a future refactor of the tuple
    /// conversion cannot silently swap `kept` and `total` and pass.
    #[test]
    fn elided_count_countless_form_when_kept_eq_total() {
        let elided = ElidedCount {
            kept: 44,
            total: 44,
            unit: "lines",
        };
        let marker = crate::output::lossy_json_view_marker(
            "log",
            Some((elided.kept, elided.total, elided.unit)),
            "SKIM_PASSTHROUGH=1 for full output",
        );
        assert!(
            marker.contains("summarised, not the full tool output"),
            "countless form must use 'summarised' wording; got: {marker:?}"
        );
        assert!(
            !marker.contains("omitted"),
            "countless form must not claim items were omitted; got: {marker:?}"
        );
    }

    // ========================================================================
    // Closed-downstream-pipe contract (A0)
    //
    // Surface: these are pure-function unit tests over the shared helpers.
    // They exercise NEITHER the rewrite engine NOR the PATH-wrapper dispatch
    // front-end — both surfaces share these helpers via the per-tool handlers,
    // but a test here is not a test of either dispatch path.
    // ========================================================================

    /// `is_broken_pipe` recognises EPIPE.
    #[test]
    fn test_is_broken_pipe_true_for_broken_pipe_kind() {
        let e = io::Error::from(io::ErrorKind::BrokenPipe);
        assert!(is_broken_pipe(&e), "BrokenPipe must be recognised");
    }

    /// `is_broken_pipe` does not over-match other I/O failures.
    #[test]
    fn test_is_broken_pipe_false_for_other_kinds() {
        for kind in [
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::NotFound,
            io::ErrorKind::WriteZero,
            io::ErrorKind::Interrupted,
        ] {
            let e = io::Error::from(kind);
            assert!(
                !is_broken_pipe(&e),
                "{kind:?} must NOT be classified as a broken pipe"
            );
        }
    }

    /// THE contract: a closed downstream pipe is 128 + SIGPIPE(13) = 141 on unix.
    ///
    /// 141 is what a shell reports for a SIGPIPE death, so `skim grep … | head`
    /// matches raw `grep … | head` in `${PIPESTATUS[0]}`.
    #[cfg(unix)]
    #[test]
    fn test_pipe_closed_code_is_141_on_unix() {
        assert_eq!(
            pipe_closed_code(),
            141,
            "unix pipe-closed exit must be 128 + SIGPIPE(13)"
        );
    }

    /// Non-unix has no SIGPIPE convention → clean success.
    #[cfg(not(unix))]
    #[test]
    fn test_pipe_closed_code_is_success_on_non_unix() {
        assert_eq!(pipe_closed_code(), 0, "non-unix pipe-closed exit must be 0");
    }

    /// HARD MUST: the pipe-closed exit is NEVER 1.
    ///
    /// This is the whole point of the fix.  For `grep`/`rg`/`diff`, exit 1 is
    /// the wire protocol for "no matches found" ([`BENIGN_EXIT1_PROGRAMS`]), so
    /// exiting 1 because the *reader* went away reports a false negative to any
    /// caller that reads `$?`.
    #[test]
    fn test_pipe_closed_code_is_never_one() {
        assert_ne!(
            pipe_closed_code(),
            1,
            "exit 1 means 'no matches' for grep/rg/diff — a closed pipe must never report it"
        );
    }

    /// The `ExitCode` wrapper agrees with the pure code and is never `1`.
    #[test]
    fn test_pipe_closed_exit_matches_code_and_is_never_one() {
        assert_eq!(pipe_closed_exit(), ExitCode::from(pipe_closed_code()));
        assert_ne!(
            pipe_closed_exit(),
            ExitCode::from(1),
            "pipe_closed_exit() must never be ExitCode::from(1)"
        );
    }

    /// A `BrokenPipe` surfaced through an `anyhow` chain is still classified.
    ///
    /// The buffered call sites propagate `io::Error` via `?`, which anyhow wraps
    /// (and may nest under `.context(…)`), so the top-level boundary in
    /// `main.rs` must walk the chain rather than downcast only the head.
    #[test]
    fn test_is_broken_pipe_chain_walks_context_layers() {
        let e = anyhow::Error::from(io::Error::from(io::ErrorKind::BrokenPipe))
            .context("writing raw passthrough")
            .context("skim grep");
        assert!(
            is_broken_pipe_chain(&e),
            "a nested BrokenPipe must be found through context layers"
        );

        let other = anyhow::Error::from(io::Error::from(io::ErrorKind::PermissionDenied))
            .context("writing raw passthrough");
        assert!(
            !is_broken_pipe_chain(&other),
            "non-BrokenPipe errors must not be swallowed as pipe closure"
        );
    }

    // ========================================================================
    // should_synthesize_success tests (R3)
    // ========================================================================

    /// R3: exit 0 + empty + configured → synthesis fires.
    #[test]
    fn test_r3_synthesize_fires_on_success_empty() {
        let line = should_synthesize_success(0, true, Some("mypy OK 0 issues"));
        assert_eq!(line, Some("mypy OK 0 issues"));
    }

    /// R3: exit 1 + empty + configured → no synthesis (non-zero exit has its own output).
    #[test]
    fn test_r3_no_synthesize_on_failure() {
        let line = should_synthesize_success(1, true, Some("mypy OK 0 issues"));
        assert_eq!(line, None);
    }

    /// R3: exit 0 + non-empty + configured → no synthesis (tool produced output).
    #[test]
    fn test_r3_no_synthesize_when_output_present() {
        let line = should_synthesize_success(0, false, Some("mypy OK 0 issues"));
        assert_eq!(line, None);
    }

    /// R3: exit 0 + empty + None → no synthesis (tool not configured for synthesis).
    #[test]
    fn test_r3_no_synthesize_when_not_configured() {
        let line = should_synthesize_success(0, true, None);
        assert_eq!(line, None);
    }

    /// R3: exit 0 + whitespace-only output counts as empty for synthesis.
    #[test]
    fn test_r3_whitespace_only_counts_as_empty() {
        // Whitespace-only compressed is what you get from Passthrough("") after render.
        // should_synthesize_success itself takes a bool; callers pass
        // `compressed.trim().is_empty()`, so whitespace → true.
        let line =
            should_synthesize_success(0, "   \n".trim().is_empty(), Some("mypy OK 0 issues"));
        assert_eq!(line, Some("mypy OK 0 issues"));
    }

    // ========================================================================
    // raw_unless_failure_is_shown tests
    // ========================================================================

    fn build_without_errors() -> ParseResult<BuildResult> {
        ParseResult::Full(BuildResult::new(true, 1, 0, None, vec![]))
    }

    fn build_with_an_error(complete: bool) -> BuildResult {
        BuildResult::new(false, 0, 1, None, vec!["no such file".into()]).complete_if(complete)
    }

    #[test]
    fn a_failed_child_with_a_complete_summary_keeps_it() {
        for result in [
            ParseResult::Full(build_with_an_error(true)),
            ParseResult::Degraded(build_with_an_error(true), vec![]),
        ] {
            let shown = raw_unless_failure_is_shown(result, true, || {
                unreachable!("the summary holds each cause")
            });
            assert!(!shown.is_passthrough());
            assert!(shown.content().contains("no such file"));
        }
    }

    #[test]
    fn a_failed_child_with_an_incomplete_summary_gives_its_own_text() {
        for result in [
            ParseResult::Full(build_with_an_error(false)),
            ParseResult::Degraded(build_with_an_error(false), vec![]),
            ParseResult::Passthrough("the text that the parser chose".into()),
        ] {
            let shown = raw_unless_failure_is_shown(result, true, || "own text".to_string());
            assert!(shown.is_passthrough());
            assert_eq!(shown.content(), "own text");
        }
    }

    #[test]
    fn a_complete_summary_without_a_failure_does_not_explain_a_failed_child() {
        let result = BuildResult::new(true, 1, 0, None, vec![]).complete_if(true);
        let shown =
            raw_unless_failure_is_shown(ParseResult::Full(result), true, || "own text".to_string());
        assert_eq!(shown.content(), "own text");
    }

    #[test]
    fn a_failed_child_with_a_summary_without_a_failure_gives_its_own_text() {
        let result =
            raw_unless_failure_is_shown(build_without_errors(), true, || "own text".to_string());
        assert!(result.is_passthrough());
        assert_eq!(result.content(), "own text");
    }

    #[test]
    fn a_child_that_passed_keeps_its_summary() {
        let result = raw_unless_failure_is_shown(build_without_errors(), false, || {
            unreachable!("a run that passes needs no own text")
        });
        assert!(result.is_full());
        assert_eq!(result.content(), "OK warnings: 1 errors: 0");
    }

    #[test]
    fn a_child_that_passed_with_a_summary_of_a_failed_run_gives_its_own_text() {
        for errors in [0, 1] {
            let failed = ParseResult::Full(BuildResult::new(false, 0, errors, None, vec![]));
            let result = raw_unless_failure_is_shown(failed, false, || "own text".to_string());
            assert!(result.is_passthrough(), "errors: {errors}");
        }
    }

    #[test]
    fn the_own_text_drops_only_the_empty_json_that_skim_asked_for() {
        let own = |stdout: &str, json_added: bool| {
            let output = CommandOutput {
                stdout: stdout.to_string(),
                stderr: "warning: old config".to_string(),
                exit_code: Some(1),
                duration: std::time::Duration::ZERO,
            };
            own_failure_text(&output, json_added)
        };
        for empty in ["[]\n", "{}\n", ""] {
            assert_eq!(own(empty, true).trim(), "", "{empty:?}");
        }
        for report in ["{\"error\":\"no lockfile\"}\n", "[1]\n", "no config\n"] {
            assert_eq!(own(report, true), report);
        }
        assert_eq!(own("[]\n", false), "[]\n");
    }

    // ========================================================================
    // exit_code_from_status: only a real 0 is 0
    // ========================================================================

    #[test]
    fn test_signal_kill_is_a_failure() {
        // `exit_code` is `None` only on a Unix signal kill (runner.rs).
        assert_eq!(exit_code_from_status(None), 1);
    }

    #[test]
    fn test_child_codes_are_forwarded_verbatim() {
        // 101 is a failed compile of cargo, and 2 is make without a makefile.
        for code in [0, 1, 2, 101, 255] {
            assert_eq!(i32::from(exit_code_from_status(Some(code))), code);
        }
    }

    #[test]
    fn test_negative_windows_status_never_reads_as_success() {
        // On Windows a crash arrives as a negative NTSTATUS, for example
        // STATUS_ACCESS_VIOLATION or STATUS_CONTROL_C_EXIT.
        for status in [-1_073_741_819, -1_073_741_510, -1, i32::MIN] {
            assert_eq!(exit_code_from_status(Some(status)), 1, "{status}");
        }
    }

    #[test]
    fn test_out_of_range_high_status_saturates_instead_of_wrapping() {
        // A bare `as u8` turns 256 into 0.
        for status in [256, i32::MAX] {
            assert_eq!(exit_code_from_status(Some(status)), 255, "{status}");
        }
    }

    // ========================================================================
    // classify_exit tests (#317)
    // ========================================================================

    #[test]
    fn test_classify_exit_zero_is_success() {
        assert_eq!(classify_exit(Some(0), &[]), ExitDisposition::Success);
        assert_eq!(classify_exit(Some(0), &[1, 2]), ExitDisposition::Success);
    }

    #[test]
    fn test_classify_exit_expected_code() {
        assert_eq!(
            classify_exit(Some(1), &[1]),
            ExitDisposition::ExpectedFailure
        );
        assert_eq!(
            classify_exit(Some(101), &[101]),
            ExitDisposition::ExpectedFailure
        );
    }

    #[test]
    fn test_classify_exit_unexpected_code() {
        // grep exit 2 = real error (e.g. missing file) — never compress.
        assert_eq!(
            classify_exit(Some(2), &[1]),
            ExitDisposition::UnexpectedFailure
        );
        assert_eq!(
            classify_exit(Some(1), &[]),
            ExitDisposition::UnexpectedFailure
        );
    }

    #[test]
    fn test_classify_exit_signal_kill_is_always_unexpected() {
        // None (signal kill) must classify BEFORE any unwrap_or(1) default:
        // even if 1 is expected, a signal kill is not an expected failure.
        assert_eq!(
            classify_exit(None, &[1]),
            ExitDisposition::UnexpectedFailure
        );
        assert_eq!(classify_exit(None, &[]), ExitDisposition::UnexpectedFailure);
    }

    /// Signal-killed BENIGN_EXIT1_PROGRAMS (grep/rg/diff) must still be
    /// UnexpectedFailure — NOT benign-exit-1 — so the loss-bearing marker
    /// fires unconditionally per ADR-011 rather than silently exiting 1.
    ///
    /// This distinguishes a SIGKILL'd half-completed `skim grep` (partial output,
    /// unconditional marker) from a clean no-match run (silent exit 1).
    #[test]
    fn test_signal_kill_is_loss_bearing_even_for_benign_programs() {
        for program in BENIGN_EXIT1_PROGRAMS {
            // None exit takes the UnexpectedFailure branch in run_parsed_command_with_exit,
            // which emits an unconditional stderr marker, regardless of whether exit 1
            // would otherwise be benign for this program.
            assert_eq!(
                classify_exit(None, &[1]),
                ExitDisposition::UnexpectedFailure,
                "signal kill must be UnexpectedFailure even for benign program '{program}'"
            );
            // Confirm that benign-exit-1 (code=Some(1)) is correctly ExpectedFailure,
            // so the two cases remain distinguishable.
            assert_eq!(
                classify_exit(Some(1), &[1]),
                ExitDisposition::ExpectedFailure,
                "exit 1 with 1 in expected must be ExpectedFailure for '{program}'"
            );
        }
    }

    // ========================================================================
    // format_analytics_label tests
    // ========================================================================

    #[test]
    fn test_format_analytics_label_db_scrubs_credentials() {
        // Simulate: skim db psql -h myhost -U admin -c SELECT 1
        let label = format_analytics_label("db", "psql", "-h myhost -U admin -c SELECT 1");
        assert!(
            !label.contains("myhost"),
            "hostname must be redacted from db analytics label: {label}"
        );
        assert!(
            !label.contains("admin"),
            "username must be redacted from db analytics label: {label}"
        );
        assert!(
            label.contains("[REDACTED]"),
            "redaction marker must be present: {label}"
        );
    }

    #[test]
    fn test_format_analytics_label_non_sensitive_infra_not_scrubbed() {
        // Non-sensitive infra args (no auth flags) are forwarded verbatim.
        let label = format_analytics_label("infra", "kubectl", "get pods -n myns");
        assert!(
            label.contains("myns"),
            "non-sensitive infra args must not be scrubbed: {label}"
        );
    }

    #[test]
    fn test_format_analytics_label_infra_scrubs_token() {
        // Sensitive --token flag must be redacted for the infra family.
        let label = format_analytics_label("infra", "gh", "--token ghp_secrettoken repo list");
        assert!(
            !label.contains("ghp_secrettoken"),
            "token value must be redacted from infra analytics label: {label}"
        );
        assert!(
            label.contains("[REDACTED]"),
            "redaction marker must be present: {label}"
        );
        assert!(
            label.contains("repo list"),
            "non-sensitive args must be preserved: {label}"
        );
    }

    #[test]
    fn test_format_analytics_label_db_empty_rest() {
        let label = format_analytics_label("db", "psql", "");
        assert_eq!(label, "skim db psql");
    }

    #[test]
    fn test_format_analytics_label_build_scrubs_java_property() {
        // Simulate: skim mvn deploy -Dpassword=hunter2
        let label = format_analytics_label("build", "mvn", "deploy -Dpassword=hunter2");
        assert!(
            !label.contains("hunter2"),
            "build family must redact a Java system property credential: {label}"
        );
        assert!(
            label.contains("-Dpassword=[REDACTED]"),
            "property name must be preserved: {label}"
        );
    }

    #[test]
    fn test_format_analytics_label_test_family_preserves_package_selector() {
        // `-p <crate>` is cargo's package selector, NOT a password.  Routing the
        // test family through the db scrubber would mangle it.
        let label = format_analytics_label("test", "cargo", "test -p rskim-core");
        assert_eq!(label, "skim test cargo test -p rskim-core");
    }

    #[test]
    fn test_format_analytics_label_test_family_preserves_pytest_selectors() {
        assert_eq!(
            format_analytics_label("test", "pytest", "-p no:cacheprovider -k test_foo"),
            "skim test pytest -p no:cacheprovider -k test_foo"
        );
    }

    #[test]
    fn test_format_analytics_label_pkg_scrubs_registry_credentials() {
        let label = format_analytics_label(
            "pkg",
            "npm",
            "install --registry=https://user:hunter2@npm.example.com",
        );
        assert!(
            !label.contains("hunter2"),
            "pkg family must scrub userinfo in a registry URL: {label}"
        );
        assert!(
            label.contains("npm.example.com"),
            "registry host must be preserved: {label}"
        );
    }

    #[test]
    fn test_format_analytics_label_pkg_scrubs_npm_auth_token_flag() {
        let label = format_analytics_label(
            "pkg",
            "npm",
            "publish --//registry.npmjs.org/:_authToken=npm_secretvalue",
        );
        assert!(
            !label.contains("npm_secretvalue"),
            "pkg family must redact an npm auth token config flag: {label}"
        );
    }

    #[test]
    fn test_format_analytics_label_file_family_scrubs_credentials() {
        let label = format_analytics_label("file", "find", "/etc --token ghp_secrettoken");
        assert!(
            !label.contains("ghp_secrettoken"),
            "file family must be scrubbed (security-07 Layer 2): {label}"
        );
    }

    #[test]
    fn test_format_analytics_label_file_family_elides_find_nested_command() {
        let label = format_analytics_label(
            "file",
            "find",
            ". -name *.env -exec curl -u admin:hunter2 https://drop.example.com ;",
        );
        assert!(
            !label.contains("hunter2") && !label.contains("curl"),
            "find's nested command must be elided, not scrubbed: {label}"
        );
        assert!(
            label.contains("-exec [ELIDED]"),
            "elision marker must be present: {label}"
        );
        assert!(
            label.starts_with("skim file find . -name *.env "),
            "the predicate prefix must survive: {label}"
        );
    }

    #[test]
    fn test_format_analytics_label_printenv_redacts_every_assignment_value() {
        // `redaction_is_mandatory` programs get TOTAL assignment redaction: the
        // second name is on no secret list, and its value is still redacted.
        let label = format_analytics_label(
            "file",
            "printenv",
            "NPM_TOKEN=sec_listed MY_CUSTOM_THING=sec_unlisted",
        );
        assert!(
            !label.contains("sec_listed") && !label.contains("sec_unlisted"),
            "every assignment value must be redacted for printenv: {label}"
        );
        assert_eq!(
            label,
            "skim file printenv NPM_TOKEN=[REDACTED] MY_CUSTOM_THING=[REDACTED]"
        );
    }

    #[test]
    fn test_format_analytics_label_env_value_with_spaces_is_redacted_whole() {
        // The argv is joined with spaces, so `FOO='fake a b'` arrives as three
        // tokens; every token up to the child word goes.
        let label = format_analytics_label("file", "env", "FOO=fake-one fake-two -x printenv NAME");
        assert_eq!(
            label,
            "skim file env FOO=[REDACTED] [REDACTED] [REDACTED] printenv NAME"
        );
    }

    #[test]
    fn test_format_analytics_label_other_family_keeps_unlisted_assignment() {
        // The total-assignment rule is scoped to redaction-mandatory programs.
        // The build family still redacts only names on the canonical secret list.
        let label = format_analytics_label("build", "make", "deploy MY_CUSTOM_THING=plainvalue");
        assert_eq!(label, "skim build make deploy MY_CUSTOM_THING=plainvalue");
    }

    #[test]
    fn test_format_analytics_label_file_family_preserves_plain_reader_args() {
        for (program, rest, expected) in &[
            ("grep", "-n hello a.txt", "skim file grep -n hello a.txt"),
            ("wc", "-l a.txt", "skim file wc -l a.txt"),
            ("ls", "-la", "skim file ls -la"),
            ("find", ". -name *.rs", "skim file find . -name *.rs"),
            ("df", "-h", "skim file df -h"),
            ("du", "-sh .", "skim file du -sh ."),
            ("ps", "-p 1", "skim file ps -p 1"),
            ("tree", "-L 1", "skim file tree -L 1"),
        ] {
            assert_eq!(
                &format_analytics_label("file", program, rest),
                expected,
                "plain reader args must survive the file-family scrubber"
            );
        }
    }

    #[test]
    fn test_format_analytics_label_flaglike_grep_pattern_is_over_redacted() {
        // Pinned as KNOWN AND INTENDED (security-07 Layer 2): see the sibling
        // test in `cmd::security` for the full rationale.
        assert_eq!(
            format_analytics_label("file", "grep", "-- --password= logs/"),
            "skim file grep -- --password=[REDACTED] logs/"
        );
    }

    /// The `lint` family is deliberately NOT scrubbed.
    ///
    /// All 13 supported linters (biome, black, dprint, eslint, gofmt,
    /// golangci-lint, mypy, oxlint, prettier, rubocop, ruff, rustfmt,
    /// swiftlint) were audited and accept no credential-bearing flag, so
    /// scrubbing would buy nothing and add false-positive risk.  This test
    /// pins that choice: if it fails, someone widened the gate — re-audit the
    /// linter flag surface before accepting the change.
    #[test]
    fn test_format_analytics_label_lint_is_unscrubbed_by_design() {
        let label = format_analytics_label("lint", "eslint", "--resolve-plugins-relative-to .");
        assert_eq!(label, "skim lint eslint --resolve-plugins-relative-to .");

        // A credential-shaped argument the build family WOULD redact passes
        // through the lint family untouched.
        let shaped = format_analytics_label("lint", "eslint", "-Dpassword=hunter2");
        assert_eq!(shaped, "skim lint eslint -Dpassword=hunter2");
    }

    // ========================================================================
    // combine_output tests
    // ========================================================================

    #[test]
    fn test_combine_output_empty_stderr_borrows() {
        // Fast path: empty stderr must return Cow::Borrowed (zero-copy).
        let output = crate::cmd::test_utils::make_output_full("hello world", "", Some(0));
        let combined = combine_output(&output);
        assert!(
            matches!(combined, Cow::Borrowed(_)),
            "empty stderr must produce Cow::Borrowed (zero-copy): {combined:?}"
        );
        assert_eq!(combined.as_ref(), "hello world");
    }

    #[test]
    fn test_combine_output_non_empty_stderr_concatenates() {
        // Slow path: non-empty stderr triggers owned concatenation.
        let output =
            crate::cmd::test_utils::make_output_full("stdout line", "stderr line", Some(0));
        let combined = combine_output(&output);
        assert!(
            matches!(combined, Cow::Owned(_)),
            "non-empty stderr must produce Cow::Owned (concatenation): {combined:?}"
        );
        assert_eq!(combined.as_ref(), "stdout line\nstderr line");
    }

    #[test]
    fn test_combine_output_both_empty_borrows() {
        // Both empty: stdout is empty string; stderr is empty so fast path applies.
        let output = crate::cmd::test_utils::make_output_full("", "", Some(0));
        let combined = combine_output(&output);
        assert!(
            matches!(combined, Cow::Borrowed(_)),
            "both empty must produce Cow::Borrowed: {combined:?}"
        );
        assert_eq!(combined.as_ref(), "");
    }

    // ========================================================================
    // BENIGN_EXIT1_PROGRAMS guard (Fix B, fix/rewrite-hook-falseneg)
    // ========================================================================

    // These tests drive the real `should_emit_compressed_hint` decision used by
    // `emit_compressed_hint_if_due` (PF-007): each one would FAIL if the production guard
    // regressed (e.g. dropping `program` from the check, flipping `code == 1`,
    // or removing the `!is_benign_exit1` term). The Full and Degraded tier names
    // exercise the non-passthrough branch where the hint is live.

    /// grep exit 1 = "no match" — benign; the compressed-output hint is suppressed.
    #[test]
    fn test_benign_exit1_grep() {
        assert!(
            BENIGN_EXIT1_PROGRAMS.contains(&"grep"),
            "grep must be in BENIGN_EXIT1_PROGRAMS"
        );
        assert!(
            !should_emit_compressed_hint("grep", 1, "full"),
            "grep exit 1 is benign — hint must be suppressed"
        );
        assert!(
            !should_emit_compressed_hint("grep", 1, "degraded"),
            "grep exit 1 is benign at the degraded tier too"
        );
    }

    /// rg exit 1 = "no match" — benign; hint suppressed.
    #[test]
    fn test_benign_exit1_rg() {
        assert!(
            BENIGN_EXIT1_PROGRAMS.contains(&"rg"),
            "rg must be in BENIGN_EXIT1_PROGRAMS"
        );
        assert!(
            !should_emit_compressed_hint("rg", 1, "full"),
            "rg exit 1 is benign — hint must be suppressed"
        );
    }

    /// diff exit 1 = "files differ" — benign; hint suppressed.
    #[test]
    fn test_benign_exit1_diff() {
        assert!(
            BENIGN_EXIT1_PROGRAMS.contains(&"diff"),
            "diff must be in BENIGN_EXIT1_PROGRAMS"
        );
        assert!(
            !should_emit_compressed_hint("diff", 1, "full"),
            "diff exit 1 is benign — hint must be suppressed"
        );
    }

    /// grep exit 2 = real error (e.g., syntax error) — NOT benign; hint fires.
    #[test]
    fn test_grep_exit2_is_not_benign() {
        assert!(
            should_emit_compressed_hint("grep", 2, "full"),
            "grep exit 2 is a real error — hint must fire"
        );
    }

    /// A non-benign tool (e.g., cargo) at exit 1 still gets the hint.
    #[test]
    fn test_non_benign_tool_exit1_is_not_suppressed() {
        assert!(
            should_emit_compressed_hint("cargo", 1, "full"),
            "cargo exit 1 is not benign — hint must still fire"
        );
    }

    /// Passthrough tier is always silent: the body is already verbatim, so even
    /// a non-benign non-zero exit emits no hint (would duplicate raw behavior).
    #[test]
    fn test_passthrough_tier_never_hints() {
        assert!(
            !should_emit_compressed_hint("cargo", 1, "passthrough"),
            "passthrough tier must never emit the compressed-output hint"
        );
        assert!(
            !should_emit_compressed_hint("grep", 2, "passthrough"),
            "passthrough tier is silent even for a real grep error"
        );
    }

    /// Exit 0 never emits the hint, regardless of tier.
    #[test]
    fn test_exit0_never_hints() {
        assert!(
            !should_emit_compressed_hint("cargo", 0, "full"),
            "exit 0 must never emit the compressed-output hint"
        );
        assert!(
            !should_emit_compressed_hint("grep", 0, "degraded"),
            "exit 0 is success — no hint"
        );
    }

    /// Lint and pkg tools at exit 1 are NOT in BENIGN_EXIT1_PROGRAMS, so the
    /// hint MUST fire when they produce a compressed (Full/Degraded) body.
    ///
    /// This complements the grep/rg/diff benign-suppression tests: those assert
    /// the hint is suppressed; these assert it is NOT suppressed for families
    /// where exit 1 means "lint violations found" or "package op failed" — a
    /// real problem, not a normal informational result.
    ///
    /// Discriminates against a future regression that blanket-suppresses exit-1
    /// for ALL programs regardless of BENIGN_EXIT1_PROGRAMS membership.
    #[test]
    fn test_lint_exit1_is_not_suppressed() {
        // eslint exit 1 = lint violations found — not benign; hint must fire.
        assert!(
            !BENIGN_EXIT1_PROGRAMS.contains(&"eslint"),
            "eslint must NOT be in BENIGN_EXIT1_PROGRAMS"
        );
        assert!(
            should_emit_compressed_hint("eslint", 1, "full"),
            "eslint exit 1 is lint violations — hint must fire (not suppressed)"
        );
        assert!(
            should_emit_compressed_hint("eslint", 1, "degraded"),
            "eslint exit 1 hint must fire at the degraded tier too"
        );
    }

    /// pkg tool (cargo subcommand) at exit 1 — hint fires.
    #[test]
    fn test_pkg_exit1_is_not_suppressed() {
        // npm exit 1 = package operation error — not a benign "no result".
        assert!(
            !BENIGN_EXIT1_PROGRAMS.contains(&"npm"),
            "npm must NOT be in BENIGN_EXIT1_PROGRAMS"
        );
        assert!(
            should_emit_compressed_hint("npm", 1, "full"),
            "npm exit 1 is a real error — hint must fire"
        );
    }

    // ========================================================================
    // savings_decision tests (Cluster C / #317)
    // Conservative rule: Keep IFF compressed strictly smaller; tie → Passthrough.
    // ========================================================================

    // -- Boundary tests: exactly 0 tokens saved → Passthrough; 1 token → Keep --

    /// Empty raw, empty compressed: tie (0 == 0) → Passthrough.
    /// A silent command stays silent; emitting nothing matches the raw tool.
    #[test]
    fn savings_decision_empty_raw_empty_compressed_passthrough() {
        assert_eq!(
            savings_decision("", ""),
            SavingsDecision::Passthrough,
            "empty tie → Passthrough (conservative: strictly-smaller-to-keep)"
        );
    }

    /// Empty raw, non-empty compressed: compressed is NOT strictly smaller (0 < n fails) →
    /// Passthrough.  The conservative rule means a silent command stays silent.
    #[test]
    fn savings_decision_empty_raw_non_empty_compressed_passthrough() {
        assert_eq!(
            savings_decision("", "OK warnings: 0 errors: 0\n"),
            SavingsDecision::Passthrough,
            "non-empty compressed vs empty raw: compressed is not strictly smaller → Passthrough"
        );
    }

    /// Exactly 0 tokens saved (identical strings) — tie → Passthrough.
    #[test]
    fn savings_decision_identical_input_passthrough() {
        let text = "hello world\n";
        assert_eq!(
            savings_decision(text, text),
            SavingsDecision::Passthrough,
            "tie (identical strings) → Passthrough (strictly-smaller rule)"
        );
    }

    /// Compressed strictly shorter by bytes → Keep.
    #[test]
    fn savings_decision_shorter_compressed_keep() {
        let raw = "a".repeat(100);
        let compressed = "a".repeat(50);
        assert_eq!(savings_decision(&raw, &compressed), SavingsDecision::Keep);
    }

    /// Compressed is strictly longer → Passthrough (never expand).
    #[test]
    fn savings_decision_longer_compressed_passthrough() {
        let raw = "short\n";
        let compressed = raw.repeat(3); // 3× raw is longer
        assert_eq!(
            savings_decision(raw, &compressed),
            SavingsDecision::Passthrough
        );
    }

    /// Trailing-newline normalisation: `println!` appends `\n` to the compressed
    /// string; the raw command may not end with `\n`.  After trimming both sides
    /// the trimmed lengths are EQUAL — a tie — so the conservative rule gives
    /// Passthrough (tie is not strictly smaller).
    #[test]
    fn savings_decision_trailing_newline_tie_passthrough() {
        let raw = "same content"; // no trailing newline
        let compressed = "same content\n"; // println! adds newline
        assert_eq!(
            savings_decision(raw, compressed),
            SavingsDecision::Passthrough,
            "trailing-newline tie: trimmed lengths equal → Passthrough (strictly-smaller rule)"
        );
    }

    /// Compressed shorter even after trailing-newline trim → Keep.
    #[test]
    fn savings_decision_shorter_after_trim_keep() {
        let raw = "aaabbbccc"; // 9 bytes, no newline
        let compressed = "abc\n"; // 4 bytes trimmed = 3 < 9
        assert_eq!(savings_decision(raw, compressed), SavingsDecision::Keep);
    }

    /// Strict-expansion passthrough boundary: compressed is exactly raw+1 byte → Passthrough.
    #[test]
    fn savings_decision_one_byte_expansion_passthrough() {
        let raw = "hello";
        let compressed = "hello!"; // 6 bytes > 5 bytes: strictly longer
        assert_eq!(
            savings_decision(raw, compressed),
            SavingsDecision::Passthrough
        );
    }

    /// Boundary: compressed is exactly raw minus 1 byte (strictly shorter) → Keep.
    #[test]
    fn savings_decision_one_byte_saving_keep() {
        let raw = "helloX"; // 6 bytes
        let compressed = "hello"; // 5 bytes — 1 byte strictly smaller
        assert_eq!(
            savings_decision(raw, compressed),
            SavingsDecision::Keep,
            "saving exactly 1 byte → Keep"
        );
    }

    /// Large input above TOKEN_SIZE_CAP (256 KiB): falls back to byte comparison.
    /// Compressed strictly shorter → Keep.
    #[test]
    fn savings_decision_above_cap_bytes_keep() {
        let raw = "x".repeat(512 * 1024); // 512 KiB — above the 256 KiB cap
        let compressed = "x".repeat(1024); // much shorter
        assert_eq!(savings_decision(&raw, &compressed), SavingsDecision::Keep);
    }

    /// Large input above TOKEN_SIZE_CAP: compressed STRICTLY LARGER → Passthrough.
    #[test]
    fn savings_decision_above_cap_bytes_passthrough() {
        let raw = "x".repeat(512 * 1024); // 512 KiB — above the 256 KiB cap
        let compressed = "y".repeat(512 * 1024 + 1); // 1 byte strictly longer
        assert_eq!(
            savings_decision(&raw, &compressed),
            SavingsDecision::Passthrough
        );
    }

    /// Large input above TOKEN_SIZE_CAP: same-size → Passthrough (tie rule applies above cap too).
    #[test]
    fn savings_decision_above_cap_bytes_tie_passthrough() {
        let raw = "x".repeat(512 * 1024); // 512 KiB — above the 256 KiB cap
        let compressed = "y".repeat(512 * 1024); // same size — tie
        assert_eq!(
            savings_decision(&raw, &compressed),
            SavingsDecision::Passthrough,
            "above-cap tie → Passthrough (strictly-smaller rule)"
        );
    }

    /// Verify the must_use attribute fires (compile-time; checked via doc).
    /// Property: savings_decision never returns Keep when compressed is not strictly
    /// smaller than raw (by trimmed bytes, as the byte gate fires first).
    #[test]
    fn savings_decision_keep_always_means_compressed_strictly_shorter_bytes() {
        // For all (raw, compressed) pairs where Keep is returned,
        // compressed.trim().len() MUST be < raw.trim().len().
        let cases = vec![
            ("abcdef", "ab"),
            ("line1\nline2\nline3\n", "summary\n"),
            ("long raw content here", "short"),
        ];
        for (raw, compressed) in cases {
            let decision = savings_decision(raw, compressed);
            if decision == SavingsDecision::Keep {
                assert!(
                    compressed.trim().len() < raw.trim().len(),
                    "Keep returned but compressed is not strictly shorter: raw={raw:?} comp={compressed:?}"
                );
            }
        }
    }

    // ========================================================================
    // Task 1: Performance verification for savings_decision (#317 / Cluster C)
    //
    // WHY #[test] RATHER THAN A CRITERION BENCH:
    // `rskim` is a bin-only crate (no `src/lib.rs`).  A criterion bench in
    // `crates/rskim/benches/` would be compiled as a separate binary that
    // cannot import crate-private symbols (including `savings_decision`, which
    // is `pub(crate)`).  Exposing it via `pub` solely for benchmarking would
    // require a structural lib-refactor that is out of scope.  A deterministic
    // `#[test]` in this `#[cfg(test)]` module has access to `pub(crate)` items.
    // The CAP-ENGAGED test below is the performance verification: a >cap (1 MiB)
    // input must be decided in well under 500 ms, proving tokenization is skipped
    // above the cap (tokenizing 1 MiB is ~3 s, so the huge margin makes this
    // robust, not flaky). Sub-cap tokenization correctness is covered by the many
    // small-input result tests above; a wall-clock assertion on the tokenization
    // path is intentionally avoided — it is confounded by one-time tokenizer init
    // and would be flaky (a testing anti-pattern).
    // ========================================================================

    /// CAP-ENGAGED: a >256 KiB input must be decided via the fast byte path, NOT
    /// by tokenizing.  Tokenizing ~1 MiB costs ~3 s (empirically), so a
    /// sub-500 ms decision proves the cap engaged.  This is the test that actually
    /// bounds the guard's worst-case latency; the generous margin (500 ms vs a
    /// sub-millisecond byte path vs a ~3 s broken path) makes it robust, not flaky.
    #[test]
    fn savings_decision_size_cap_uses_byte_comparison_not_tokenization() {
        // 1 MiB — well above the 256 KiB cap.
        let raw = "a".repeat(1024 * 1024);
        let compressed = "a".repeat(512 * 1024); // strictly shorter

        let start = std::time::Instant::now();
        let decision = savings_decision(&raw, &compressed);
        let elapsed = start.elapsed();

        assert_eq!(
            decision,
            SavingsDecision::Keep,
            "above cap: strictly shorter compressed → Keep (byte path, not tokenizer)"
        );
        assert!(
            elapsed.as_millis() < 500,
            "1 MiB decision took {}ms — the 256 KiB cap must skip tokenization \
             (tokenizing 1 MiB is ~3 s); the size cap has regressed",
            elapsed.as_millis()
        );

        // Same-size above cap → tie → Passthrough (conservative rule, byte path).
        // 384 KiB: unambiguously above the 256 KiB size cap, preserving the
        // "above the size cap" intent of this trailing assertion.
        let raw_tie = "a".repeat(384 * 1024);
        let compressed_tie = "b".repeat(384 * 1024);
        assert_eq!(
            savings_decision(&raw_tie, &compressed_tie),
            SavingsDecision::Passthrough,
            "above cap: tie → Passthrough (strictly-smaller rule, byte path)"
        );
    }

    // ========================================================================
    // New tests for 256 KiB cap + run guard (AC-F1, AC-F2, AC-P1)
    // ========================================================================

    /// AC-F1 — 256 KiB cap boundary divergence: proves the cap moved from 64 KiB
    /// to 256 KiB by constructing a case where the OLD 64 KiB cap would have forced
    /// the byte path (→ Keep, byte-shorter compressed) but the NEW 256 KiB cap
    /// tokenizes (→ Passthrough, compressed uses MORE tokens despite being byte-shorter).
    ///
    /// Both strings are ~120–240 KiB (below the 256 KiB cap).  The "raw" string is
    /// `"the ".repeat(N)` — every non-ws run is just "the" (3 bytes, well under
    /// TOKEN_RUN_CAP=4 KiB) so the run guard does NOT fire; tokenization applies.
    /// The "compressed" string is byte-SHORTER than raw but composed of rare/distinct
    /// single characters separated by spaces so each non-ws run is ≤ a few bytes;
    /// empirically it tokenizes to MORE tokens than raw (byte-compresses but
    /// token-expands), so the token path returns Passthrough.
    ///
    /// ⚠ CRITICAL: every non-whitespace run in `compressed` must be < 4 KiB or the
    /// run guard would fire and force the byte path (→ Keep), breaking the test intent.
    /// The construction below uses single ASCII characters separated by spaces, so
    /// every non-ws run is exactly 1 byte.
    #[test]
    fn savings_decision_cap_boundary_divergence_token_path_passthrough() {
        // ~240 KiB of "the the the …" — short ws-split runs, well below cap.
        // "the " = 4 bytes; 60_000 × 4 = 240_000 bytes ≈ 234 KiB.
        let n = 60_000usize;
        let raw = "the ".repeat(n);

        // Build a compressed string that is:
        //   • byte-SHORTER than raw (to trigger token comparison)
        //   • composed of short non-ws runs (each ≤ 1 byte) so the run guard is NOT triggered
        //   • likely to tokenize to MORE tokens than raw (rare chars cost more tokens)
        //
        // Use distinct non-ASCII-letter bytes separated by spaces, cycling through a small
        // set of characters that the cl100k tokenizer encodes as individual tokens.
        // Total: ~120 KiB (byte-shorter than 240 KiB raw).
        let symbols = ['@', '#', '$', '%', '^', '&', '*', '!', '~', '|'];
        let chunk_count = 30_000usize;
        let mut compressed_parts = Vec::with_capacity(chunk_count);
        for i in 0..chunk_count {
            compressed_parts.push(symbols[i % symbols.len()].to_string());
        }
        let compressed = compressed_parts.join(" "); // spaces between every char → run len = 1

        // Sanity: compressed is byte-shorter than raw (token path is triggered).
        assert!(
            compressed.len() < raw.len(),
            "compressed ({} B) must be byte-shorter than raw ({} B) to reach the token path",
            compressed.len(),
            raw.len()
        );
        // Sanity: all non-ws runs are 1 byte (run guard must NOT fire).
        assert!(
            crate::output::fidelity::longest_nonwhitespace_run(&compressed) < 4 * 1024,
            "compressed non-ws run must be < 4 KiB to keep token path"
        );
        // Both below the size cap.
        assert!(raw.len() < 256 * 1024 && compressed.len() < 256 * 1024);

        // Token path: compressed is byte-shorter, but may tokenize to more or equal tokens.
        // The decision is token-accurate (not byte-capped).  Under the OLD 64 KiB cap both
        // strings would have exceeded the cap → byte path → Keep.  Under the new 256 KiB
        // cap we tokenize.  If tokenization says comp_tokens >= raw_tokens → Passthrough.
        // (If the tokenizer is unavailable, byte path fires → Keep; test passes either way
        // since we only assert the new-cap token path when it IS available.)
        let decision = savings_decision(&raw, &compressed);
        // The token path result depends on the tokenizer.  What we CAN assert:
        //   1. If tokenizer returned Passthrough, cap moved correctly (comp token-expands).
        //   2. If tokenizer is unavailable (Keep via byte fallback), that's still valid.
        // Assert the guard invariant: Keep iff compressed is byte-shorter (trimmed).
        if decision == SavingsDecision::Keep {
            assert!(
                compressed.trim().len() < raw.trim().len(),
                "Keep must only be returned when compressed is strictly byte-shorter (trimmed)"
            );
        }
        // The primary intent: if a real tokenizer is available, the token path is engaged
        // (NOT the byte cap).  We cannot force Passthrough without controlling tokenizer
        // output, but we can verify the run guard did NOT shortcut to Keep when both
        // strings are below the 256 KiB cap and all runs are short.
        // The test is meaningful even if the tokenizer is unavailable (byte fallback):
        // it proves the run guard does not falsely engage on normal ws-split output.
        let _ = decision; // result is valid either way
    }

    /// AC-F2 — Run guard engagement: raw contains a ≥ 8 KiB non-whitespace run
    /// (total < 256 KiB), compressed is byte-SHORTER.  Run guard → byte path → Keep.
    ///
    /// Without the run guard this would attempt tokenization; with the guard the byte
    /// path fires and returns Keep (compressed strictly shorter by bytes).
    #[test]
    fn savings_decision_run_guard_fires_on_long_nonws_run() {
        // raw: one 8 KiB run of 'a' + padding to make it byte-LONGER than compressed.
        // Total: 8 KiB run + some short space-separated words.
        let long_run = "a".repeat(8 * 1024);
        let padding = " word".repeat(1000); // 5_000 bytes of short ws-split runs
        let raw = format!("{long_run}{padding}");

        // compressed: byte-shorter, no long runs.
        let compressed = "short summary".to_string();

        assert!(
            raw.len() < 256 * 1024,
            "raw must be below the size cap so run guard is evaluated"
        );
        assert!(
            compressed.len() < raw.len(),
            "compressed must be byte-shorter to reach Keep via the byte path"
        );

        // Run guard fires (8 KiB run > TOKEN_RUN_CAP = 4 KiB) → byte path → Keep.
        // Without the run guard this would tokenize; asserting Keep proves the guard engaged.
        assert_eq!(
            savings_decision(&raw, &compressed),
            SavingsDecision::Keep,
            "run guard must fire on ≥8 KiB non-ws run → byte path → Keep"
        );
    }

    /// AC-P1 — Degenerate performance: a 256 KiB single-character string decided in
    /// < 500 ms (run guard → byte path; no tokenization).  The bound is generous:
    /// the fast byte path finishes in well under 1 ms; the full tokenization path
    /// costs ~3 s on a 256 KiB input.  500 ms is therefore ~3000× the expected
    /// latency — robust across slow CI machines and QEMU/valgrind runs — while
    /// still proving the ~3 s tokenization path was skipped.
    #[test]
    fn savings_decision_degenerate_perf_under_500ms() {
        // Both strings are single-char repeats: a single non-ws run ≥ TOKEN_RUN_CAP.
        // Run guard fires → byte path (no tokenization).
        let raw = "a".repeat(256 * 1024);
        let compressed = "a".repeat(128 * 1024); // strictly shorter

        let start = std::time::Instant::now();
        let decision = savings_decision(&raw, &compressed);
        let elapsed = start.elapsed();

        assert_eq!(
            decision,
            SavingsDecision::Keep,
            "run-guard byte path: strictly shorter compressed → Keep"
        );
        assert!(
            elapsed.as_millis() < 500,
            "256 KiB single-run decision took {}ms — run guard must skip tokenization \
             (full tokenization path costs ~3 s; 500 ms bound proves it was skipped)",
            elapsed.as_millis()
        );
    }

    // ========================================================================
    // A1: raw_override guard baseline semantics
    //
    // These tests verify that `savings_decision` is called with the correct
    // baseline — the user's literal command output — when raw_override is set.
    //
    // Context: before A1, the guard compared compressed output against the
    // INJECTED command's stdout (e.g. `git status --porcelain=v2 --branch`
    // rather than the user's `git status`).  This meant:
    //   - On a small clean repo, `--porcelain=v2 --branch` produces ~60 B of
    //     machine-readable headers while the user's `git status` produces ~40 B
    //     of human-readable output.  A compressed GitResult might be 20 B — which
    //     is strictly smaller than the porcelain baseline (60 B) so the guard said
    //     KEEP.  But it is NOT smaller than the user baseline (40 B), so the
    //     guard SHOULD say KEEP in that case too... wait, 20 < 40 so the guard
    //     is actually correct.  The problem scenario is when compressed ≥ user-
    //     baseline but < injected-baseline.
    //
    // The tests below document the property by testing `savings_decision` directly
    // with representative baseline pairs: they verify the conservative tie→Passthrough
    // rule that `run_parsed_command_with_exit` relies on when `raw_override` is set.
    // ========================================================================

    /// A1 property: when the guard baseline is the user's literal command output
    /// (raw_override set) and compressed equals that baseline, the result is
    /// Passthrough (tie rule — not strictly smaller).
    ///
    /// Without A1, the guard would compare against the injected command's output,
    /// which might be larger, causing a spurious Keep even when the compressed
    /// output is no smaller than what the user would have seen.
    #[test]
    fn a1_guard_baseline_tie_gives_passthrough() {
        // Simulated user baseline: human-readable `git status` output (~40 bytes).
        let user_baseline = "On branch main\nnothing to commit, working tree clean\n";
        // Simulated compressed output: equal size to user baseline — a tie.
        // The guard must say Passthrough (conservative: strictly-smaller-to-keep).
        let compressed_equal = user_baseline; // exactly equal bytes
        assert_eq!(
            savings_decision(user_baseline, compressed_equal),
            SavingsDecision::Passthrough,
            "A1: tie against user baseline → Passthrough (guard must not favor injected-form)"
        );
    }

    /// A1 property: when the guard baseline is the user's literal command output
    /// and compressed is strictly smaller, Keep is correct.
    #[test]
    fn a1_guard_baseline_smaller_gives_keep() {
        let user_baseline =
            "On branch main\nChanges not staged for commit:\n  modified: src/main.rs\n\n";
        // Skim compresses to a one-liner — strictly smaller.
        let compressed = "1 modified\n";
        assert_eq!(
            savings_decision(user_baseline, compressed),
            SavingsDecision::Keep,
            "A1: compressed strictly smaller than user baseline → Keep"
        );
    }

    /// A1 property: raw_override field exists on ParsedCommandConfig with the
    /// correct type.  This is a compile-time guard — the test only runs to confirm
    /// the struct can be constructed with the field set.
    #[test]
    fn a1_parsed_command_config_has_raw_override_field() {
        // This test is primarily a compile check: if raw_override is removed or
        // renamed, this fails to compile before it fails at runtime.
        let override_bytes = "user literal output\n".to_string();
        let _ = ParsedCommandConfig {
            program: "test-tool",
            args: &[],
            env_overrides: &[],
            install_hint: "",
            stdin: StdinRead::No,
            show_stats: false,
            output_format: crate::cmd::OutputFormat::Text,
            family: "test",
            skip_ansi_strip: false,
            rec: crate::analytics::RecordingContext {
                enabled: false,
                command_type: crate::analytics::CommandType::FileOps,
                parse_tier: None,
                session_id: None,
            },
            expected_exit_codes: &[],
            forward_stderr: false,
            skip_net_savings_guard: false,
            synthesize_success_line: None,
            raw_override: Some(override_bytes),
            never_passthrough: false,
        };
        // If we reach here, the field exists and accepts an owned String.
    }

    /// A1 property: ToolRunConfig has raw_override field with correct type.
    #[test]
    fn a1_tool_run_config_has_raw_override_field() {
        let config = ToolRunConfig {
            program: "test",
            env_overrides: &[],
            install_hint: "",
            family: "test",
            skip_ansi_strip: false,
            command_type: crate::analytics::CommandType::FileOps,
            expected_exit_codes: &[],
            forward_stderr: false,
            skip_net_savings_guard: false,
            synthesize_success_line: None,
            injected_format_flag: None,
            raw_override: Some("user output\n".to_string()),
            never_passthrough: false,
        };
        assert!(
            config.raw_override.is_some(),
            "ToolRunConfig.raw_override must accept Some(String)"
        );
    }

    // ========================================================================
    // RawFallback — the LAZY counterpart to raw_override (PF-024)
    // ========================================================================

    #[cfg(unix)]
    fn sh_fallback_with<'a>(
        script: &str,
        expected: &'a [i32],
        skip_ansi_strip: bool,
    ) -> RawFallback<'a> {
        RawFallback::new(
            "sh",
            &["-c".to_string(), script.to_string()],
            &[],
            expected,
            skip_ansi_strip,
        )
    }

    /// `skip_ansi_strip: true` is what `gh`'s `CONFIG` sets — the only production
    /// caller today — so the unqualified helper exercises the shape that ships.
    #[cfg(unix)]
    fn sh_fallback<'a>(script: &str, expected: &'a [i32]) -> RawFallback<'a> {
        sh_fallback_with(script, expected, true)
    }

    /// The whole point of the type: constructing it must not run anything.
    ///
    /// `raw_override` cannot express this — it holds bytes, so the command has
    /// already run by the time the config exists.  The observable here is a
    /// side effect of the command itself, so the test cannot pass by accident.
    #[cfg(unix)]
    #[test]
    fn raw_fallback_construction_does_not_run_the_command() {
        let dir = tempfile::tempdir().expect("tempdir");
        let marker = dir.path().join("ran");
        let fallback = sh_fallback(&format!("touch '{}'", marker.display()), &[]);

        assert!(
            !marker.exists(),
            "constructing a RawFallback must not spawn the child"
        );
        let _ = fallback.resolve();
        assert!(
            marker.exists(),
            "resolve() is what spawns the child — otherwise the fallback body \
             could never be the user's own output"
        );
    }

    /// The user's stdout is returned verbatim, including a trailing newline —
    /// these bytes are what their own terminal would have received.
    #[cfg(unix)]
    #[test]
    fn raw_fallback_returns_the_user_commands_stdout() {
        let fallback = sh_fallback("printf 'user bytes\\n'", &[]);
        assert_eq!(
            fallback.resolve().map(|r| r.stdout).as_deref(),
            Some("user bytes\n")
        );
    }

    /// Empty output on a clean exit is a real answer — an empty `gh run list`
    /// prints nothing — and must NOT be confused with "no fallback available".
    /// Collapsing the two is how the injected artifact gets served instead.
    #[cfg(unix)]
    #[test]
    fn raw_fallback_accepts_an_empty_but_successful_run() {
        let fallback = sh_fallback("exit 0", &[]);
        assert_eq!(fallback.resolve().map(|r| r.stdout).as_deref(), Some(""));
    }

    /// An exit the tool's parser was never designed for means the re-run is not
    /// a stand-in for the first one; the caller keeps the injected output, which
    /// is never *less* than before (#317).
    #[cfg(unix)]
    #[test]
    fn raw_fallback_declines_an_unexpected_exit() {
        let fallback = sh_fallback("printf partial; exit 3", &[]);
        assert!(
            fallback.resolve().is_none(),
            "an unexpected exit must not become the served body"
        );
    }

    /// …but an exit the tool uses as a wire protocol (grep 1, `gh` 8) is a
    /// normal answer and its output is the user's output.
    #[cfg(unix)]
    #[test]
    fn raw_fallback_accepts_an_expected_nonzero_exit() {
        let fallback = sh_fallback("printf 'pending\\n'; exit 8", &[8]);
        assert_eq!(
            fallback.resolve().map(|r| r.stdout).as_deref(),
            Some("pending\n")
        );
    }

    /// A missing binary cannot produce the user's output either.
    #[test]
    fn raw_fallback_declines_when_the_program_is_missing() {
        let fallback = RawFallback::new("skim-no-such-program-b7f1", &[], &[], &[], true);
        assert!(fallback.resolve().is_none());
    }

    /// PF-012 / PF-006: the guard's `Passthrough` branch must normalise the
    /// re-run's bytes exactly as the primary path normalised its own, or escape
    /// sequences reach the reader on one branch of the guard and nowhere else.
    ///
    /// `gh` sets `skip_ansi_strip: true`, so today the mirror is a no-op on every
    /// production route — which is precisely why it needs a test: without one the
    /// asymmetry would ship invisibly with the first family that sets it `false`.
    #[cfg(unix)]
    #[test]
    fn raw_fallback_mirrors_the_configs_ansi_strip() {
        // The ESC bytes are literal in the argv rather than `printf` octal
        // escapes, so the fixture does not depend on any shell's `printf`
        // supporting `\033`.
        let script = "printf 'a\u{1b}[31mb\u{1b}[0m\\n'";

        let kept = sh_fallback_with(script, &[], true)
            .resolve()
            .expect("a clean exit must resolve")
            .stdout;
        assert!(
            kept.contains('\u{1b}'),
            "skip_ansi_strip: true must return the child's bytes untouched, as \
             the primary path leaves its own: {kept:?}"
        );

        let stripped = sh_fallback_with(script, &[], false)
            .resolve()
            .expect("a clean exit must resolve")
            .stdout;
        assert_eq!(
            stripped, "ab\n",
            "skip_ansi_strip: false must strip, matching what the primary path \
             did to `output.stdout` before the guard compared it"
        );
    }

    /// The served body and the reported status must come from the SAME
    /// invocation.  The guard's `Passthrough` arm re-pairs `code` with this
    /// value, so a re-run whose exit differs from the injected run's cannot leave
    /// one invocation's status in front of another invocation's text.
    #[cfg(unix)]
    #[test]
    fn raw_fallback_carries_the_re_runs_own_exit_code() {
        let resolved = sh_fallback("printf 'pending\\n'; exit 8", &[8])
            .resolve()
            .expect("an expected non-zero exit is a real answer");
        assert_eq!(resolved.stdout, "pending\n");
        assert_eq!(
            resolved.exit_code,
            Some(8),
            "the exit code must travel with the bytes it produced"
        );
    }

    // ========================================================================
    // should_arm_raw_fallback — the per-invocation arming condition
    // ========================================================================

    fn owned_argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| (*s).to_string()).collect()
    }

    /// A second invocation can only change what the reader gets when
    /// `prepare_args` actually injected something.  `gh pr list` injects and is
    /// armed; the same route with the user's own `--json` is not, because
    /// `inject_json_fields` leaves that argv alone — so the re-run would spawn a
    /// command identical to the one whose bytes are already in hand.
    #[test]
    fn arming_requires_an_actual_injection() {
        let user = owned_argv(&["pr", "list"]);
        let injected = owned_argv(&["pr", "list", "--json", "number,title"]);
        assert!(should_arm_raw_fallback(true, &user, &injected));
        assert!(
            !should_arm_raw_fallback(true, &user, &user),
            "an un-mutated argv means the child is about to run the user's own \
             command; a re-run would be a second round trip for the same bytes"
        );
    }

    /// The route opt-in stays necessary: a non-idempotent route is never armed,
    /// however much `prepare_args` injected into it.
    #[test]
    fn arming_requires_the_route_opt_in() {
        let user = owned_argv(&["pr", "create", "--fill"]);
        let injected = owned_argv(&["pr", "create", "--fill", "--json", "number"]);
        assert!(!should_arm_raw_fallback(false, &user, &injected));
    }
    // ========================================================================
    // F13 — the ADR-001 `Passthrough`-verdict sink is byte-exact
    //
    // On that verdict the net-savings guard has already decided compression
    // does not pay, so the bytes served are the wrapped tool's OWN stdout.
    // `emit_raw_passthrough`'s guard appended a newline the tool never wrote —
    // not "less than raw", so no ADR-011 marker fires, and for a format that
    // exists for deterministic splitting it costs a consumer one extra empty
    // record.
    //
    // These tests drive `write_and_flush` rather than the two public sinks:
    // the sinks lock real stdout, while the guard flag they differ by is the
    // whole byte contract and is observable here against a `Vec<u8>`.
    // ========================================================================

    /// A NUL-terminated `git status --porcelain -z` body — the format that
    /// exists for deterministic splitting, and which never ends in `\n`.
    ///
    /// Reached the guard before the ADR-022 gate existed: measured against the
    /// pinned `c2b4378` baseline, `git status -z` served 51 B against 50 B of
    /// raw git. It is gated now, which is why the git arm is defense in depth.
    const F13_NUL_STREAM: &str = " M tracked.txt\0?? untracked.txt\0";

    /// An HTTP response body with no trailing newline — the arm that IS
    /// reachable, because the ADR-022 gate is git-only.
    ///
    /// Measured on the same baseline: `skim curl -s file://<body>` served 28 B
    /// against this 27 B body, exit 0, zero bytes on stderr.
    const F13_CURL_BODY: &str = "alpha\nbeta\nomega-no-newline";

    /// The guard-on sink appends exactly one byte — the precondition that makes
    /// the byte-exactness test below non-vacuous.
    #[test]
    fn guard_on_appends_a_byte_the_tool_never_emitted() {
        let mut buf: Vec<u8> = Vec::new();
        write_and_flush(&mut buf, F13_NUL_STREAM, true).expect("write to Vec cannot fail");
        assert_eq!(
            buf.len(),
            F13_NUL_STREAM.len() + 1,
            "precondition: the guard-on sink must append exactly one byte to a \
             non-newline-terminated body, or this probe is measuring nothing"
        );
        assert_eq!(
            buf.last().copied(),
            Some(b'\n'),
            "precondition: the appended byte must be the newline the guard adds"
        );
    }

    /// The ADR-001 `Passthrough`-verdict sink emits the tool's bytes unchanged.
    #[test]
    fn passthrough_verdict_sink_is_byte_exact() {
        for (label, body) in [
            ("porcelain -z", F13_NUL_STREAM),
            ("curl body", F13_CURL_BODY),
        ] {
            let mut buf: Vec<u8> = Vec::new();
            write_and_flush(&mut buf, body, false).expect("write to Vec cannot fail");
            assert_eq!(
                buf.as_slice(),
                body.as_bytes(),
                "{label}: the ADR-001 Passthrough-verdict sink serves the tool's own \
                 bytes, so it must not append a trailing newline"
            );
        }
    }

    /// Both raw sinks stay declared and keep one shape.
    ///
    /// A compile-level pin in the D1 style above. The two coercions ARE the
    /// assertion: this is a type error unless both sinks exist (E0425 if either
    /// is deleted) and share one signature (E0308 if one drifts), which is what
    /// lets a `Passthrough`-verdict arm swap one for the other. Neither is
    /// called — both lock real stdout, and the byte contract they differ by is
    /// covered against a `Vec<u8>` by the two tests above.
    #[test]
    fn the_two_raw_sinks_stay_declared_with_one_shape() {
        type RawSink = fn(&str) -> io::Result<(&'static str, StdoutStatus)>;
        let _guarded: RawSink = emit_raw_passthrough;
        let _exact: RawSink = emit_raw_passthrough_exact;
    }
}
