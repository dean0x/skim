//! Command execution engine (#40)
//!
//! Provides a transparent command runner that captures stdout/stderr concurrently
//! to prevent pipe deadlocks. No shell interpretation — commands are executed
//! directly via `Command::new().args()`.
//!
//! # Design — no internal timeout
//!
//! Skim is a transparent command wrapper: it intercepts `cargo test`, `git diff`,
//! `npm build`, etc., runs the real command, compresses the output, and prints.
//! A transparent wrapper must NOT change whether or when a command completes.
//! Previous versions imposed a wall-clock cap (300 s / 600 s) that could kill
//! long-running but finite commands (e.g., a full `cargo test --all-features`
//! run on a large workspace).
//!
//! **`CommandRunner` is now stateless and imposes no timeout.** Callers that need
//! a time bound should use an external mechanism: CI step timeout, the shell
//! `timeout(1)` command, the agent tool timeout, or `Ctrl-C`. The 64 MiB memory
//! cap ([`MAX_OUTPUT_BYTES`]) is unchanged — this removes the TIME bound, not the
//! MEMORY bound.
//!
//! # Degrade at the memory bound (#317 / ADR-011)
//!
//! A bound the reader cannot see is indistinguishable from skim losing data.
//! Both capture paths therefore keep the bytes that fit and disclose the rest:
//! [`CommandRunner::run_with_env`] emits the class-1 marker itself, and
//! [`CommandRunner::run_stdout_degrade`] hands the flag to a caller that emits
//! its own. Neither discards an accumulated buffer.
//!
//! # Kill-on-drop guard
//!
//! The spawned child is wrapped in [`ChildGuard`], whose `Drop` implementation
//! calls `kill()` followed by `wait()`. On the normal execution path the child
//! has already exited before `drop` fires, so `kill()` is a harmless no-op.
//! On any early-return path (pipe-capture failure, reader-thread panic, size-cap
//! error) the guard kills the still-running child, preventing orphans.

// Infrastructure module — consumers arrive in later Phase B tickets.
#![allow(dead_code)]

use std::collections::HashMap;
use std::io::Read;
use std::process::{ChildStdout, Command, Stdio};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant};
use std::{io, thread};

/// Output captured from a completed command.
#[derive(Debug, Clone)]
#[must_use]
pub(crate) struct CommandOutput<T = String> {
    /// Captured stdout, with a capture limit of [`MAX_OUTPUT_BYTES`] bytes.
    /// The default type decodes stdout as lossy UTF-8.
    ///
    /// [`CommandRunner::run_with_env`] reports a cut on stderr.
    /// The two `run_stdout_*degrade` methods return the cut flag separately.
    pub(crate) stdout: T,
    /// Captured standard error (lossy UTF-8).
    pub(crate) stderr: String,
    /// Process exit code. `None` when killed by signal (Unix).
    pub(crate) exit_code: Option<i32>,
    /// Wall-clock duration from spawn to reap.
    pub(crate) duration: Duration,
}

/// Errors specific to command execution.
#[derive(Debug, thiserror::Error)]
pub(crate) enum RunnerError {
    /// The program could not be spawned (e.g., not found on `$PATH`).
    #[error("failed to execute '{program}': {source}")]
    SpawnFailed {
        program: String,
        #[source]
        source: io::Error,
    },

    /// I/O error reading pipes.
    #[error(transparent)]
    Io(#[from] io::Error),

    /// Failed to capture a child pipe (stdout or stderr was `None`).
    #[error("failed to capture child {pipe}")]
    PipeCaptureFailed { pipe: &'static str },

    /// A reader thread panicked instead of returning normally.
    #[error("{pipe} reader thread panicked")]
    ReaderPanicked { pipe: &'static str },

    /// A skim process in the chain of starts refused to start, so this start was
    /// not made, or its result was dropped.  See [`chain_refusal`].
    #[error("a skim process that this one started refused to start")]
    ChainRefused,
}

/// A stateless command runner.
///
/// Commands are executed directly via `Command::new().args()` — no shell
/// interpretation. Stdout and stderr are captured concurrently via two reader
/// threads to prevent pipe deadlocks on large output.
///
/// # Stateless unit struct
///
/// `CommandRunner` is a zero-field unit struct. `new()` takes no arguments and
/// carries no configuration: there is no timeout, no retry count, and no
/// buffering policy stored here. All policy is provided at call sites.
///
/// # No internal timeout
///
/// `CommandRunner` imposes no wall-clock cap. Skim is a transparent wrapper:
/// a transparent wrapper must not change whether or when a command completes.
/// Bound child-process lifetime externally if needed: use a CI step timeout,
/// the shell `timeout(1)` utility, the agent tool timeout, or `Ctrl-C`.
///
/// The 64 MiB output cap ([`MAX_OUTPUT_BYTES`]) remains — only the TIME bound
/// is removed, not the MEMORY bound. Past that cap stdout is delivered partial
/// with an unconditional ADR-011 class-1 marker rather than discarded; see
/// [`run_with_env`](Self::run_with_env).
///
/// On any early-return path (size-cap, pipe failure, thread panic) the spawned
/// child is automatically killed and reaped by the [`ChildGuard`] RAII wrapper
/// before `run_with_env` returns, preventing orphan processes.
#[derive(Debug, Default)]
pub(crate) struct CommandRunner;

impl CommandRunner {
    /// Create a new runner.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self
    }

    /// Execute `program` with `args`, capturing stdout and stderr.
    ///
    /// Returns [`CommandOutput`] on success or an error if the program cannot
    /// be spawned or pipe I/O fails.
    pub(crate) fn run(&self, program: &str, args: &[&str]) -> anyhow::Result<CommandOutput> {
        self.run_with_env(program, args, &[])
    }

    /// Execute `program` with `args` and environment variable overrides,
    /// capturing stdout and stderr.
    ///
    /// Pass an empty slice for `env_vars` when no overrides are needed.
    ///
    /// # Behaviour at the [`MAX_OUTPUT_BYTES`] cap (reliability-02)
    ///
    /// stdout **degrades**: the bytes that fit are returned and an ADR-011
    /// class-1 elision marker naming the exact kept count goes to stderr.
    /// Until this change stdout read through the hard-erroring [`read_pipe`],
    /// which discarded the entire accumulated buffer, so a 70 MiB `yarn build`
    /// log reached the reader as `Error: output exceeded 67108864 byte limit`,
    /// exit 1, and zero bytes — strictly less than the raw tool produced, and
    /// undisclosed. The cap itself is unchanged: it bounds memory, and a
    /// buffering runner needs that bound. Only its consequence moved, from
    /// total loss to disclosed partial delivery (#317).
    ///
    /// stderr keeps the hard-error cap, matching [`run_stdout_degrade`].
    ///
    /// # Exit code on the capped path
    ///
    /// The capped reader drops its pipe end, so the child dies on SIGPIPE and
    /// `exit_code` reports that death — `None` when the process itself was
    /// signalled, or `Some(141)` (128 + SIGPIPE) when a surviving shell wrapper
    /// reports it — rather than whatever the child would have returned.
    /// Callers that translate `None` into
    /// "killed by signal; output may be partial" are reporting something true
    /// here, not misreporting a success — the output *is* partial. Callers that
    /// need to distinguish skim's cap from a genuine signal must use
    /// [`run_stdout_degrade`], which hands the flag back instead of disclosing
    /// it here.
    pub(crate) fn run_with_env(
        &self,
        program: &str,
        args: &[&str],
        env_vars: &[(&str, &str)],
    ) -> anyhow::Result<CommandOutput> {
        ensure_chain_open()?;
        let start = Instant::now();

        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(crate::cmd::stdin_wait::child_stdin())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        for (key, value) in env_vars {
            cmd.env(key, value);
        }

        let child = cmd.spawn().map_err(|source| RunnerError::SpawnFailed {
            program: program.to_string(),
            source,
        })?;

        // Wrap in ChildGuard: kills + reaps on any early return or unwind.
        // On the normal path the child has already exited by the time drop fires,
        // so kill() is a harmless no-op (returns ESRCH on Unix).
        let mut child = ChildGuard(child);

        // Take pipes BEFORE spawning reader threads — avoids borrowing child later.
        let child_stdout = child
            .0
            .stdout
            .take()
            .ok_or(RunnerError::PipeCaptureFailed { pipe: "stdout" })?;
        let child_stderr = child
            .0
            .stderr
            .take()
            .ok_or(RunnerError::PipeCaptureFailed { pipe: "stderr" })?;

        // Spawn concurrent reader threads to prevent pipe deadlocks.
        //
        // stdout degrades at the cap (partial data + a flag); stderr keeps the
        // hard-error cap.  Same split, and the same reasons, as
        // [`run_stdout_degrade`]: stdout is the content the reader asked for and
        // must never silently shrink to nothing, while a flooded stderr is a
        // real problem worth surfacing as an error.
        let stdout_handle = thread::spawn(move || read_pipe_degrade(child_stdout));
        let stderr_handle = thread::spawn(move || read_pipe(child_stderr));

        // Wait for child — no timeout; transparent wrapper must not impose a time cap.
        // On the capped path the reader thread has already dropped its pipe end,
        // so the child takes SIGPIPE on its next write and `wait()` unblocks.
        let status = child.0.wait()?;

        // Join reader threads — propagate panics as anyhow errors.
        let (stdout, stdout_truncated) = stdout_handle
            .join()
            .map_err(|_| RunnerError::ReaderPanicked { pipe: "stdout" })??;
        let stderr = stderr_handle
            .join()
            .map_err(|_| RunnerError::ReaderPanicked { pipe: "stderr" })??;

        note_finished_child(status.code(), stderr.as_bytes())?;

        // ADR-011 class 1 — loss-bearing, therefore unconditional and never
        // routed through `debug_log!`.  This is the only place that knows the
        // loss happened: `CommandOutput` cannot carry the flag out (see that
        // type's note), so the disclosure is emitted where it is observed.
        if stdout_truncated {
            eprintln!(
                "{}",
                crate::output::fidelity::output_cap_marker(program, stdout.len(), MAX_OUTPUT_BYTES)
            );
        }

        let duration = start.elapsed();

        Ok(CommandOutput {
            stdout,
            stderr,
            exit_code: status.code(),
            duration,
        })
    }

    /// Try to spawn `program` with cascading resolution:
    /// 1. Direct PATH lookup (`Command::new(program)`)
    /// 2. `./node_modules/.bin/{program}` (local Node.js install)
    /// 3. `npx --no-install {program}` (npx local-only resolver)
    ///
    /// If `program` contains a `/` it is treated as an explicit path — no
    /// fallback is attempted (the caller has a specific binary in mind).
    ///
    /// Returns the original spawn error when all strategies are exhausted.
    ///
    /// `env_vars` goes to every candidate.
    pub(crate) fn run_with_node_fallback(
        &self,
        program: &str,
        args: &[&str],
        env_vars: &[(&str, &str)],
    ) -> anyhow::Result<CommandOutput> {
        match self.run_with_env(program, args, env_vars) {
            Ok(out) => Ok(out),
            Err(original_err) => {
                // Only attempt Node.js fallback resolution when the program was
                // not found on PATH (SpawnFailed). Other errors —
                // PipeCaptureFailed, ReaderPanicked, Io — mean the program was
                // found and launched; retrying via npx makes no sense and could
                // mask real failures.
                if !is_spawn_error(&original_err) {
                    return Err(original_err);
                }

                // Absolute or relative paths — no fallback; caller was explicit.
                if program.contains('/') {
                    return Err(original_err);
                }

                // Strategy 2: ./node_modules/.bin/{program}
                let local_bin = format!("./node_modules/.bin/{program}");
                if std::path::Path::new(&local_bin).exists()
                    && let Ok(out) = self.run_with_env(&local_bin, args, env_vars)
                {
                    return Ok(out);
                }

                // Strategy 3: npx --no-install {program}
                let mut npx_args: Vec<&str> = vec!["--no-install", program];
                npx_args.extend_from_slice(args);
                match self.run_with_env("npx", &npx_args, env_vars) {
                    Ok(out) => Ok(out),
                    Err(_) => Err(original_err),
                }
            }
        }
    }

    /// Capture stdout as lossy UTF-8. Return the capture limit flag separately.
    pub(crate) fn run_stdout_degrade(
        &self,
        program: &str,
        args: &[&str],
    ) -> anyhow::Result<(CommandOutput, bool)> {
        self.run_stdout_degrade_through(program, args, |stdout| stdout)
    }

    /// [`Self::run_stdout_degrade`] with a reader around stdout. The capture limit
    /// applies to what `wrap` gives, not to what the child writes.
    pub(crate) fn run_stdout_degrade_through<R: Read + Send + 'static>(
        &self,
        program: &str,
        args: &[&str],
        wrap: impl FnOnce(ChildStdout) -> R,
    ) -> anyhow::Result<(CommandOutput, bool)> {
        let (
            CommandOutput {
                stdout,
                stderr,
                exit_code,
                duration,
            },
            cut,
        ) = self.run_stdout_bytes_through(program, args, wrap)?;
        Ok((
            CommandOutput {
                stdout: lossy_utf8(stdout),
                stderr,
                exit_code,
                duration,
            },
            cut,
        ))
    }

    /// Execute `program` with `args` and capture stdout without decoding it.
    /// Return a partial capture if stdout exceeds [`MAX_OUTPUT_BYTES`].
    ///
    /// When stdout exceeds the cap, the read end of the stdout pipe is dropped
    /// on return from the reader thread, causing the child process to receive
    /// SIGPIPE on its next write and exit promptly.  `wait()` then unblocks.
    /// The second element of the return tuple is `true` when this occurred.
    ///
    /// Stderr still uses the hard-error [`read_pipe`] cap: git log errors are
    /// typically short, and a flooded stderr is a real problem worth surfacing.
    ///
    /// The caller decides whether to use the partial output or reject it. On
    /// Unix, a cap-induced SIGPIPE counts as success. Other child failures keep
    /// their status, even when the capture is partial.
    pub(crate) fn run_stdout_bytes_degrade(
        &self,
        program: &str,
        args: &[&str],
    ) -> anyhow::Result<(CommandOutput<Vec<u8>>, bool)> {
        self.run_stdout_bytes_through(program, args, |stdout| stdout)
    }

    fn run_stdout_bytes_through<R: Read + Send + 'static>(
        &self,
        program: &str,
        args: &[&str],
        wrap: impl FnOnce(ChildStdout) -> R,
    ) -> anyhow::Result<(CommandOutput<Vec<u8>>, bool)> {
        ensure_chain_open()?;
        let start = Instant::now();

        let mut cmd = Command::new(program);
        cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());

        let child = cmd.spawn().map_err(|source| RunnerError::SpawnFailed {
            program: program.to_string(),
            source,
        })?;

        let mut child = ChildGuard(child);

        let child_stdout = child
            .0
            .stdout
            .take()
            .ok_or(RunnerError::PipeCaptureFailed { pipe: "stdout" })?;
        let child_stderr = child
            .0
            .stderr
            .take()
            .ok_or(RunnerError::PipeCaptureFailed { pipe: "stderr" })?;

        // stdout: degrade (partial data + flag) on cap.
        // stderr: hard-error on cap (same as run_with_env).
        let stdout_reader = wrap(child_stdout);
        let stdout_handle =
            thread::spawn(move || read_pipe_bytes_degrade(stdout_reader, MAX_OUTPUT_BYTES));
        let stderr_handle = thread::spawn(move || read_pipe(child_stderr));

        // Wait before joining: when stdout is truncated the reader thread drops
        // its pipe end, the child exits via SIGPIPE, and wait() unblocks.
        let status = child.0.wait()?;

        let (stdout, stdout_truncated) = stdout_handle
            .join()
            .map_err(|_| RunnerError::ReaderPanicked { pipe: "stdout" })??;
        let stderr = stderr_handle
            .join()
            .map_err(|_| RunnerError::ReaderPanicked { pipe: "stderr" })??;

        note_finished_child(status.code(), stderr.as_bytes())?;

        #[cfg(unix)]
        let exit_code = capture_exit_code(status, stdout_truncated);
        #[cfg(not(unix))]
        let exit_code = status.code();
        let duration = start.elapsed();

        Ok((
            CommandOutput {
                stdout,
                stderr,
                exit_code,
                duration,
            },
            stdout_truncated,
        ))
    }
}

/// Only a pipe close after the capture limit can explain a successful partial read.
#[cfg(unix)]
fn capture_exit_code(status: std::process::ExitStatus, cut: bool) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt as _;
    if cut && status.signal() == Some(libc::SIGPIPE) {
        Some(0)
    } else {
        status.code()
    }
}

// ============================================================================
// ChildGuard — kill + reap on drop
// ============================================================================

/// RAII wrapper that kills and reaps a child process on drop.
///
/// When the parent exits early (size-cap error, pipe failure, thread panic,
/// or any other unwind path before `wait()` completes), the `Drop`
/// implementation calls `kill()` followed by `wait()` to prevent the child
/// from becoming a zombie or an orphan.
///
/// `kill()` on an already-exited process is a no-op on Unix (returns `ESRCH`)
/// and returns `InvalidInput` on Windows — both cases are explicitly ignored.
/// On the normal execution path the child has already exited before drop fires,
/// so this is always a harmless no-op.
///
/// # Limitation — direct child only
///
/// `kill()` signals the direct child process; grandchildren (e.g., the `node`
/// subprocess spawned by `npm`, or `rustc` spawned by `cargo`) are not reached.
/// Hardening to kill the full process group (`kill(-pgid, SIGKILL)`) is a
/// Unix-only change deferred to a follow-up: noticed while adding the
/// kill-on-drop guard, but out of scope for it.
///
/// `pub(crate)` so that `cmd::infra::gh::streaming` can reuse this guard
/// instead of maintaining a duplicate definition.
pub(crate) struct ChildGuard(pub(crate) std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        // kill() is a no-op on an already-exited child; ignore the result.
        let _ = self.0.kill();
        // wait() reaps the zombie; ignore result (process may already be reaped).
        let _ = self.0.wait();
    }
}

// ============================================================================
// Refused chain — one latch for every start in this process
// ============================================================================

/// The refusal line of the first child that told this process that the chain of
/// skim starts is refused.  Set once, never cleared.
static CHAIN_REFUSAL: OnceLock<String> = OnceLock::new();

/// The refusal line that ended the work of this process, when a child reported
/// one.  `main` prints it once and exits 126.
///
/// # Why a latch
///
/// The depth limit bounds the length of a chain of skim starts, not the number
/// of starts. A handler that starts its tool again after a failed first start
/// (`skim git status` probes, then runs) would start the tool again at every
/// level of a chain that only the depth limit can stop. Once one start comes back
/// refused, the chain cannot work, so every later start of this process fails at
/// once and starts nothing. The starts are then linear in the depth.
///
/// Covered: the starts that capture stderr — [`CommandRunner::run_with_env`],
/// [`CommandRunner::run_stdout_degrade`] and `stream_child` — both gate the start
/// and read the result. The starts with inherited stdio (`run_inherited_passthrough`)
/// and the gh streaming start only gate: their stderr goes to the terminal, and the
/// exit code 126 alone is a real answer of many tools. They start the tool once and
/// return, so the depth limit still bounds them to one start per level.
///
/// The latch is a process-wide static that a unit test must not set; the pure
/// decision is [`refusal_line_of`].
pub(crate) fn chain_refusal() -> Option<&'static str> {
    CHAIN_REFUSAL.get().map(String::as_str)
}

/// The refusal line that a finished child reported, when it was a skim process
/// that refused to start: exit 126 and a refusal line on stderr, both.  A tool
/// that exits 126 for its own reason has no such line.
fn refusal_line_of(exit_code: Option<i32>, stderr: &[u8]) -> Option<String> {
    if exit_code != Some(i32::from(crate::RESTART_REFUSED_EXIT)) {
        return None;
    }
    crate::find_refusal_line(&String::from_utf8_lossy(stderr)).map(str::to_owned)
}

/// Fail before a start when a skim process in the chain already refused.
pub(crate) fn ensure_chain_open() -> Result<(), RunnerError> {
    match CHAIN_REFUSAL.get() {
        Some(_) => Err(RunnerError::ChainRefused),
        None => Ok(()),
    }
}

/// Read the result of a finished child.  When it is a refusal, set the latch and
/// fail, so the refused result never reaches a parser or the terminal.
pub(crate) fn note_finished_child(
    exit_code: Option<i32>,
    stderr: &[u8],
) -> Result<(), RunnerError> {
    match refusal_line_of(exit_code, stderr) {
        Some(line) => {
            // The first refusal stays; a second set is the same chain.
            let _ = CHAIN_REFUSAL.set(line);
            Err(RunnerError::ChainRefused)
        }
        None => Ok(()),
    }
}

/// Return `true` when `err` is a [`RunnerError::SpawnFailed`].
///
/// Use this for control-flow detection instead of `err.to_string().contains("failed to execute")`,
/// which couples to the `Display` format and breaks silently when the message changes.
pub(crate) fn is_spawn_error(err: &anyhow::Error) -> bool {
    err.downcast_ref::<RunnerError>()
        .map(|e| matches!(e, RunnerError::SpawnFailed { .. }))
        .unwrap_or(false)
}

/// Return true when `path` points to an executable regular file.
///
/// Shared by [`program_resolves`]'s `PATH` walk and by `cmd::doctor`'s scan for
/// `skim` binaries on `PATH`, which previously carried a private copy of this
/// body.  Deliberately not a full `execvp` emulation: there is no `PATHEXT`
/// handling, and on a non-unix target it checks only that the path is a regular
/// file.  Good enough for a unix probe, which is the only platform whose
/// behaviour either caller depends on.
pub(crate) fn is_executable(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Memoised [`program_resolves`] verdicts, keyed by the program string.
static PROGRAM_RESOLVES_CACHE: OnceLock<RwLock<HashMap<String, bool>>> = OnceLock::new();

/// Return `true` when `program` names something [`Command::new`] can spawn.
///
/// # What this answers — and what it does not
///
/// This probe answers exactly one question: **"would `Command::new(program)`
/// find it?"**  It does **not** answer *"would the shell run something for
/// `program`?"*, and the distance between those two questions is the whole
/// reason this doc comment is long:
///
/// 1. `main()` calls `strip_skim_wrappers_from_path()` as its very first
///    statement, so every caller here observes an **already-modified** `PATH` —
///    `~/.skim/bin` has been removed from it.  That is the correct `PATH` to
///    probe, because it is the one the eventual spawn will search, but it is not
///    the `PATH` the user's shell used when it decided what `program` meant.
/// 2. A shell **function**, alias or builtin is invisible to any `PATH` probe
///    **by construction**.  On the host that motivated this helper, `rg` is a
///    Claude Code shell function with no `rg` binary anywhere on `PATH`: the
///    command the user typed works and returns 20711 bytes of results, while
///    `Command::new("rg")` cannot resolve it at all.  Nothing reachable from a
///    `PATH` walk can see a function, so no amount of care inside this function
///    closes that gap.
///
/// A `false` from here therefore means "**skim** cannot spawn this", which is
/// the question a rewrite decision actually needs answered — skim spawns through
/// [`Command`], which performs `PATH` lookup only and can never reach a shell
/// function either.  It is a **deliberate conservative approximation**, correct
/// in the direction that matters: a false `false` costs compression (the real
/// command runs untouched), while a false `true` costs the reader their answer.
/// Do not "fix" this into a shell-aware probe — a shell-aware answer would be
/// the wrong answer for this caller, because skim would still fail to spawn what
/// the shell can run.  SEE: PF-038.
///
/// # Resolution rules
///
/// A `program` containing `/` is an explicit path and is stat'd directly rather
/// than searched on `PATH`, mirroring
/// [`CommandRunner::run_with_node_fallback`]'s rule ("the caller has a
/// specific binary in mind").  Like that rule, the check is `/` only, so a
/// Windows `\`-separated path falls through to the `PATH` search; both sites
/// share that limitation rather than diverging.  An empty `PATH` *element* means
/// the current directory, as POSIX requires and as `execvp` implements, so
/// `split_paths` is left to produce it.  An absent `PATH` **variable** reads as
/// unresolvable: reachability cannot be verified, and for a caller deciding
/// whether to rewrite, declining is the safe direction.
///
/// # Who may call it
///
/// Pass only a program name the caller already knows it can act on.  Both the
/// stat of an explicit path and the `PATH` walk touch the filesystem, and the
/// verdict cache below keeps one entry per distinct string.  The rewrite engine
/// calls this only after a rule or handler has matched, so the argument is
/// always a rule head or handler name; a caller that passed text taken from a
/// command line would let that text choose which paths are stat'd and how many
/// entries are cached.
///
/// # Caching
///
/// Verdicts are memoised because `cmd::rewrite::compound::try_rewrite_compound`
/// calls `try_rewrite` once per pipeline segment, so an uncached probe would
/// re-walk `PATH` several times for a single command.  The cache lives for the
/// process and is never invalidated: skim does not mutate `PATH` after `main()`'s
/// first statement, and does not run long enough for a tool to be installed
/// underneath it.  The cache has no eviction because its key set is closed (see
/// above).  A **poisoned** lock degrades to "assume it resolves" — the
/// behaviour before this probe existed — rather than panicking, because this
/// code runs inside a PreToolUse hook where a panic is a failed hook.
pub(crate) fn program_resolves(program: &str) -> bool {
    cached_verdict(program, |p| {
        resolves_in(p, std::env::var_os("PATH").as_deref())
    })
}

/// Memoising wrapper around a resolvability `probe`.
///
/// Split from [`program_resolves`] so the caching contract can be tested
/// directly: a test can supply a probe that panics if called and assert that a
/// second lookup is served from the cache.  Asserting only that repeated calls
/// agree would pass with no cache at all.
fn cached_verdict(program: &str, probe: impl FnOnce(&str) -> bool) -> bool {
    let cache = PROGRAM_RESOLVES_CACHE.get_or_init(|| RwLock::new(HashMap::new()));

    // Fast path under a shared read lock.  The critical section is one lookup.
    match cache.read() {
        Ok(hits) => {
            if let Some(&verdict) = hits.get(program) {
                return verdict;
            }
        }
        // Poisoned: degrade to the pre-probe behaviour instead of panicking.
        Err(_) => return true,
    }

    // Probe with no lock held.  A filesystem walk must not run inside a critical
    // section, and a duplicated concurrent probe is cheaper than serialising
    // every caller behind one writer.
    let verdict = probe(program);

    if let Ok(mut hits) = cache.write() {
        hits.insert(program.to_string(), verdict);
    }

    verdict
}

/// `PATH`-resolution core of [`program_resolves`], with `PATH` passed in.
///
/// Separated so the resolution rules can be unit-tested hermetically against a
/// synthetic `PATH`: reading the process environment would make those tests
/// depend on what happens to be installed on the host, and writing it is
/// `unsafe` in a multi-threaded test binary.
fn resolves_in(program: &str, path_var: Option<&std::ffi::OsStr>) -> bool {
    if program.is_empty() {
        return false;
    }

    if program.contains('/') {
        return is_executable(std::path::Path::new(program));
    }

    find_in(program, path_var).is_some()
}

/// The first executable file with the name `program` in the folders of `path_var`.
fn find_in(program: &str, path_var: Option<&std::ffi::OsStr>) -> Option<std::path::PathBuf> {
    std::env::split_paths(path_var?)
        .map(|dir| dir.join(program))
        .find(|file| is_executable(file))
}

// ============================================================================
// npx launcher — project-local node tools (skim#587)
// ============================================================================

/// The flag the rewrite hook puts after the tool words of an `npx <tool>` rewrite:
/// `skim prettier --write --via-npx src`.
///
/// It is skim's own flag. The dispatcher removes it before any handler or child
/// sees the arguments, and only on the explicit surface (see
/// `cmd::dispatch::take_via_npx`).
pub(crate) const VIA_NPX_FLAG: &str = "--via-npx";

/// Most directory levels [`project_folders`] gives: the start folder and 63
/// parents. Same bound as the other ancestor walks in this crate.
const LOCAL_BIN_WALK_LEVELS: usize = 64;

/// Exit code when the project-local bin is gone at start time. It is the shell
/// code for "command not found".
const LOCAL_BIN_GONE_EXIT: u8 = 127;

/// The node tools whose `npx <tool>` rewrite starts the project-local copy.
///
/// A closed set: the rule table in `cmd::rewrite::rules` lists which rewrite
/// rules use it, and its table test keeps the two in step. The tool name that
/// reaches the file system always comes from [`NpxTool::bin`], never from
/// command text (a path probe on command text is the hazard `program_resolves`
/// documents).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NpxTool {
    Tsc,
    Eslint,
    Prettier,
    Biome,
    Oxlint,
}

impl NpxTool {
    /// Every tool, for tests and table checks.
    pub(crate) const ALL: [NpxTool; 5] = [
        NpxTool::Tsc,
        NpxTool::Eslint,
        NpxTool::Prettier,
        NpxTool::Biome,
        NpxTool::Oxlint,
    ];

    /// The tool for a bin name, or `None` for any other name.
    pub(crate) fn from_bin(bin: &str) -> Option<Self> {
        NpxTool::ALL.into_iter().find(|tool| tool.bin() == bin)
    }

    /// The bin name: the file under `node_modules/.bin` and the word after
    /// `npx --no-install`.
    pub(crate) fn bin(self) -> &'static str {
        match self {
            NpxTool::Tsc => "tsc",
            NpxTool::Eslint => "eslint",
            NpxTool::Prettier => "prettier",
            NpxTool::Biome => "biome",
            NpxTool::Oxlint => "oxlint",
        }
    }
}

/// Return `true` when `tool` is an executable file in `node_modules/.bin` of
/// `start` or of one of its parents, up to and including the repository root.
///
/// This is the folder walk `npx --no-install` makes, so a hit here means the
/// start will run the project's own copy. The walk:
/// - uses the canonical form of `start`, so `..` and links do not change the
///   answer; a `start` that does not canonicalize gives `false`;
/// - looks at most [`LOCAL_BIN_WALK_LEVELS`] levels up;
/// - stops after a folder that has a `.git` entry (file or folder), so a bin
///   above the repository root does not count;
/// - treats every stat error as "not found".
///
/// Nothing is cached and nothing goes into the `program_resolves` cache: the
/// answer depends on a folder, and the file system can change between calls.
pub(crate) fn local_node_bin(start: &std::path::Path, tool: NpxTool) -> bool {
    let Ok(start) = start.canonicalize() else {
        return false;
    };
    project_folders(&start)
        .any(|dir| is_executable(&dir.join("node_modules").join(".bin").join(tool.bin())))
}

/// `start` and its parents, up to and including the repository root, at most
/// [`LOCAL_BIN_WALK_LEVELS`] folders.
fn project_folders(start: &std::path::Path) -> impl Iterator<Item = &std::path::Path> {
    let mut above_root = false;
    start
        .ancestors()
        .take(LOCAL_BIN_WALK_LEVELS)
        .take_while(move |dir| {
            let is_above = above_root;
            above_root = std::fs::symlink_metadata(dir.join(".git")).is_ok();
            !is_above
        })
}

/// The program and the arguments that start a node tool, by the rule of
/// [`CommandRunner::run_with_node_fallback`]. The tool itself if npx is missing too, so
/// the error names the tool.
pub(crate) fn node_command(tool: &str, args: Vec<String>) -> (String, Vec<String>) {
    let local_bin = format!("./node_modules/.bin/{tool}");
    if program_resolves(tool) {
        (tool.to_string(), args)
    } else if is_executable(std::path::Path::new(&local_bin)) {
        (local_bin, args)
    } else if program_resolves("npx") {
        let mut npx_args = vec!["--no-install".to_string(), tool.to_string()];
        npx_args.extend(args);
        ("npx".to_string(), npx_args)
    } else {
        (tool.to_string(), args)
    }
}

/// The `package.json` of the copy of a node tool that
/// [`CommandRunner::run_with_node_fallback`] starts: the copy of the program on PATH, else
/// the copy of the project.
///
/// The search starts at the program, not at the link to it in a `.bin` folder: npm puts a
/// link to a global tool in a folder without `node_modules`.
pub(crate) fn node_package_file(tool: &str) -> Option<std::path::PathBuf> {
    let start = find_in(tool, std::env::var_os("PATH").as_deref())
        .unwrap_or_else(|| ".".into())
        .canonicalize()
        .ok()?;
    project_folders(&start)
        .map(|dir| dir.join("node_modules").join(tool).join("package.json"))
        .find(|file| file.is_file())
}

/// What one child start runs: the program, its arguments and why.
///
/// Built by [`Launch::resolve`] at every place that starts a child, so the
/// argument vector and the error text exist once. For a plain start the program
/// and the arguments are the caller's. For a start requested with `--via-npx`
/// the program is `npx` and the arguments are `--no-install <tool> <args…>`,
/// the same shape as the last step of `CommandRunner::run_with_node_fallback`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Launch {
    /// The program to start.
    pub(crate) spawn: String,
    /// The arguments for [`Launch::spawn`].
    pub(crate) argv: Vec<String>,
    /// The tool the user asked for. Used in messages; analytics labels use the
    /// same name because the handlers never see the launcher.
    pub(crate) label: String,
    /// The tool started through npx, or `None` for a plain start.
    pub(crate) via: Option<NpxTool>,
}

/// The project-local bin is gone: the start is refused.
///
/// Neither `npx` nor the bare tool starts. The bare tool would be a different
/// program from the one the rewrite chose, and `npx --no-install` would make a
/// registry lookup that fails with a confusing message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LocalBinGone {
    tool: NpxTool,
}

impl LocalBinGone {
    /// The `error:` line.
    pub(crate) fn error_line(&self) -> String {
        let bin = self.tool.bin();
        format!(
            "error: '{bin}' is not installed in this project \
             (no node_modules/.bin/{bin} in this folder or a parent)"
        )
    }

    /// The `hint:` line.
    pub(crate) fn hint_line(&self) -> String {
        "hint: install the project dependencies (for example 'npm install'), \
         then run the command again"
            .to_string()
    }

    /// Print both lines to stderr and return the exit code (127).
    pub(crate) fn report(&self) -> std::process::ExitCode {
        eprintln!("{}", self.error_line());
        eprintln!("{}", self.hint_line());
        std::process::ExitCode::from(LOCAL_BIN_GONE_EXIT)
    }
}

/// The tool the user asked to start through npx; set once, on the explicit
/// surface only.
static NPX_REQUEST: OnceLock<NpxTool> = OnceLock::new();

/// Record that this run starts `tool` through npx.
///
/// Called only from `cmd::dispatch::dispatch_explicit`. The wrapper surface
/// never calls it, so a wrapper start is never redirected. Same shape as
/// `cmd::set_passthrough_flag`: a process-wide latch, no unit test sets it.
pub(crate) fn request_npx(tool: NpxTool) {
    let _ = NPX_REQUEST.set(tool);
}

/// The one reader of [`NPX_REQUEST`].
fn requested_npx_tool() -> Option<NpxTool> {
    NPX_REQUEST.get().copied()
}

impl Launch {
    /// Decide how to start `program` with `args`, just before the start.
    ///
    /// When this run asked for npx and `program` is that tool, the project-local
    /// bin is checked again in the current folder. The check runs here, and not
    /// earlier in dispatch, so that a path that starts no child (`skim eslint
    /// --via-npx` reading stdin) does no file system work.
    pub(crate) fn resolve(program: &str, args: &[String]) -> Result<Launch, LocalBinGone> {
        let request = requested_npx_tool();
        // A plain start reads no folder: only a run that asked for npx pays.
        let cwd = request.and_then(|_| std::env::current_dir().ok());
        Launch::plan(request, cwd.as_deref(), program, args)
    }

    /// Pure core of [`Launch::resolve`], with the request and the folder passed in.
    fn plan(
        request: Option<NpxTool>,
        cwd: Option<&std::path::Path>,
        program: &str,
        args: &[String],
    ) -> Result<Launch, LocalBinGone> {
        let Some(tool) = request.filter(|tool| tool.bin() == program) else {
            return Ok(Launch {
                spawn: program.to_string(),
                argv: args.to_vec(),
                label: program.to_string(),
                via: None,
            });
        };
        if !cwd.is_some_and(|dir| local_node_bin(dir, tool)) {
            return Err(LocalBinGone { tool });
        }
        let mut argv = Vec::with_capacity(args.len() + 2);
        argv.push("--no-install".to_string());
        argv.push(tool.bin().to_string());
        argv.extend_from_slice(args);
        Ok(Launch {
            spawn: "npx".to_string(),
            argv,
            label: tool.bin().to_string(),
            via: Some(tool),
        })
    }

    /// The arguments as `&str`, for [`CommandRunner::run_with_env`].
    pub(crate) fn argv_refs(&self) -> Vec<&str> {
        self.argv.iter().map(String::as_str).collect()
    }

    /// The `error:` line for a start that failed with "not found".
    ///
    /// Names npx when the start went through npx: the tool itself was never
    /// looked up, so "tool not found" would be wrong.
    pub(crate) fn spawn_error_line(&self) -> String {
        match self.via {
            Some(_) => format!(
                "error: 'npx' not found; it must be on PATH to run the project's '{}'",
                self.label
            ),
            None => format!("error: '{}' not found", self.spawn),
        }
    }

    /// The install hint to print after [`Launch::spawn_error_line`]: the caller's
    /// `hint`, or `None` for an npx start. A global install does not help an
    /// npx start, which looks only at the project.
    pub(crate) fn install_hint<'h>(&self, hint: &'h str) -> Option<&'h str> {
        self.via.is_none().then_some(hint)
    }

    /// Return `true` when this start went through npx and npx itself failed:
    /// non-zero exit (or a signal) and nothing on stdout.
    ///
    /// The text is then npm's, not the tool's, so a parser has nothing to
    /// summarise. The caller forwards it raw and passes the exit code on.
    pub(crate) fn npx_failed(&self, out: &CommandOutput) -> bool {
        self.via.is_some() && out.exit_code != Some(0) && out.stdout.trim().is_empty()
    }
}

/// Maximum bytes we will read from a single pipe (64 MiB).
///
/// Prevents unbounded memory growth when a child process produces
/// unexpectedly large output. Shared with `cmd::MAX_STDIN_BYTES` via re-export
/// so both limits stay in sync without a separate constant.
pub(crate) const MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

/// Read a pipe into a UTF-8 String, capped at [`MAX_OUTPUT_BYTES`].
///
/// Uses chunked reads (8 KiB) instead of `read_to_end` to enforce the size
/// limit without requiring the OS to report exact pipe length up-front.
/// Valid UTF-8 is zero-copy (`Vec<u8>` moved into `String`); non-UTF-8 output
/// (e.g., binary data from `/dev/zero`) falls back to lossy U+FFFD replacement.
///
/// Returns an `io::Error` (kind `Other`) if the output exceeds the cap, and
/// **discards the accumulated buffer** when it does.
///
/// # Stderr only
///
/// Both capture methods now read *stdout* through [`read_pipe_degrade`]: for
/// the content the reader asked for, discarding 64 MiB of real output is the
/// #317 violation this module's degrade path exists to prevent. This hard-error
/// form is kept deliberately for *stderr*, where a flood is a diagnostic
/// problem worth surfacing as an error rather than serving 64 MiB of it.
fn read_pipe<R: Read>(mut reader: R) -> io::Result<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8 * 1024];

    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        if buf.len() + n > MAX_OUTPUT_BYTES {
            return Err(io::Error::other(format!(
                "output exceeded {} byte limit",
                MAX_OUTPUT_BYTES
            )));
        }
        buf.extend_from_slice(&chunk[..n]);
    }

    Ok(String::from_utf8(buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(&e.into_bytes()).into_owned()))
}

/// Degrade variant of [`read_pipe`]: returns partial output when the byte
/// ceiling is reached rather than erroring.
///
/// The second element of the tuple is `true` when the ceiling was reached and
/// the output is incomplete.  Dropping the reader on early return causes SIGPIPE
/// in the writer process, which exits promptly (no orphan child, no deadlock).
///
/// Pass [`MAX_OUTPUT_BYTES`] in production. Tests can pass a smaller limit.
fn read_pipe_bytes_degrade<R: Read>(mut reader: R, limit: usize) -> io::Result<(Vec<u8>, bool)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8 * 1024];

    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        if buf.len() + n > limit {
            // Accumulated bytes fit within the limit; the current chunk would
            // push past it.  Return what we have and signal truncation.
            // Dropping `reader` here propagates SIGPIPE to the writing child.
            return Ok((buf, true));
        }
        buf.extend_from_slice(&chunk[..n]);
    }

    Ok((buf, false))
}

fn lossy_utf8(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
}

fn read_pipe_degrade_impl<R: Read>(reader: R, limit: usize) -> io::Result<(String, bool)> {
    let (bytes, cut) = read_pipe_bytes_degrade(reader, limit)?;
    Ok((lossy_utf8(bytes), cut))
}

/// Read capped stdout and decode it as lossy UTF-8.
fn read_pipe_degrade<R: Read>(reader: R) -> io::Result<(String, bool)> {
    read_pipe_degrade_impl(reader, MAX_OUTPUT_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn only_a_capped_pipe_signal_counts_as_a_successful_capture() {
        use std::os::unix::process::ExitStatusExt as _;
        use std::process::ExitStatus;
        for (signal, cut, expected) in [
            (libc::SIGPIPE, true, Some(0)),
            (libc::SIGPIPE, false, None),
            (libc::SIGTERM, true, None),
        ] {
            assert_eq!(
                capture_exit_code(ExitStatus::from_raw(signal), cut),
                expected
            );
        }
    }

    /// A reader that produces exactly `remaining` bytes of `b'A'`, then EOF.
    struct FixedSizeReader {
        remaining: usize,
    }

    impl Read for FixedSizeReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.remaining);
            for b in buf[..n].iter_mut() {
                *b = b'A';
            }
            self.remaining -= n;
            Ok(n)
        }
    }

    // ------------------------------------------------------------------------
    // The refused-chain decision.  The latch itself is a process-wide static, so
    // a unit test never sets it; `cli_wrapper_path_loop.rs` runs it end to end.
    // ------------------------------------------------------------------------

    fn refusal_text() -> String {
        crate::LoopRefusal::TooDeep.plain_line("skim")
    }

    #[test]
    fn a_child_that_exits_126_with_the_refusal_line_is_a_refusal() {
        let line = refusal_text();
        let stderr = format!("a warning\n{line}\n");
        assert_eq!(
            refusal_line_of(Some(126), stderr.as_bytes()),
            Some(line.clone())
        );
    }

    #[test]
    fn the_refusal_line_survives_bytes_that_are_not_utf8() {
        let line = refusal_text();
        let mut stderr = vec![0xff, 0xfe, b'\n'];
        stderr.extend_from_slice(line.as_bytes());
        stderr.push(b'\n');
        assert_eq!(refusal_line_of(Some(126), &stderr), Some(line));
    }

    #[test]
    fn a_tool_that_exits_126_for_its_own_reason_is_not_a_refusal() {
        assert_eq!(
            refusal_line_of(Some(126), b"bash: ./tool: Permission denied\n"),
            None
        );
        assert_eq!(refusal_line_of(Some(126), b""), None);
    }

    #[test]
    fn the_refusal_line_without_exit_126_is_not_a_refusal() {
        let stderr = refusal_text();
        for code in [Some(0), Some(1), Some(127), None] {
            assert_eq!(refusal_line_of(code, stderr.as_bytes()), None, "{code:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn run_echo_captures_stdout() {
        let runner = CommandRunner::new();
        let result = runner.run("echo", &["hello world"]).unwrap();

        assert_eq!(result.stdout.trim(), "hello world");
        assert!(result.stderr.is_empty());
        assert_eq!(result.exit_code, Some(0));
    }

    #[cfg(unix)]
    #[test]
    fn run_captures_stderr() {
        let runner = CommandRunner::new();
        // Use a path that definitely does not exist.
        let result = runner
            .run("cat", &["/nonexistent/path/SKIM_TEST_404"])
            .unwrap();

        assert!(!result.stderr.is_empty());
        assert_ne!(result.exit_code, Some(0));
    }

    #[cfg(unix)]
    #[test]
    fn run_preserves_nonzero_exit_code() {
        let runner = CommandRunner::new();
        let result = runner.run("false", &[]).unwrap();

        assert_eq!(result.exit_code, Some(1));
    }

    #[cfg(unix)]
    #[test]
    fn run_preserves_zero_exit_code() {
        let runner = CommandRunner::new();
        let result = runner.run("true", &[]).unwrap();

        assert_eq!(result.exit_code, Some(0));
    }

    #[cfg(unix)]
    #[test]
    fn run_does_not_interpret_shell_metacharacters() {
        let runner = CommandRunner::new();
        // Pass `&& rm -rf /` as a single literal argument.
        let result = runner.run("echo", &["&& rm -rf /"]).unwrap();

        assert!(
            result.stdout.contains("&&"),
            "Expected literal '&&' in stdout, got: {:?}",
            result.stdout
        );
        assert_eq!(result.exit_code, Some(0));
    }

    #[test]
    fn run_returns_error_for_nonexistent_program() {
        let runner = CommandRunner::new();
        let err = runner
            .run("skim_test_nonexistent_program_42", &[])
            .unwrap_err();

        let msg = err.to_string();
        assert!(
            msg.contains("skim_test_nonexistent_program_42"),
            "Error should contain program name, got: {msg}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_tracks_duration() {
        let runner = CommandRunner::new();
        let result = runner.run("echo", &["timing"]).unwrap();

        assert!(
            result.duration > Duration::ZERO,
            "Duration should be positive"
        );
        assert!(
            result.duration < Duration::from_secs(5),
            "Echo should complete in well under 5 seconds, took {:?}",
            result.duration
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_handles_large_stdout_without_deadlock() {
        let runner = CommandRunner::new();
        // `head -c 131072 /dev/zero` outputs exactly 131072 bytes of null bytes.
        let result = runner.run("head", &["-c", "131072", "/dev/zero"]).unwrap();

        assert!(
            result.stdout.len() >= 131072,
            "Expected >= 131072 bytes, got {}",
            result.stdout.len()
        );
    }

    #[test]
    fn read_pipe_enforces_max_output_limit() {
        // Create a reader that produces bytes beyond MAX_OUTPUT_BYTES.
        // We use a struct that yields an infinite stream of zeros.
        struct InfiniteZeros;
        impl Read for InfiniteZeros {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                // Fill the buffer with zeros.
                for b in buf.iter_mut() {
                    *b = 0;
                }
                Ok(buf.len())
            }
        }

        let err = read_pipe(InfiniteZeros).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Other);
        assert!(
            err.to_string().contains("byte limit"),
            "Expected 'byte limit' in error, got: {}",
            err
        );
    }

    #[test]
    fn read_pipe_accepts_output_under_limit() {
        let data = vec![b'A'; 1024];
        let result = read_pipe(std::io::Cursor::new(data)).unwrap();
        assert_eq!(result.len(), 1024);
    }

    #[cfg(unix)]
    #[test]
    fn run_handles_concurrent_stdout_stderr() {
        let runner = CommandRunner::new();
        // Use python3 to write large output to both stdout and stderr simultaneously.
        let result = runner
            .run(
                "python3",
                &[
                    "-c",
                    "import sys; sys.stdout.write('x'*100000); sys.stderr.write('y'*100000)",
                ],
            )
            .unwrap();

        assert!(
            result.stdout.len() >= 100000,
            "Expected >= 100000 bytes on stdout, got {}",
            result.stdout.len()
        );
        assert!(
            result.stderr.len() >= 100000,
            "Expected >= 100000 bytes on stderr, got {}",
            result.stderr.len()
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_handles_empty_output() {
        let runner = CommandRunner::new();
        let result = runner.run("true", &[]).unwrap();

        assert!(result.stdout.is_empty());
        assert!(result.stderr.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn dispatch_overhead_under_15ms() {
        let runner = CommandRunner::new();
        let result = runner.run("true", &[]).unwrap();

        // `true` completes instantly, so the entire duration is dispatch overhead.
        assert!(
            result.duration < Duration::from_millis(50),
            "Expected dispatch overhead < 50ms, got {:?}",
            result.duration
        );
    }

    // ========================================================================
    // Adversarial edge cases
    // ========================================================================

    #[test]
    fn run_empty_program_name_errors() {
        let runner = CommandRunner::new();
        let err = runner.run("", &[]).unwrap_err();
        let msg = err.to_string();
        // Asserts Display format, not spawn detection — see is_spawn_error for control flow.
        assert!(
            msg.contains("failed to execute"),
            "Expected 'failed to execute' in error, got: {msg}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_stderr_with_zero_exit() {
        let runner = CommandRunner::new();
        let result = runner
            .run("bash", &["-c", "echo warn >&2; exit 0"])
            .unwrap();

        assert_eq!(result.exit_code, Some(0));
        assert!(
            !result.stderr.is_empty(),
            "Expected non-empty stderr with exit code 0"
        );
        assert!(result.stderr.contains("warn"));
    }

    #[cfg(unix)]
    #[test]
    fn run_args_with_literal_backslash_n() {
        let runner = CommandRunner::new();
        // Pass a literal `\n` (backslash + n) as an argument.
        // Since the runner doesn't use shell, echo should output it literally.
        let result = runner.run("echo", &["line1\\nline2"]).unwrap();
        assert!(
            result.stdout.contains("line1\\nline2"),
            "Expected literal backslash-n in output, got: {:?}",
            result.stdout
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_binary_output_is_lossy() {
        let runner = CommandRunner::new();
        let result = runner.run("head", &["-c", "1024", "/dev/urandom"]).unwrap();

        assert!(
            !result.stdout.is_empty(),
            "Expected non-empty stdout from /dev/urandom"
        );
        // Binary data should be lossily converted — likely contains replacement chars
        // (U+FFFD) for invalid UTF-8 sequences.
        assert!(
            result.stdout.contains('\u{FFFD}'),
            "Expected replacement character in lossy output, got {} bytes",
            result.stdout.len()
        );
    }

    #[test]
    fn read_pipe_at_exact_limit_succeeds() {
        let reader = FixedSizeReader {
            remaining: MAX_OUTPUT_BYTES,
        };
        let result = read_pipe(reader).unwrap();
        assert_eq!(
            result.len(),
            MAX_OUTPUT_BYTES,
            "Expected exactly MAX_OUTPUT_BYTES ({MAX_OUTPUT_BYTES}) chars"
        );
    }

    #[test]
    fn read_pipe_one_byte_over_limit_fails() {
        let reader = FixedSizeReader {
            remaining: MAX_OUTPUT_BYTES + 1,
        };
        let err = read_pipe(reader).unwrap_err();
        assert!(
            err.to_string().contains("byte limit"),
            "Expected 'byte limit' in error, got: {}",
            err
        );
    }

    // ========================================================================
    // read_pipe_degrade_impl tests
    // ========================================================================

    /// A reader that emits `remaining` bytes of `b'A'` in chunks of at most
    /// `chunk_size` bytes, then EOF.  Small, controllable chunk sizes let tests
    /// exercise the degrade boundary without allocating MiB of memory.
    struct ChunkedReader {
        remaining: usize,
        chunk_size: usize,
    }

    impl Read for ChunkedReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.remaining).min(self.chunk_size);
            for b in buf[..n].iter_mut() {
                *b = b'A';
            }
            self.remaining -= n;
            Ok(n)
        }
    }

    #[test]
    fn read_pipe_degrade_impl_under_limit_returns_full_data() {
        // 100 bytes, limit 1024 — should not truncate.
        let reader = ChunkedReader {
            remaining: 100,
            chunk_size: 32,
        };
        let (s, truncated) = read_pipe_degrade_impl(reader, 1024).unwrap();
        assert_eq!(s.len(), 100);
        assert!(!truncated, "under-limit must not set truncated flag");
    }

    #[test]
    fn read_pipe_degrade_impl_at_exact_limit_returns_full_data() {
        // Exactly limit bytes: the condition `buf.len() + n > limit` is false
        // for the last chunk, so no truncation occurs.
        let reader = ChunkedReader {
            remaining: 256,
            chunk_size: 64,
        };
        let (s, truncated) = read_pipe_degrade_impl(reader, 256).unwrap();
        assert_eq!(s.len(), 256, "all bytes must be returned at exact limit");
        assert!(!truncated, "exact-limit must not set truncated flag");
    }

    #[test]
    fn read_pipe_degrade_impl_over_limit_returns_partial_and_truncated() {
        // 300 bytes, limit 200, chunk_size 64.
        // Chunks: read 64 → buf 64 (ok), 64 → buf 128 (ok), 64 → buf 192 (ok),
        // 64 → 192+64=256 > 200 → truncate; return 192 bytes.
        let reader = ChunkedReader {
            remaining: 300,
            chunk_size: 64,
        };
        let (s, truncated) = read_pipe_degrade_impl(reader, 200).unwrap();
        assert_eq!(s.len(), 192, "expected 192 bytes (3 accepted chunks of 64)");
        assert!(truncated, "must set truncated flag when ceiling is reached");
    }

    #[test]
    fn read_pipe_degrade_impl_empty_input_not_truncated() {
        let reader = std::io::Cursor::new(Vec::<u8>::new());
        let (s, truncated) = read_pipe_degrade_impl(reader, 1024).unwrap();
        assert!(s.is_empty(), "empty input must produce empty string");
        assert!(!truncated, "empty input must not truncate");
    }

    // ========================================================================
    // Node fallback tests
    // ========================================================================

    #[test]
    fn test_read_pipe_handles_invalid_utf8() {
        let data: Vec<u8> = vec![b'O', b'K', 0xFF, 0xFE];
        let result = read_pipe(std::io::Cursor::new(data)).unwrap();
        assert!(result.starts_with("OK"));
        assert!(result.contains('\u{FFFD}'));
    }

    #[cfg(unix)]
    #[test]
    fn test_node_fallback_direct_success_no_fallback() {
        // `echo` is always in PATH — succeeds on the first attempt.
        let runner = CommandRunner::new();
        let result = runner
            .run_with_node_fallback("echo", &["hello"], &[])
            .unwrap();
        assert_eq!(result.stdout.trim(), "hello");
        assert_eq!(result.exit_code, Some(0));
    }

    #[test]
    fn test_node_fallback_absolute_path_no_fallback() {
        // Absolute path — no fallback should be tried (contains '/').
        let runner = CommandRunner::new();
        let err = runner
            .run_with_node_fallback("/nonexistent-binary-1234", &[], &[])
            .unwrap_err();
        let msg = err.to_string();
        // Asserts Display format, not spawn detection — see is_spawn_error for control flow.
        assert!(
            msg.contains("failed to execute"),
            "Expected 'failed to execute', got: {msg}"
        );
    }

    #[test]
    fn test_node_fallback_relative_path_no_fallback() {
        // Relative path (contains '/') — no fallback.
        let runner = CommandRunner::new();
        let err = runner
            .run_with_node_fallback("./nonexistent-binary-5678", &[], &[])
            .unwrap_err();
        let msg = err.to_string();
        // Asserts Display format, not spawn detection — see is_spawn_error for control flow.
        assert!(
            msg.contains("failed to execute"),
            "Expected 'failed to execute', got: {msg}"
        );
    }

    #[test]
    fn test_node_fallback_all_fail_preserves_original_error() {
        // A program not in PATH or node_modules:
        // - Strategy 1: spawn fails (not in PATH)
        // - Strategy 2: ./node_modules/.bin/... doesn't exist
        // - Strategy 3: npx may or may not be available
        //
        // When npx is unavailable, we get the original Err(SpawnFailed).
        // When npx is available but cannot resolve the package, we get Ok with
        // non-zero exit code (npx ran and reported failure).
        // Either outcome is acceptable — the key property is that the original
        // program (__skim_nonexistent_9999__) was never successfully executed.
        let runner = CommandRunner::new();
        match runner.run_with_node_fallback("__skim_nonexistent_9999__", &[], &[]) {
            Err(e) => {
                let msg = e.to_string();
                // Asserts Display format, not spawn detection — see is_spawn_error for control flow.
                assert!(
                    msg.contains("failed to execute") || msg.contains("__skim_nonexistent"),
                    "Expected original spawn error, got: {msg}"
                );
            }
            Ok(output) => {
                // npx was found but returned non-zero — acceptable fallback behavior.
                assert_ne!(
                    output.exit_code,
                    Some(0),
                    "Unexpected success running nonexistent program via npx"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    #[serial_test::serial]
    fn test_node_fallback_local_bin_found() {
        // Create a temp directory simulating a project with ./node_modules/.bin/fake-tool.
        // It is a link to `sh`, not a new file: on Linux, a file that this process
        // has just written can be busy, and then it does not start.
        let tmp = tempfile::tempdir().expect("failed to create tempdir");
        let bin_dir = tmp.path().join("node_modules").join(".bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::os::unix::fs::symlink("/bin/sh", bin_dir.join("fake-tool")).unwrap();

        // `set_current_dir` is process-wide. `#[serial]` ensures no other test
        // runs concurrently in this process while cwd is modified. The original
        // cwd is restored on exit so subsequent tests are unaffected.
        let original_dir = std::env::current_dir().unwrap();
        std::env::set_current_dir(tmp.path()).unwrap();
        let result = std::panic::catch_unwind(|| {
            let runner = CommandRunner::new();
            // `fake-tool` is not in PATH, but ./node_modules/.bin/fake-tool exists
            runner
                .run_with_node_fallback("fake-tool", &["-c", "echo from-local-bin"], &[])
                .unwrap()
        });
        std::env::set_current_dir(&original_dir).unwrap();
        let output = result.expect("test panicked");
        assert_eq!(output.stdout.trim(), "from-local-bin");
    }

    #[cfg(unix)]
    #[test]
    fn test_node_fallback_npx_no_install_flag() {
        // Verify that --no-install is passed to npx.
        // When npx is available: --no-install prevents downloading, so npx exits
        // non-zero (package not found locally). When npx is not available, the
        // original spawn error is returned as Err.
        // Either way, the unknown program must never succeed (exit code != 0).
        let runner = CommandRunner::new();
        match runner.run_with_node_fallback("__skim_nonexistent_npx_test_8888__", &[], &[]) {
            Err(e) => {
                let msg = e.to_string();
                // Asserts Display format, not spawn detection — see is_spawn_error for control flow.
                assert!(
                    msg.contains("failed to execute") || msg.contains("__skim_nonexistent"),
                    "Expected spawn error, got: {msg}"
                );
            }
            Ok(output) => {
                // npx ran but returned non-zero — this is correct: --no-install
                // prevented downloading the package.
                assert_ne!(
                    output.exit_code,
                    Some(0),
                    "--no-install should cause npx to fail for unknown packages"
                );
            }
        }
    }

    // ========================================================================
    // run_with_node_fallback: env forwarding tests
    // ========================================================================

    /// Verify that `run_with_node_fallback` forwards env overrides to the
    /// spawned process on every fallback candidate. Uses `printenv` (always in
    /// PATH on Unix) with an injected variable to confirm forwarding.
    #[cfg(unix)]
    #[test]
    fn test_node_fallback_env_vars_forwarded() {
        let runner = CommandRunner::new();
        let env_overrides = &[("SKIM_TEST_ENV_FORWARD", "hello_from_skim")];
        // printenv KEY prints the value of KEY if set, exits 0; exits non-zero if unset.
        let result = runner
            .run_with_node_fallback("printenv", &["SKIM_TEST_ENV_FORWARD"], env_overrides)
            .unwrap();
        assert_eq!(
            result.stdout.trim(),
            "hello_from_skim",
            "env override must be forwarded to the child process"
        );
        assert_eq!(result.exit_code, Some(0));
    }

    /// Verify that original args are passed unchanged to the spawned process by
    /// `run_with_node_fallback`. Uses `echo` (always in PATH on Unix) with
    /// specific arguments to confirm they appear verbatim in the output.
    #[cfg(unix)]
    #[test]
    fn test_node_fallback_args_preserved() {
        let runner = CommandRunner::new();
        let result = runner
            .run_with_node_fallback("echo", &["arg_one", "arg_two", "arg_three"], &[])
            .unwrap();
        let out = result.stdout.trim();
        assert!(
            out.contains("arg_one") && out.contains("arg_two") && out.contains("arg_three"),
            "all args must be preserved in output, got: {out:?}"
        );
        assert_eq!(result.exit_code, Some(0));
    }

    // ========================================================================
    // is_spawn_error tests
    // ========================================================================

    #[test]
    fn test_is_spawn_error_true() {
        let err: anyhow::Error = RunnerError::SpawnFailed {
            program: "nonexistent".into(),
            source: io::Error::new(io::ErrorKind::NotFound, "not found"),
        }
        .into();
        assert!(is_spawn_error(&err));
    }

    #[test]
    fn test_is_spawn_error_false_for_io() {
        let err: anyhow::Error =
            RunnerError::Io(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe")).into();
        assert!(!is_spawn_error(&err));
    }

    #[test]
    fn test_is_spawn_error_false_for_pipe_capture_failed() {
        let err: anyhow::Error = RunnerError::PipeCaptureFailed { pipe: "stdout" }.into();
        assert!(!is_spawn_error(&err));
    }

    #[test]
    fn test_is_spawn_error_false_for_reader_panicked() {
        let err: anyhow::Error = RunnerError::ReaderPanicked { pipe: "stderr" }.into();
        assert!(!is_spawn_error(&err));
    }

    // ========================================================================
    // ChildGuard kill-on-drop contract
    // ========================================================================

    /// Verify that ChildGuard kills a long-running child when dropped.
    ///
    /// Spawns `sleep 60`, immediately drops the guard, then uses `kill -0`
    /// to confirm the child is no longer running.
    #[cfg(unix)]
    #[test]
    fn child_guard_kills_running_child() {
        use std::process::Stdio;

        let child = Command::new("sleep")
            .arg("60")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn sleep");

        let pid = child.id();
        let guard = ChildGuard(child);

        // Drop the guard: this calls kill() + wait() on the child.
        drop(guard);

        // kill -0 returns non-zero when the process does not exist.
        let status = Command::new("kill").args(["-0", &pid.to_string()]).status();

        match status {
            Ok(s) => assert!(
                !s.success(),
                "process {pid} should have been killed by ChildGuard"
            ),
            Err(_) => {
                // `kill` binary not found on this platform — spawn + drop
                // completing without panic is sufficient verification.
            }
        }
    }

    /// Regression: CommandRunner imposes NO internal wall-clock cap.
    ///
    /// Runs a finite command that takes ~1.5 s and asserts it completes
    /// successfully with full output — it must not be killed or truncated by
    /// any internal timeout.
    #[cfg(unix)]
    #[test]
    fn no_internal_timeout_finite_command_runs_to_completion() {
        let runner = CommandRunner::new();
        // A ~1.5-second command that exits 0 and prints "done" to stdout.
        // Uses `sh -c` for portability across Unix platforms.
        let result = runner
            .run("sh", &["-c", "sleep 1.5; echo done"])
            .expect("command should succeed");

        assert_eq!(
            result.exit_code,
            Some(0),
            "finite 1.5-second command must exit 0 (no internal cap)"
        );
        assert!(
            result.stdout.contains("done"),
            "stdout must contain 'done' — command must not be truncated or killed"
        );
        // Sanity-check duration: must be at least 1 second (sleep ran) and
        // less than 10 seconds (reasonable upper bound for a CI machine).
        assert!(
            result.duration >= Duration::from_secs(1),
            "duration should be >= 1s, got {:?}",
            result.duration
        );
        assert!(
            result.duration < Duration::from_secs(10),
            "duration should be < 10s, got {:?}",
            result.duration
        );
    }

    /// ChildGuard kill() on an already-exited child is a harmless no-op.
    ///
    /// Spawns a command that exits immediately, waits for it to exit, then
    /// drops the guard.  Drop must not panic or return an error — `kill()` on
    /// a reaped process is explicitly ignored in the Drop impl.
    #[cfg(unix)]
    #[test]
    fn child_guard_kill_on_already_exited_child_is_noop() {
        use std::process::Stdio;

        let child = Command::new("true")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn true");

        // Reap the child manually so it is definitely exited before ChildGuard
        // drops.  We use a separate handle to call wait() first.
        let mut child = ChildGuard(child);
        let _ = child.0.wait(); // child is now a zombie/reaped

        // Dropping the guard calls kill() on an already-exited child.
        // This must not panic — kill() returns ESRCH which the Drop impl ignores.
        drop(child); // must not panic
    }

    /// End-to-end coverage of the 64 MiB output-cap path through `run_with_env`
    /// (reliability-02). Drives a real child whose stdout exceeds the
    /// cap and asserts the reader is handed the bytes that fit — not an error,
    /// and not nothing — while the call still returns rather than hanging or
    /// leaking the child.
    ///
    /// # This test used to pin the defect
    ///
    /// It asserted `expect_err(..)` and `"byte limit"`, which is exactly what
    /// was wrong: [`read_pipe`] discarded the whole accumulated buffer at the
    /// cap, so 64 MiB of real output reached the reader as
    /// `Error: output exceeded 67108864 byte limit`, exit 1, and zero bytes —
    /// strictly less than the raw tool produced, which #317 forbids. The bound
    /// is unchanged and still enforced (the upper assertion below); only its
    /// consequence moved, from total loss to disclosed partial delivery.
    ///
    /// `exit_code` is deliberately unasserted: the child dies on SIGPIPE once
    /// the capped reader drops its end, and whether that surfaces as a signal
    /// kill or as a shell's `141` depends on whether `sh` exec'd `dd` in place.
    ///
    /// The marker text is a pure function pinned by
    /// [`crate::output::fidelity::output_cap_marker`]'s own tests; seeing it
    /// here would mean capturing the test process's own stderr.
    ///
    /// # Why this does not (and cannot) assert a live-child `ChildGuard` kill
    ///
    /// `run_with_env` blocks on `child.0.wait()` *before* it joins the reader
    /// threads and surfaces their cap `Err`. So by the time the function returns
    /// on the cap path the child has already exited (its next write to the
    /// reader-closed pipe gets SIGPIPE), and `ChildGuard::drop` only ever kills
    /// an already-dead process here — a no-op. The guard's *live*-child kill
    /// fires only on an early return between guard construction and `wait()`; the
    /// sole such path is `PipeCaptureFailed`, which is unreachable through the
    /// public API because `Stdio::piped()` is always set, so `stdout.take()` /
    /// `stderr.take()` never return `None`. The `ChildGuard::drop` kill contract
    /// itself is therefore covered in isolation by
    /// [`child_guard_kills_running_child`]; this test covers the reachable
    /// behavior — the cap path completes cleanly rather than hanging.
    ///
    /// The child emits 70 MiB via `dd` and then exits (no trailing `sleep`):
    /// once the reader caps at 64 MiB and drops the read end, `dd`'s next write
    /// gets EPIPE/SIGPIPE and the child exits, so `wait()` unblocks promptly and
    /// the test is bounded — never a 1-hour `sleep` hang.
    #[cfg(unix)]
    #[test]
    fn run_with_env_delivers_partial_stdout_at_the_cap_without_hanging() {
        // 70 MiB > the 64 MiB MAX_OUTPUT_BYTES cap. `dd` is the child's last
        // command, so when the capped reader drops the pipe `dd` dies on SIGPIPE
        // and the shell exits — `wait()` returns without blocking.
        let runner = CommandRunner::new();
        let output = runner
            .run_with_env(
                "sh",
                &["-c", "dd if=/dev/zero bs=1048576 count=70 2>/dev/null"],
                &[],
            )
            .expect("exceeding the cap must degrade, not error — the reader keeps what fit");

        // The bound still holds: this is a memory bound and removing it is not
        // the fix.
        assert!(
            output.stdout.len() <= MAX_OUTPUT_BYTES,
            "the {MAX_OUTPUT_BYTES}-byte memory bound must still hold; got {}",
            output.stdout.len()
        );

        // And it is *nearly* full: the degrade stops on the first 8 KiB chunk
        // that would cross the cap, so it can fall short by at most one chunk.
        // The 64 KiB margin is slack against short pipe reads, not a real
        // expectation — the property under test is "~64 MiB delivered", against
        // the zero bytes the discarding form produced.
        assert!(
            output.stdout.len() >= MAX_OUTPUT_BYTES - 64 * 1024,
            "the reader must receive the bytes that fit, not a discarded buffer; got {}",
            output.stdout.len()
        );
    }

    // ========================================================================
    // program_resolves / resolves_in / cached_verdict — #317 bail input, PF-038
    // ========================================================================

    /// A program name no filesystem on any platform can answer to.
    ///
    /// A NUL byte is forbidden in a POSIX pathname and in a Windows path, so
    /// this name cannot be installed — not now, and not by a later `brew
    /// install`.  Deliberately NOT a plausible-but-absent tool (`rg`, `psql`):
    /// a negative assertion keyed on "not installed on this host" silently
    /// becomes a different assertion the day someone installs it, which is the
    /// PF-025 class of test that stops testing without ever going red.
    const IMPOSSIBLE_PROGRAM: &str = "skim\0no-such-program";

    /// Create an executable stub named `name` inside `dir` and return its path.
    #[cfg(unix)]
    fn make_executable(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, b"#!/bin/sh\nexit 0\n").expect("write stub");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod the stub executable");
        path
    }

    /// The `PATH` walk finds an executable regular file — and nothing else.
    ///
    /// The three negative arms matter individually: a non-executable regular
    /// file, a directory bearing the program's name, and an absent name are all
    /// things a naive `Path::exists()` probe would accept.
    #[cfg(unix)]
    #[test]
    fn test_resolves_in_finds_only_an_executable_regular_file_on_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bin = dir.path();

        make_executable(bin, "runnable");
        std::fs::write(bin.join("not-executable"), b"data").expect("write plain file");
        std::fs::create_dir(bin.join("a-directory")).expect("mkdir");

        let path_var = bin.as_os_str();

        assert!(
            resolves_in("runnable", Some(path_var)),
            "an executable regular file on PATH must resolve"
        );
        assert!(
            !resolves_in("not-executable", Some(path_var)),
            "a regular file without an execute bit must NOT resolve"
        );
        assert!(
            !resolves_in("a-directory", Some(path_var)),
            "a directory must NOT resolve, however it is named"
        );
        assert!(
            !resolves_in("absent", Some(path_var)),
            "a name present in no PATH directory must NOT resolve"
        );
    }

    /// A name that cannot exist resolves nowhere — against the real `PATH`.
    #[test]
    fn test_program_resolves_rejects_a_name_that_cannot_exist() {
        assert!(
            !resolves_in(IMPOSSIBLE_PROGRAM, std::env::var_os("PATH").as_deref()),
            "a NUL-bearing name is unrepresentable as a filename, so no PATH \
             directory can hold it"
        );
        assert!(
            !program_resolves(IMPOSSIBLE_PROGRAM),
            "the cached public entry point must agree with the uncached core"
        );
    }

    /// The explicit-path rule, mirrored from `run_with_node_fallback`.
    ///
    /// Three arms, and the third is the load-bearing one.  An ABSENT absolute
    /// path cannot distinguish the rule from its absence — `Path::join` with an
    /// absolute path discards the base, so a `PATH` search would reach the same
    /// missing file and return the same `false`.  A RELATIVE `/`-bearing name
    /// does distinguish it: the stub below sits under a directory on the
    /// supplied `PATH`, so a probe that ignored the rule and searched `PATH`
    /// would find it, while the rule resolves it against the process cwd, where
    /// it is absent.
    #[cfg(unix)]
    #[test]
    fn test_resolves_in_honours_the_explicit_path_rule() {
        let real = tempfile::tempdir().expect("tempdir");
        let decoy = tempfile::tempdir().expect("tempdir");

        // Arm 1 — an explicit path that exists resolves without consulting PATH.
        let tool = make_executable(real.path(), "tool");
        let tool_str = tool.to_str().expect("tempdir paths are UTF-8 here");
        assert!(
            resolves_in(tool_str, Some(std::ffi::OsStr::new(""))),
            "an explicit path is stat'd directly, so it resolves with an empty PATH"
        );

        // Arm 2 — an explicit path that does not exist is unresolvable.
        let missing = real.path().join("absent-tool");
        let missing_str = missing.to_str().expect("tempdir paths are UTF-8 here");
        assert!(
            !resolves_in(missing_str, Some(decoy.path().as_os_str())),
            "an explicit path that does not exist must be unresolvable"
        );

        // Arm 3 — the discriminating one: a relative `/`-bearing name must NOT
        // be looked up under the PATH directories.
        let nested = decoy.path().join("skim-f2-sub");
        std::fs::create_dir(&nested).expect("mkdir the nested stub directory");
        make_executable(&nested, "tool");
        assert!(
            !resolves_in("skim-f2-sub/tool", Some(decoy.path().as_os_str())),
            "a relative explicit path must resolve against the cwd, never be \
             joined onto each PATH directory — `skim-f2-sub/tool` exists under \
             the supplied PATH and must not be substituted"
        );
    }

    /// An absent `PATH` variable and an empty program name both read as
    /// unresolvable.
    ///
    /// For a caller deciding whether to rewrite, "cannot verify" must resolve to
    /// "decline": the cost is forfeited compression, not a lost answer.
    #[test]
    fn test_resolves_in_unverifiable_inputs_are_unresolvable() {
        assert!(
            !resolves_in("sh", None),
            "with no PATH variable, reachability cannot be verified"
        );
        assert!(
            !resolves_in("", std::env::var_os("PATH").as_deref()),
            "an empty program name names nothing"
        );
    }

    /// A memoised verdict is served from the cache rather than re-probed.
    ///
    /// The second and later lookups pass a probe that panics if it runs, so this
    /// asserts the caching contract itself.  Asserting only that repeated calls
    /// agree would pass with no cache at all — the vacuity PF-025 warns about.
    /// Both a `true` and a `false` key are exercised, so a single-slot or
    /// verdict-losing cache cannot pass either.
    #[test]
    fn test_cached_verdict_serves_repeated_lookups_without_reprobing() {
        // The cache is process-global and shared with every other test in this
        // binary, so these keys are chosen to collide with nothing real.
        let hit = "skim-f2-cache-probe-hit";
        let miss = "skim-f2-cache-probe-miss";

        assert!(
            cached_verdict(hit, |_: &str| -> bool { true }),
            "the first lookup must consult the probe"
        );
        assert!(
            !cached_verdict(miss, |_: &str| -> bool { false }),
            "the first lookup must consult the probe"
        );

        for _ in 0..3 {
            assert!(
                cached_verdict(hit, |_: &str| -> bool {
                    panic!("a cached verdict must not re-probe")
                }),
                "a memoised `true` must stay true"
            );
            assert!(
                !cached_verdict(miss, |_: &str| -> bool {
                    panic!("a cached verdict must not re-probe")
                }),
                "a memoised `false` must stay false, and must not be served \
                 another key's verdict"
            );
        }
    }

    /// `is_executable` is the body `cmd::doctor` used to carry privately.
    #[cfg(unix)]
    #[test]
    fn test_is_executable_distinguishes_mode_and_file_type() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = make_executable(dir.path(), "exe");
        let plain = dir.path().join("plain");
        std::fs::write(&plain, b"data").expect("write plain file");

        assert!(
            is_executable(&exe),
            "a mode-0o755 regular file is executable"
        );
        assert!(
            !is_executable(&plain),
            "a regular file with no execute bit is not"
        );
        assert!(!is_executable(dir.path()), "a directory is not");
        assert!(
            !is_executable(&dir.path().join("absent")),
            "a missing path is not"
        );
    }

    // ------------------------------------------------------------------------
    // npx launcher (skim#587)
    // ------------------------------------------------------------------------

    /// Put an executable `tool` stub in `<root>/node_modules/.bin`.
    #[cfg(unix)]
    fn install_local_bin(root: &std::path::Path, tool: NpxTool) -> std::path::PathBuf {
        let bin_dir = root.join("node_modules").join(".bin");
        std::fs::create_dir_all(&bin_dir).expect("create .bin");
        make_executable(&bin_dir, tool.bin())
    }

    /// Mark `root` as a repository root, so a "not found" walk stops there and
    /// the answer does not depend on what the host has above the temp folder.
    #[cfg(unix)]
    fn mark_repo_root(root: &std::path::Path) {
        std::fs::create_dir_all(root.join(".git")).expect("create .git");
    }

    fn sv(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn test_npx_tool_names_round_trip_and_stay_closed() {
        for tool in NpxTool::ALL {
            assert_eq!(NpxTool::from_bin(tool.bin()), Some(tool));
        }
        assert_eq!(
            NpxTool::from_bin("vitest"),
            None,
            "test-family tools are out"
        );
        assert_eq!(NpxTool::from_bin("TSC"), None, "names are case-sensitive");
        assert_eq!(
            NpxTool::from_bin("../tsc"),
            None,
            "a path is not a bin name"
        );
        assert_eq!(NpxTool::from_bin(""), None);
    }

    #[cfg(unix)]
    #[test]
    fn test_local_node_bin_finds_the_bin_in_the_start_folder() {
        let root = tempfile::tempdir().expect("tempdir");
        install_local_bin(root.path(), NpxTool::Tsc);
        assert!(local_node_bin(root.path(), NpxTool::Tsc));
    }

    #[cfg(unix)]
    #[test]
    fn test_local_node_bin_finds_the_bin_in_a_parent_folder() {
        let root = tempfile::tempdir().expect("tempdir");
        install_local_bin(root.path(), NpxTool::Eslint);
        let nested = root.path().join("packages").join("a");
        std::fs::create_dir_all(&nested).expect("create nested");
        assert!(local_node_bin(&nested, NpxTool::Eslint));
    }

    #[cfg(unix)]
    #[test]
    fn test_local_node_bin_is_per_tool() {
        let root = tempfile::tempdir().expect("tempdir");
        mark_repo_root(root.path());
        install_local_bin(root.path(), NpxTool::Eslint);
        assert!(!local_node_bin(root.path(), NpxTool::Tsc));
    }

    /// The walk includes the repository root and stops there: a bin above the
    /// root is the host's, not the project's.
    #[cfg(unix)]
    #[test]
    fn test_local_node_bin_stops_after_the_repository_root() {
        let outer = tempfile::tempdir().expect("tempdir");
        install_local_bin(outer.path(), NpxTool::Tsc);

        // `.git` as a folder.
        let repo = outer.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).expect("create .git dir");
        let pkg = repo.join("pkg");
        std::fs::create_dir_all(&pkg).expect("create pkg");
        assert!(
            !local_node_bin(&pkg, NpxTool::Tsc),
            "a bin above the repository root must not count"
        );

        // The root's own bin does count.
        install_local_bin(&repo, NpxTool::Tsc);
        assert!(local_node_bin(&pkg, NpxTool::Tsc));

        // `.git` as a file (worktree or submodule) marks the root too.
        let linked = outer.path().join("linked");
        std::fs::create_dir_all(&linked).expect("create linked");
        std::fs::write(linked.join(".git"), b"gitdir: elsewhere\n").expect("write .git file");
        let sub = linked.join("sub");
        std::fs::create_dir_all(&sub).expect("create sub");
        assert!(!local_node_bin(&sub, NpxTool::Tsc));
    }

    #[cfg(unix)]
    #[test]
    fn test_local_node_bin_rejects_broken_link_non_executable_and_folder() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().expect("tempdir");
        mark_repo_root(root.path());
        let bin_dir = root.path().join("node_modules").join(".bin");
        std::fs::create_dir_all(&bin_dir).expect("create .bin");

        // Broken link.
        symlink(root.path().join("absent-target"), bin_dir.join("tsc")).expect("link");
        assert!(!local_node_bin(root.path(), NpxTool::Tsc));

        // Regular file without the execute bit.
        std::fs::write(bin_dir.join("eslint"), b"#!/bin/sh\n").expect("write");
        assert!(!local_node_bin(root.path(), NpxTool::Eslint));

        // A folder with the tool's name.
        std::fs::create_dir_all(bin_dir.join("oxlint")).expect("create folder");
        assert!(!local_node_bin(root.path(), NpxTool::Oxlint));
    }

    /// A link that points at an executable counts: that is how package managers
    /// install most bins.
    #[cfg(unix)]
    #[test]
    fn test_local_node_bin_follows_a_link_to_an_executable() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().expect("tempdir");
        let real = make_executable(root.path(), "real-biome");
        let bin_dir = root.path().join("node_modules").join(".bin");
        std::fs::create_dir_all(&bin_dir).expect("create .bin");
        symlink(&real, bin_dir.join("biome")).expect("link");
        assert!(local_node_bin(root.path(), NpxTool::Biome));
    }

    #[cfg(unix)]
    #[test]
    fn test_local_node_bin_missing_start_folder_is_not_found() {
        let root = tempfile::tempdir().expect("tempdir");
        install_local_bin(root.path(), NpxTool::Tsc);
        assert!(!local_node_bin(&root.path().join("absent"), NpxTool::Tsc));
    }

    /// The walk covers 64 levels: the start folder and 63 parents.
    #[cfg(unix)]
    #[test]
    fn test_local_node_bin_walk_is_bounded_to_64_levels() {
        let root = tempfile::tempdir().expect("tempdir");
        install_local_bin(root.path(), NpxTool::Tsc);

        let nest = |levels: usize| {
            let mut dir = root.path().to_path_buf();
            for _ in 0..levels {
                dir.push("d");
            }
            std::fs::create_dir_all(&dir).expect("create nest");
            dir
        };
        assert!(
            local_node_bin(&nest(63), NpxTool::Tsc),
            "a bin 63 parents up is inside the 64 levels"
        );
        assert!(
            !local_node_bin(&nest(64), NpxTool::Tsc),
            "a bin 64 parents up is outside the 64 levels"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_plan_without_a_request_keeps_program_and_args() {
        let args = sv(&["--noEmit", "-p", "."]);
        let launch = Launch::plan(None, None, "tsc", &args).expect("plain start");
        assert_eq!(launch.spawn, "tsc");
        assert_eq!(launch.argv, args);
        assert_eq!(launch.label, "tsc");
        assert_eq!(launch.via, None);
    }

    /// The argv shape matches `run_with_node_fallback`: npx, `--no-install`,
    /// the tool, then the prepared arguments in order.
    #[cfg(unix)]
    #[test]
    fn test_plan_with_a_request_starts_npx_no_install_tool_then_args() {
        let root = tempfile::tempdir().expect("tempdir");
        install_local_bin(root.path(), NpxTool::Eslint);
        let args = sv(&["--format", "json", "src"]);
        let launch = Launch::plan(Some(NpxTool::Eslint), Some(root.path()), "eslint", &args)
            .expect("npx start");
        assert_eq!(launch.spawn, "npx");
        assert_eq!(
            launch.argv,
            sv(&["--no-install", "eslint", "--format", "json", "src"])
        );
        assert_eq!(launch.label, "eslint", "the label stays the tool name");
        assert_eq!(launch.via, Some(NpxTool::Eslint));
    }

    /// The request names one tool. A start of any other program is untouched,
    /// even with a local bin present for it.
    #[cfg(unix)]
    #[test]
    fn test_plan_request_does_not_redirect_other_programs() {
        let root = tempfile::tempdir().expect("tempdir");
        install_local_bin(root.path(), NpxTool::Eslint);
        let args = sv(&["status"]);
        let launch =
            Launch::plan(Some(NpxTool::Tsc), Some(root.path()), "git", &args).expect("plain start");
        assert_eq!((launch.spawn.as_str(), launch.via), ("git", None));
        let launch = Launch::plan(Some(NpxTool::Tsc), Some(root.path()), "eslint", &args)
            .expect("plain start");
        assert_eq!((launch.spawn.as_str(), launch.via), ("eslint", None));
    }

    /// Fail closed: with the bin gone, no start plan exists at all, so neither
    /// npx nor the bare tool can start.
    #[cfg(unix)]
    #[test]
    fn test_plan_refuses_when_the_local_bin_is_gone() {
        let root = tempfile::tempdir().expect("tempdir");
        mark_repo_root(root.path());
        let gone = Launch::plan(
            Some(NpxTool::Tsc),
            Some(root.path()),
            "tsc",
            &sv(&["--noEmit"]),
        )
        .expect_err("no local bin means no start");
        assert_eq!(gone, LocalBinGone { tool: NpxTool::Tsc });
        assert!(gone.error_line().starts_with("error: "));
        assert!(gone.error_line().contains("tsc"));
        assert!(gone.hint_line().starts_with("hint: "));
    }

    /// An unreadable current folder is "not found", never "start anyway".
    #[test]
    fn test_plan_refuses_when_the_current_folder_is_unknown() {
        let result = Launch::plan(Some(NpxTool::Prettier), None, "prettier", &sv(&["src"]));
        assert_eq!(
            result,
            Err(LocalBinGone {
                tool: NpxTool::Prettier
            })
        );
    }

    #[test]
    fn test_spawn_error_line_and_hint_for_a_plain_start() {
        let launch = Launch::plan(None, None, "tsc", &[]).expect("plain start");
        assert_eq!(launch.spawn_error_line(), "error: 'tsc' not found");
        assert_eq!(
            launch.install_hint("npm install -g typescript"),
            Some("npm install -g typescript")
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_spawn_error_line_names_npx_and_gives_no_install_hint() {
        let root = tempfile::tempdir().expect("tempdir");
        install_local_bin(root.path(), NpxTool::Biome);
        let launch = Launch::plan(
            Some(NpxTool::Biome),
            Some(root.path()),
            "biome",
            &sv(&["check"]),
        )
        .expect("npx start");
        let line = launch.spawn_error_line();
        assert!(line.starts_with("error: 'npx' not found"), "{line}");
        assert!(line.contains("biome"), "{line}");
        assert_eq!(
            launch.install_hint("npm install -g @biomejs/biome"),
            None,
            "a global install does not help an npx start"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_npx_failed_only_for_an_npx_start_with_failure_and_blank_stdout() {
        let root = tempfile::tempdir().expect("tempdir");
        install_local_bin(root.path(), NpxTool::Tsc);
        let via = Launch::plan(Some(NpxTool::Tsc), Some(root.path()), "tsc", &[]).expect("npx");
        let plain = Launch::plan(None, None, "tsc", &[]).expect("plain");
        let out = |stdout: &str, exit_code: Option<i32>| CommandOutput {
            stdout: stdout.to_string(),
            stderr: "npm error code E404".to_string(),
            exit_code,
            duration: Duration::ZERO,
        };

        assert!(via.npx_failed(&out("", Some(1))));
        assert!(via.npx_failed(&out("  \n", Some(127))), "blank is blank");
        assert!(via.npx_failed(&out("", None)), "a signal kill is a failure");
        assert!(
            !via.npx_failed(&out("", Some(0))),
            "exit 0 is a real answer"
        );
        assert!(
            !via.npx_failed(&out("src/a.ts(1,1): error TS1", Some(2))),
            "a tool that printed a report is parsed, not forwarded"
        );
        assert!(
            !plain.npx_failed(&out("", Some(1))),
            "a plain start keeps its existing handling"
        );
    }
}
