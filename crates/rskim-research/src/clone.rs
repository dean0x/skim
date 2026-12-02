//! Pinned corpus clones and bounded subprocesses for the search scoreboard.
//!
//! [`ensure_pinned_history_clone`] and [`verify_pinned_clone`] manage the
//! corpus clones. [`git_output_with_timeout`] runs a command under a hard
//! deadline. [`output_with_timeout_capped`] also limits captured bytes.
//! [`exchange_with_timeout_capped`] keeps stdin open until a response arrives.
//! [`extract_repo_name`] names a clone folder from its URL.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command};

use anyhow::Context;

/// The folder name of the repository at `url`: the last path segment without
/// a `.git` suffix.
///
/// # Errors
///
/// Returns an error when the URL has no last segment, or the name could leave
/// the corpus folder (`.`, `..`, or a separator in it).
pub fn extract_repo_name(url: &str) -> anyhow::Result<String> {
    let name = url
        .rsplit('/')
        .next()
        .map(|s| s.trim_end_matches(".git").to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("cannot extract repo name from URL: {url}"))?;

    // Reject names that would escape the corpus directory via path traversal.
    if name == "." || name == ".." || name.contains('/') || name.contains('\\') {
        anyhow::bail!("unsafe repo name extracted from URL (path traversal): {name:?}");
    }

    Ok(name)
}

/// Timeout for any single `git` subprocess (seconds).
const GIT_SUBPROCESS_TIMEOUT_SECS: u64 = 300;

/// How long a timed-out call waits, after the kill, for the wait closure to
/// hand back. The kill closes every pipe the child's process group held, so
/// the closure normally returns at once; past this grace its thread is left
/// to finish on its own rather than block the caller.
const KILL_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Spawn `cmd` as the leader of a new process group (Unix), so a timeout can
/// kill it together with every descendant it started.
fn spawn_in_own_group(cmd: &mut std::process::Command) -> io::Result<std::process::Child> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn()
}

/// A concurrent fork can retain a private executable's write descriptor until
/// exec. Retry only ETXTBSY from spawn, never a command that already started.
fn retry_busy_spawn<T>(mut spawn: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const MAX_ATTEMPTS: usize = 5;
    for _ in 1..MAX_ATTEMPTS {
        match spawn() {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            result => return result,
        }
    }
    spawn()
}

/// SIGKILL the process group `child_id` leads (see [`spawn_in_own_group`]),
/// and the child itself. Unix only.
#[cfg(unix)]
fn kill_process_tree(child_id: u32) {
    let Ok(pid) = libc::pid_t::try_from(child_id) else {
        return;
    };
    // SAFETY: kill(2) takes no pointers. A negative pid addresses the process
    // group whose id is `pid`: the child leads it (process_group(0)), so this
    // reaches every descendant that did not move to a group of its own. A
    // group or process that is already gone makes the call fail harmlessly.
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
        libc::kill(pid, libc::SIGKILL);
    }
}

/// Kill the process tree rooted at `child_id` (`taskkill /T` on Windows).
#[cfg(not(unix))]
fn kill_process_tree(child_id: u32) {
    // TerminateProcess via taskkill is the portable option without the
    // `Child` handle, which the wait thread owns.
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/T", "/PID", &child_id.to_string()])
        .status();
}

/// Hand a child spawned by [`spawn_in_own_group`] to a wait closure on a
/// background thread, and enforce a hard deadline. Returns `Err` if the
/// wait closure returns an error or the deadline expires.
///
/// The wait strategy is parameterised so callers can use either `Child::wait`
/// (discard output) or `Child::wait_with_output` (capture stdout/stderr)
/// without duplicating the channel/kill/join boilerplate.
///
/// # Deadline
///
/// On timeout the child's whole process group is killed (SIGKILL on Unix,
/// `taskkill /F /T` on Windows) using the pid captured before the child moved
/// onto the background thread. A descendant that inherited the child's
/// stdout/stderr would otherwise keep the pipes open and the output reader
/// blocked until it exits. The call then waits at most [`KILL_GRACE`] for the
/// thread: it returns within `timeout_secs` plus that grace whatever the
/// process tree does, and its error reports the time it actually took.
fn run_with_timeout<F, T>(
    child: std::process::Child,
    label: &str,
    timeout_secs: u64,
    wait_fn: F,
) -> anyhow::Result<T>
where
    F: FnOnce(std::process::Child) -> std::io::Result<T> + Send + 'static,
    T: Send + 'static,
{
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let start = Instant::now();
    // Capture the pid before moving `child` onto the background thread so we
    // can kill it without needing the `Child` handle back from the thread.
    let child_id = child.id();
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = tx.send(wait_fn(child));
    });

    match rx.recv_timeout(Duration::from_secs(timeout_secs)) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(e)) => Err(io::Error::new(e.kind(), format!("{label} wait error: {e}")).into()),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            kill_process_tree(child_id);
            Err(io::Error::other(format!("{label} wait worker failed")).into())
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            kill_process_tree(child_id);
            // Join only a thread that has finished: one still blocked on a
            // pipe held by a process outside the killed group is detached
            // (dropping its handle) instead of stretching the deadline.
            if rx.recv_timeout(KILL_GRACE).is_ok() {
                let _ = handle.join();
            }
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "{label} timed out after {timeout_secs}s: killed its process group and gave up after {:.1}s",
                    start.elapsed().as_secs_f64()
                ),
            )
            .into())
        }
    }
}

/// Spawn a command and wait for its output, killing it (and its process
/// group) if it exceeds `timeout_secs`. Returns the captured
/// [`std::process::Output`] on success.
///
/// The background thread uses `wait_with_output()`, so stdout and stderr are
/// captured for the caller. The `cmd` must have `stdout(Stdio::piped())` set
/// by the caller.
pub fn git_output_with_timeout(
    mut cmd: std::process::Command,
    label: &str,
    timeout_secs: u64,
) -> anyhow::Result<std::process::Output> {
    let child = spawn_in_own_group(&mut cmd).with_context(|| format!("spawning {label}"))?;
    run_with_timeout(child, label, timeout_secs, |c| c.wait_with_output())
}

/// The child output stream that exceeded its cap.
#[derive(Debug, PartialEq, Eq)]
pub enum OutputStream {
    Stdout,
    Stderr,
}

/// A stream produced more than `limit` bytes.
#[derive(Debug, PartialEq, Eq)]
pub struct CapHit {
    pub stream: OutputStream,
    pub limit: usize,
}

/// Captured output and the child's actual exit status.
#[derive(Debug)]
pub struct CappedOutput {
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub cap_hit: Option<CapHit>,
}

/// Run a command under a deadline and retain at most `max_bytes` per stream.
///
/// Either reader kills the process group when it reads the first excess byte.
/// Check `cap_hit` before the exit status. If both streams exceed their cap,
/// `cap_hit` names stdout. Output from a killed group can be incomplete.
///
/// This shares the spawn and deadline code with [`git_output_with_timeout`].
/// Only a spawn that reports a busy executable can be retried, at most four
/// times before the child starts. For piped input, use [`exchange_with_timeout_capped`].
///
/// # Errors
///
/// Returns an error if either output stream is not piped, the read limit
/// cannot be represented, spawn or capture fails, or the deadline expires.
#[must_use = "check the command result and its output cap"]
pub fn output_with_timeout_capped(
    cmd: Command,
    label: &str,
    timeout_secs: u64,
    max_bytes: usize,
) -> anyhow::Result<CappedOutput> {
    run_capped(
        cmd,
        label,
        timeout_secs,
        max_bytes,
        move |stdout, stdin, child_id, read_limit| {
            drop(stdin);
            read_capped(
                stdout,
                child_id,
                OutputStream::Stdout,
                max_bytes,
                read_limit,
                None,
            )
            .map(|captured| (captured, None))
        },
    )
}

/// Write `input` to piped stdin while both output streams drain.
/// Close stdin after `done` first accepts the accumulated stdout, or when stdout ends.
/// The predicate must return promptly and accept partial output. Capture continues
/// after stdin closes so the caller receives the final bytes and exit status.
///
/// The same deadline and per-stream caps as [`output_with_timeout_capped`]
/// apply to the whole exchange. If the child never reads stdin and exceeds a cap,
/// return the cap and the output prefix. Ignore `BrokenPipe` from stdin so the
/// caller can check the child's status and output. A cap takes precedence over
/// any other stdin write error.
///
/// # Errors
///
/// Returns an error for an unpiped stream, spawn or capture failure, an invalid
/// cap, a predicate panic, or an expired deadline.
#[must_use = "check the command result and its output cap"]
pub fn exchange_with_timeout_capped(
    cmd: Command,
    label: &str,
    timeout_secs: u64,
    max_bytes: usize,
    input: Vec<u8>,
    mut done: impl FnMut(&[u8]) -> bool + Send + 'static,
) -> anyhow::Result<CappedOutput> {
    run_capped(
        cmd,
        label,
        timeout_secs,
        max_bytes,
        move |stdout, stdin, child_id, read_limit| {
            let mut stdin = stdin.ok_or_else(|| io::Error::other("stdin must be piped"))?;
            let (close, keep_open) = std::sync::mpsc::sync_channel::<()>(0);
            let writer = std::thread::Builder::new().spawn(move || {
                if let Err(error) = stdin.write_all(&input) {
                    if error.kind() == io::ErrorKind::BrokenPipe {
                        return Ok(());
                    }
                    kill_process_tree(child_id);
                    return Err(error);
                }
                // The reader drops its sender on completion or error.
                let _ = keep_open.recv();
                Ok(())
            })?;
            let mut close = Some(close);
            // Catch a predicate panic before the capture worker loses its child
            // handle. Kill before the join to release a blocked stdin write.
            let captured = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                read_capped(
                    stdout,
                    child_id,
                    OutputStream::Stdout,
                    max_bytes,
                    read_limit,
                    Some(&mut |bytes| {
                        if close.is_some() && done(bytes) {
                            drop(close.take());
                        }
                    }),
                )
            }))
            .unwrap_or_else(|_| {
                kill_process_tree(child_id);
                Err(io::Error::other("reply predicate panicked"))
            });
            drop(close);
            let written = writer
                .join()
                .map_err(|_| io::Error::other("stdin writer failed"))?;
            Ok((captured?, written.err()))
        },
    )
}

type CapturedStream = (Vec<u8>, Option<CapHit>);
type CapturedStdout = (CapturedStream, Option<io::Error>);

fn run_capped(
    mut cmd: Command,
    label: &str,
    timeout_secs: u64,
    max_bytes: usize,
    capture_stdout: impl FnOnce(ChildStdout, Option<ChildStdin>, u32, u64) -> io::Result<CapturedStdout>
    + Send
    + 'static,
) -> anyhow::Result<CappedOutput> {
    let read_limit = max_bytes
        .checked_add(1)
        .and_then(|limit| u64::try_from(limit).ok())
        .context("output cap is too large")?;
    let child = retry_busy_spawn(|| spawn_in_own_group(&mut cmd))
        .with_context(|| format!("spawning {label}"))?;
    run_with_timeout(child, label, timeout_secs, move |child| {
        wait_capped(child, max_bytes, read_limit, capture_stdout)
    })
}

fn wait_capped(
    mut child: Child,
    max_bytes: usize,
    read_limit: u64,
    capture_stdout: impl FnOnce(ChildStdout, Option<ChildStdin>, u32, u64) -> io::Result<CapturedStdout>,
) -> io::Result<CappedOutput> {
    let child_id = child.id();
    let captured = (|| -> io::Result<_> {
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("stdout must be piped"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| io::Error::other("stderr must be piped"))?;
        let stderr_reader = std::thread::Builder::new().spawn(move || {
            read_capped(
                stderr,
                child_id,
                OutputStream::Stderr,
                max_bytes,
                read_limit,
                None,
            )
        })?;
        let stdout = capture_stdout(stdout, child.stdin.take(), child_id, read_limit)
            .inspect_err(|_| kill_process_tree(child_id));
        let stderr = stderr_reader
            .join()
            .map_err(|_| io::Error::other("stderr reader failed"))?;
        let ((stdout, stdout_hit), write_error) = stdout?;
        let (stderr, stderr_hit) = stderr?;
        let cap_hit = stdout_hit.or(stderr_hit);
        if let (None, Some(error)) = (&cap_hit, write_error) {
            return Err(error);
        }
        Ok((stdout, stderr, cap_hit))
    })();
    if captured.is_err() {
        kill_process_tree(child_id);
    }
    // Reap only after both readers finish so both can still use the group ID.
    let status = child.wait();
    let (stdout, stderr, cap_hit) = captured?;
    Ok(CappedOutput {
        status: status?,
        stdout,
        stderr,
        cap_hit,
    })
}

type ObserveBytes<'a> = &'a mut dyn FnMut(&[u8]);

fn read_retry_interrupted(reader: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
    const MAX_RETRIES: usize = 16;
    for _ in 0..MAX_RETRIES {
        match reader.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return result,
        }
    }
    reader.read(buffer)
}

fn read_capped(
    reader: impl Read,
    child_id: u32,
    stream: OutputStream,
    limit: usize,
    read_limit: u64,
    observe: Option<ObserveBytes<'_>>,
) -> io::Result<CapturedStream> {
    let mut bytes = Vec::new();
    let mut reader = reader.take(read_limit);
    if let Some(observe) = observe {
        let mut chunk = [0; 8192];
        // Each non-EOF read consumes at least one byte of the capped stream.
        for _ in 0..read_limit {
            let count = read_retry_interrupted(&mut reader, &mut chunk)
                .inspect_err(|_| kill_process_tree(child_id))?;
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&chunk[..count]);
            if bytes.len() > limit {
                break;
            }
            observe(&bytes);
        }
    } else {
        reader
            .read_to_end(&mut bytes)
            .inspect_err(|_| kill_process_tree(child_id))?;
    }
    let cap_hit = if bytes.len() > limit {
        kill_process_tree(child_id);
        bytes.truncate(limit);
        Some(CapHit { stream, limit })
    } else {
        None
    };
    Ok((bytes, cap_hit))
}

// ============================================================================
// Pinned full-history clone (search scoreboard corpora, #203)
// ============================================================================

/// Timeout (seconds) for the network-bound steps of a pinned-history clone:
/// `git clone` and the `git fetch origin <sha>` fallback. Reuses
/// [`GIT_SUBPROCESS_TIMEOUT_SECS`], the bound on a single git subprocess.
const PINNED_NETWORK_TIMEOUT_SECS: u64 = GIT_SUBPROCESS_TIMEOUT_SECS;

/// Timeout (seconds) for the local steps of a pinned-history clone:
/// `git checkout` and every reuse-verification command.
const PINNED_LOCAL_TIMEOUT_SECS: u64 = 120;

/// Maximum number of `git status` lines kept in a [`PinnedCloneState::Dirty`]
/// verdict (diagnostics only; the verdict itself is decided on emptiness).
const DIRTY_SAMPLE_MAX_LINES: usize = 20;

/// Name of the ownership marker written inside `<dest>/.git/` once a clone
/// created by [`ensure_pinned_history_clone`] exists. Living under `.git/`
/// keeps it invisible to `git status`, so it never makes the tree "dirty".
const OWNERSHIP_MARKER: &str = "skim-scoreboard-pinned-clone";

/// Security args shared by the network-bound git subprocesses of a
/// pinned-history clone: suppress credential prompts (fail fast on auth
/// errors) and reject corrupted or malicious objects.
///
/// Transfer fsck runs `index-pack --strict`, which promotes every fsck
/// warning to an error. Exactly one message id is downgraded:
/// `zeroPaddedFilemode` (a tree mode written as `040000` by old git
/// versions). It is cosmetic, and real corpora carry it: pallets/flask's
/// history does (object `0b404df8…`), so a strict clone of flask fails.
/// Every other check, including `hasDotgit` and the other path checks,
/// stays fatal.
const PINNED_CLONE_SECURITY_ARGS: [&str; 6] = [
    "-c",
    "credential.helper=",
    "-c",
    "transfer.fsckObjects=true",
    "-c",
    "fetch.fsck.zeroPaddedFilemode=ignore",
];

/// Environment variables that would redirect a `git -C <dest> …` command at a
/// different repository, index, or object store than the one at `dest` (they
/// are set, for example, when this code runs inside a git hook). Every git
/// subprocess spawned for a pinned clone removes them.
const GIT_REDIRECT_ENV_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
];

/// The state of a directory that should hold a pinned full-history clone, as
/// judged by [`verify_pinned_clone`].
///
/// Only [`PinnedCloneState::Reusable`] means "use it as is"; every other
/// variant names the first reuse condition that failed, so callers can report
/// why a clone was rejected (or, after a scoreboard run, what skim changed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinnedCloneState {
    /// `dest` is the root of a non-shallow repository, `HEAD` is the pinned
    /// commit, and `git status` (including ignored files) is empty.
    Reusable,
    /// `dest` does not exist.
    Missing,
    /// `dest` exists but is not the root of its own git repository: not a
    /// directory, a symlink, an empty or partial directory, or a directory
    /// whose repository toplevel is somewhere else.
    NotRepositoryRoot { detail: String },
    /// `HEAD` does not resolve to the pinned commit (`actual` is `None` when
    /// `HEAD` cannot be resolved at all).
    HeadMismatch {
        expected: String,
        actual: Option<String>,
    },
    /// The repository is a shallow clone; the temporal layer needs full
    /// history.
    Shallow,
    /// `git status --porcelain --untracked-files=all --ignored` is not empty.
    /// `sample` holds its first lines.
    Dirty { sample: String },
}

impl PinnedCloneState {
    /// Whether the clone can be reused as is.
    pub fn is_reusable(&self) -> bool {
        matches!(self, PinnedCloneState::Reusable)
    }
}

impl std::fmt::Display for PinnedCloneState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PinnedCloneState::Reusable => write!(f, "reusable"),
            PinnedCloneState::Missing => write!(f, "missing"),
            PinnedCloneState::NotRepositoryRoot { detail } => {
                write!(f, "not a repository root ({detail})")
            }
            PinnedCloneState::HeadMismatch { expected, actual } => match actual {
                Some(actual) => write!(f, "HEAD is {actual}, expected {expected}"),
                None => write!(f, "HEAD does not resolve, expected {expected}"),
            },
            PinnedCloneState::Shallow => write!(f, "shallow clone (full history required)"),
            PinnedCloneState::Dirty { sample } => write!(f, "working tree not clean:\n{sample}"),
        }
    }
}

/// Ensure `dest` is a full-history clone of `url`, checked out (detached) at
/// `commit`, reusing an existing clone when it is verifiably in that state.
///
/// # Reuse
///
/// An existing `dest` is reused, with no network access, only when
/// [`verify_pinned_clone`] reports [`PinnedCloneState::Reusable`]:
/// - `dest` is the toplevel of its own repository (repository discovery is
///   fenced at `dest`'s parent, so an empty directory inside some other
///   checkout never borrows that checkout's `HEAD`);
/// - `git rev-parse HEAD` equals `commit`;
/// - `git rev-parse --is-shallow-repository` is `false`;
/// - `git status --porcelain --untracked-files=all --ignored` is empty.
///
/// `--ignored` is stricter than a plain `status`: a file skim (or anything
/// else) writes into the corpus root is caught even when the corpus's own
/// `.gitignore` or the user's global excludes would hide it.
///
/// Otherwise `dest` is deleted and re-cloned **once**. A failure of that one
/// fresh clone (clone, fetch, checkout, or post-clone verification) is
/// returned as `Err` with no further retry; the scoreboard maps it to a
/// harness error, never to a regression.
///
/// # Deletion safety
///
/// `dest` is deleted only when it is an empty directory or carries the
/// ownership marker a previous call wrote into `dest/.git/`. Any other
/// non-reusable `dest` (say, a developer's own checkout that a mistyped
/// `--corpus-dir` points at) is left untouched and reported as an error.
///
/// # Clone shape
///
/// `git clone --no-checkout` with no `--depth` and no `--filter`: a shallow or
/// blobless clone would make the temporal layer fetch objects lazily. The
/// commit is then checked out with `checkout --detach`. If the commit is not
/// reachable from the cloned refs, `fetch origin <commit>` runs once and the
/// checkout is retried once. Every git subprocess is bounded by a timeout.
///
/// # Errors
///
/// Returns an error if `url` does not start with `https://`, if `commit` is
/// not a 40-character lowercase hex SHA, if a non-reusable `dest` is not
/// owned by this function, if any git subprocess fails to spawn, times out or
/// exits non-zero, or if the fresh clone fails verification.
pub fn ensure_pinned_history_clone(url: &str, commit: &str, dest: &Path) -> anyhow::Result<()> {
    if !url.starts_with("https://") {
        anyhow::bail!("ensure_pinned_history_clone: url must start with 'https://', got: {url}");
    }
    ensure_pinned_history_clone_from(url, commit, dest)
}

/// Report the [`PinnedCloneState`] of `dest` against the pinned `commit`.
///
/// Read-only: it never modifies `dest`. The scoreboard runs it before its
/// queries (through [`ensure_pinned_history_clone`]) and again after them, to
/// prove skim wrote nothing into the corpus root.
///
/// # Errors
///
/// Returns an error if `commit` is not a 40-character lowercase hex SHA, if
/// `dest` cannot be inspected, or if a git subprocess fails to spawn, times
/// out, or fails in a way that says nothing about `dest` (for example
/// `git status` itself erroring). A clean non-zero exit that answers a reuse
/// question (not a repository, `HEAD` unresolvable) is a verdict, not an
/// error.
pub fn verify_pinned_clone(dest: &Path, commit: &str) -> anyhow::Result<PinnedCloneState> {
    verify_pinned_clone_with(dest, commit, &default_git)
}

/// Verify with a caller-supplied Git command builder, for example one with a
/// private HOME and no inherited config. The builder must return a fresh
/// Git command without a subcommand or repository path.
pub fn verify_pinned_clone_with(
    dest: &Path,
    commit: &str,
    git: &dyn Fn() -> std::process::Command,
) -> anyhow::Result<PinnedCloneState> {
    validate_pinned_commit(commit)?;

    let meta = match std::fs::symlink_metadata(dest) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(PinnedCloneState::Missing);
        }
        Err(e) => {
            return Err(anyhow::anyhow!(e).context(format!("inspecting {}", dest.display())));
        }
    };
    if !meta.is_dir() {
        return Ok(PinnedCloneState::NotRepositoryRoot {
            detail: "not a directory (or a symlink)".to_string(),
        });
    }

    let canonical = std::fs::canonicalize(dest)
        .with_context(|| format!("canonicalizing {}", dest.display()))?;

    let toplevel_out = run_pinned_git(&canonical, &["rev-parse", "--show-toplevel"], git)?;
    if !toplevel_out.status.success() {
        return Ok(PinnedCloneState::NotRepositoryRoot {
            detail: first_line_lossy(&toplevel_out.stderr),
        });
    }
    let toplevel = PathBuf::from(stdout_trimmed(&toplevel_out));
    let toplevel_canonical = std::fs::canonicalize(&toplevel).unwrap_or(toplevel);
    if toplevel_canonical != canonical {
        return Ok(PinnedCloneState::NotRepositoryRoot {
            detail: format!("repository toplevel is {}", toplevel_canonical.display()),
        });
    }

    let head_out = run_pinned_git(&canonical, &["rev-parse", "--verify", "HEAD^{commit}"], git)?;
    let actual = head_out
        .status
        .success()
        .then(|| stdout_trimmed(&head_out))
        .filter(|s| !s.is_empty());
    if actual.as_deref() != Some(commit) {
        return Ok(PinnedCloneState::HeadMismatch {
            expected: commit.to_string(),
            actual,
        });
    }

    let shallow_out = run_pinned_git_ok(
        &canonical,
        &["rev-parse", "--is-shallow-repository"],
        "git rev-parse --is-shallow-repository",
        git,
    )?;
    if stdout_trimmed(&shallow_out) != "false" {
        return Ok(PinnedCloneState::Shallow);
    }

    let status_out = run_pinned_git_ok(
        &canonical,
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignored",
        ],
        "git status",
        git,
    )?;
    let status = String::from_utf8_lossy(&status_out.stdout);
    if !status.trim().is_empty() {
        let sample = status
            .lines()
            .take(DIRTY_SAMPLE_MAX_LINES)
            .collect::<Vec<_>>()
            .join("\n");
        return Ok(PinnedCloneState::Dirty { sample });
    }

    Ok(PinnedCloneState::Reusable)
}

/// [`ensure_pinned_history_clone`] without the `https://` scheme check, so
/// unit tests can point it at a local `file://` fixture remote. Private:
/// production callers must go through the checked entry point.
fn ensure_pinned_history_clone_from(url: &str, commit: &str, dest: &Path) -> anyhow::Result<()> {
    validate_pinned_commit(commit)?;

    let before = verify_pinned_clone(dest, commit)?;
    if before.is_reusable() {
        return Ok(());
    }
    if before != PinnedCloneState::Missing {
        remove_owned_clone(dest, &before)?;
    }

    clone_pinned_history_once(url, commit, dest, &default_git, &|dest| {
        let marker = dest.join(".git").join(OWNERSHIP_MARKER);
        std::fs::write(&marker, format!("{url}\n{commit}\n"))
            .with_context(|| format!("writing ownership marker {}", marker.display()))
    })?;

    match verify_pinned_clone(dest, commit)? {
        PinnedCloneState::Reusable => Ok(()),
        after => anyhow::bail!(
            "fresh clone of {url} at {commit} into {} failed verification: {after}",
            dest.display()
        ),
    }
}

/// Require a full 40-character lowercase hex SHA — the form `git rev-parse`
/// prints, so the reuse comparison is exact, and a form that can never be
/// read as a git option (`--upload-pack=…`) or a revision expression.
fn validate_pinned_commit(commit: &str) -> anyhow::Result<()> {
    let ok = commit.len() == 40
        && commit
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !ok {
        anyhow::bail!("pinned commit must be a 40-character lowercase hex SHA, got: {commit:?}");
    }
    Ok(())
}

/// Delete a non-reusable `dest`, but only if it is an empty directory or
/// carries the ownership marker (see [`OWNERSHIP_MARKER`]).
fn remove_owned_clone(dest: &Path, state: &PinnedCloneState) -> anyhow::Result<()> {
    let meta = std::fs::symlink_metadata(dest)
        .with_context(|| format!("inspecting {}", dest.display()))?;

    let is_empty_dir = meta.is_dir()
        && std::fs::read_dir(dest)
            .with_context(|| format!("listing {}", dest.display()))?
            .next()
            .is_none();
    let is_owned = meta.is_dir() && dest.join(".git").join(OWNERSHIP_MARKER).is_file();

    if !(is_empty_dir || is_owned) {
        anyhow::bail!(
            "refusing to delete {}: it is not reusable ({state}) and was not created by the \
             scoreboard (no .git/{OWNERSHIP_MARKER} marker); remove it by hand or choose a \
             different corpus directory",
            dest.display()
        );
    }

    std::fs::remove_dir_all(dest).with_context(|| format!("removing {}", dest.display()))
}

fn default_git() -> std::process::Command {
    std::process::Command::new("git")
}

/// Create a clone at a new absolute path in a caller-owned directory. Never
/// reuse or remove a destination. Run `before_checkout` after `git clone`
/// but before the first Git command inside the clone.
pub fn create_pinned_history_clone_with(
    url: &str,
    commit: &str,
    dest: &Path,
    git: &dyn Fn() -> std::process::Command,
    before_checkout: &dyn Fn(&Path) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    anyhow::ensure!(url.starts_with("https://"), "clone URL must use HTTPS");
    anyhow::ensure!(dest.is_absolute(), "clone destination must be absolute");
    validate_pinned_commit(commit)?;
    match std::fs::symlink_metadata(dest) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(_) => anyhow::bail!("clone destination already exists"),
    }
    clone_pinned_history_once(url, commit, dest, git, before_checkout)
}

/// Clone `url` with full history (`--no-checkout`) into `dest`, run the
/// pre-checkout callback, and check out `commit` detached — fetching it once
/// explicitly if the clone did not bring it in. Exactly one attempt; the
/// caller owns the "re-clone once" contract.
fn clone_pinned_history_once(
    url: &str,
    commit: &str,
    dest: &Path,
    git: &dyn Fn() -> std::process::Command,
    before_checkout: &dyn Fn(&Path) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating parent dir for {}", dest.display()))?;
    }

    let mut clone_cmd = git();
    clone_cmd
        .args(PINNED_CLONE_SECURITY_ARGS)
        .args(["clone", "--no-checkout", "--", url])
        .arg(dest);
    scrub_git_redirect_env(&mut clone_cmd);
    let clone_out = run_captured(
        clone_cmd,
        "git clone --no-checkout (pinned history)",
        PINNED_NETWORK_TIMEOUT_SECS,
    )?;
    if !clone_out.status.success() {
        anyhow::bail!(
            "git clone --no-checkout failed for {url}: {}",
            last_lines_lossy(&clone_out.stderr)
        );
    }

    // Absolute from here on, so every later command gets a discovery fence.
    let dest = std::fs::canonicalize(dest)
        .with_context(|| format!("canonicalizing fresh clone {}", dest.display()))?;
    before_checkout(&dest)?;

    if checkout_detached(&dest, commit, git)? {
        return Ok(());
    }

    let mut fetch_args: Vec<&str> = PINNED_CLONE_SECURITY_ARGS.to_vec();
    fetch_args.extend(["fetch", "origin", commit]);
    let fetch_out =
        run_pinned_git_with_timeout(&dest, &fetch_args, PINNED_NETWORK_TIMEOUT_SECS, git)?;
    if !fetch_out.status.success() {
        anyhow::bail!(
            "commit {commit} is not reachable in {url}: git fetch origin {commit} failed: {}",
            last_lines_lossy(&fetch_out.stderr)
        );
    }

    if !checkout_detached(&dest, commit, git)? {
        anyhow::bail!(
            "git checkout --detach {commit} failed in {} after fetch",
            dest.display()
        );
    }
    Ok(())
}

/// `git checkout --detach <commit>` in `dest`. `Ok(false)` on a non-zero
/// exit (typically: commit not present yet).
fn checkout_detached(
    dest: &Path,
    commit: &str,
    git: &dyn Fn() -> std::process::Command,
) -> anyhow::Result<bool> {
    let out = run_pinned_git(dest, &["checkout", "--quiet", "--detach", commit], git)?;
    Ok(out.status.success())
}

/// Run `git -C <dir> <args>` under [`PINNED_LOCAL_TIMEOUT_SECS`].
fn run_pinned_git(
    dir: &Path,
    args: &[&str],
    git: &dyn Fn() -> std::process::Command,
) -> anyhow::Result<std::process::Output> {
    run_pinned_git_with_timeout(dir, args, PINNED_LOCAL_TIMEOUT_SECS, git)
}

/// [`run_pinned_git`] for a step that must succeed: a non-zero exit is an
/// error naming `what`, `dir`, and git's first stderr line.
fn run_pinned_git_ok(
    dir: &Path,
    args: &[&str],
    what: &str,
    git: &dyn Fn() -> std::process::Command,
) -> anyhow::Result<std::process::Output> {
    let out = run_pinned_git(dir, args, git)?;
    if !out.status.success() {
        anyhow::bail!(
            "{what} failed in {}: {}",
            dir.display(),
            first_line_lossy(&out.stderr)
        );
    }
    Ok(out)
}

/// Run `git -C <dir> <args>` with stdout/stderr captured, the redirecting
/// `GIT_*` variables removed, and repository discovery fenced at `dir`'s
/// parent (`GIT_CEILING_DIRECTORIES`), so a `dir` that is not itself a
/// repository can never resolve to an enclosing one.
fn run_pinned_git_with_timeout(
    dir: &Path,
    args: &[&str],
    timeout_secs: u64,
    git: &dyn Fn() -> std::process::Command,
) -> anyhow::Result<std::process::Output> {
    let mut cmd = git();
    cmd.arg("-C").arg(dir).args(args);
    scrub_git_redirect_env(&mut cmd);
    match dir.parent().filter(|p| p.is_absolute()) {
        Some(parent) => cmd.env("GIT_CEILING_DIRECTORIES", parent),
        None => cmd.env_remove("GIT_CEILING_DIRECTORIES"),
    };
    let label = format!("git {} (pinned history)", args.join(" "));
    run_captured(cmd, &label, timeout_secs)
}

/// Remove every [`GIT_REDIRECT_ENV_VARS`] entry from `cmd`'s environment.
fn scrub_git_redirect_env(cmd: &mut std::process::Command) {
    for var in GIT_REDIRECT_ENV_VARS {
        cmd.env_remove(var);
    }
}

/// Pipe stdout/stderr and run `cmd` through [`git_output_with_timeout`].
fn run_captured(
    mut cmd: std::process::Command,
    label: &str,
    timeout_secs: u64,
) -> anyhow::Result<std::process::Output> {
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    git_output_with_timeout(cmd, label, timeout_secs)
}

/// Trimmed stdout of a git command, decoded lossily.
fn stdout_trimmed(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Most lines of git stderr quoted by [`last_lines_lossy`].
const STDERR_TAIL_LINES: usize = 4;

/// The last [`STDERR_TAIL_LINES`] non-empty lines of a byte buffer, lossily
/// decoded and joined with ` | `. Used for clone and fetch failures, where
/// git prints progress (`Cloning into …`) first and the cause last.
fn last_lines_lossy(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return "(no output)".to_string();
    }
    let start = lines.len().saturating_sub(STDERR_TAIL_LINES);
    lines.get(start..).unwrap_or_default().join(" | ")
}

/// First non-empty line of a byte buffer (typically git's stderr), lossily
/// decoded, for compact error messages.
fn first_line_lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("(no output)")
        .to_string()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    // --- extract_repo_name validation tests ---

    #[test]
    fn extract_repo_name_normal_url() {
        assert_eq!(
            extract_repo_name("https://github.com/owner/myrepo.git").unwrap(),
            "myrepo"
        );
    }

    #[test]
    fn extract_repo_name_no_git_suffix() {
        assert_eq!(
            extract_repo_name("https://github.com/owner/myrepo").unwrap(),
            "myrepo"
        );
    }

    #[test]
    fn extract_repo_name_rejects_dot_dot() {
        assert!(
            extract_repo_name("https://github.com/owner/..").is_err(),
            "'..' should be rejected as path traversal"
        );
    }

    #[test]
    fn extract_repo_name_rejects_single_dot() {
        assert!(
            extract_repo_name("https://github.com/owner/.").is_err(),
            "'.' should be rejected as path traversal"
        );
    }

    #[test]
    fn extract_repo_name_rejects_slash_in_name() {
        // Constructed URL where last segment itself contains a slash-like char
        // after URL decoding — reject any embedded slash or backslash.
        assert!(
            extract_repo_name("https://github.com/owner/a/b").is_ok(),
            "'b' is the last segment and is safe"
        );
        // Backslash in the extracted name is the real concern.
        // Simulate by passing a raw string that yields a backslash via rsplit('/').
        assert!(
            extract_repo_name("https://github.com/owner/a\\b").is_err(),
            "backslash in repo name should be rejected"
        );
    }

    #[test]
    fn extract_repo_name_empty_url() {
        assert!(extract_repo_name("").is_err(), "empty URL should fail");
    }

    // ========================================================================
    // ensure_pinned_history_clone / verify_pinned_clone (#203)
    // ========================================================================

    use std::process::Command;

    /// A `git` command for building fixtures, isolated from the developer's
    /// global and system config so fixture commits are deterministic (no
    /// signing, hooks, or templates leak in).
    fn fixture_git(dir: &Path, home: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::new("git");
        cmd.current_dir(dir)
            .env("HOME", home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.com")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.com")
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args);
        cmd
    }

    /// Run a fixture git command and return its trimmed stdout; panics (test
    /// failure) when git fails, so a broken fixture never passes silently.
    fn fixture_git_ok(dir: &Path, home: &Path, args: &[&str]) -> String {
        let out = fixture_git(dir, home, args)
            .output()
            .expect("git must be installed to run the pinned-clone tests");
        assert!(
            out.status.success(),
            "fixture git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// A local fixture "remote": `first` and `second` on `main`, plus `off`, a
    /// commit reachable only from `refs/pinned/off` (not from any branch or
    /// tag), which a plain `git clone` does not bring in.
    struct FixtureRemote {
        home: tempfile::TempDir,
        repo: tempfile::TempDir,
        first: String,
        second: String,
        off: String,
    }

    impl FixtureRemote {
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let repo = tempfile::tempdir().unwrap();
            let (h, r) = (home.path(), repo.path());
            fixture_git_ok(r, h, &["init", "--quiet"]);
            fixture_git_ok(
                r,
                h,
                &["config", "uploadpack.allowReachableSHA1InWant", "true"],
            );

            // Write and commit one file; returns the new HEAD.
            let commit_file = |name: &str, contents: &str, message: &str| {
                std::fs::write(r.join(name), contents).unwrap();
                fixture_git_ok(r, h, &["add", name]);
                fixture_git_ok(r, h, &["commit", "--quiet", "-m", message]);
                fixture_git_ok(r, h, &["rev-parse", "HEAD"])
            };
            let first = commit_file("a.txt", "one\n", "first");
            let second = commit_file("b.txt", "two\n", "second");

            fixture_git_ok(r, h, &["checkout", "--quiet", "--detach"]);
            let off = commit_file("c.txt", "off-branch\n", "off");
            fixture_git_ok(r, h, &["update-ref", "refs/pinned/off", &off]);
            fixture_git_ok(r, h, &["checkout", "--quiet", "main"]);

            FixtureRemote {
                home,
                repo,
                first,
                second,
                off,
            }
        }

        fn url(&self) -> String {
            format!("file://{}", self.repo.path().display())
        }
    }

    /// Fresh destination path (not yet created) inside its own tempdir.
    fn fresh_dest() -> (tempfile::TempDir, PathBuf) {
        let parent = tempfile::tempdir().unwrap();
        let dest = parent.path().join("corpus");
        (parent, dest)
    }

    fn state(dest: &Path, commit: &str) -> PinnedCloneState {
        verify_pinned_clone(dest, commit).unwrap()
    }

    #[test]
    fn ensure_rejects_non_https_url() {
        let (_parent, dest) = fresh_dest();
        let err = ensure_pinned_history_clone("http://example.com/repo", &"a".repeat(40), &dest)
            .expect_err("http:// must be rejected");
        assert!(err.to_string().contains("https://"), "{err}");
        assert!(!dest.exists(), "a rejected url must not create dest");
    }

    #[test]
    fn ensure_rejects_malformed_commit_without_touching_dest() {
        let (_parent, dest) = fresh_dest();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("keep.txt"), "user data").unwrap();

        for bad in [
            "B8A0A79463382347820F1C2572BDE37B68E87C76", // uppercase: rev-parse prints lowercase
            "b8a0a79",                                  // abbreviated
            "--upload-pack=touch /tmp/pwned",           // option-shaped
            "HEAD",
        ] {
            let err = ensure_pinned_history_clone_from("file:///nonexistent", bad, &dest)
                .expect_err("malformed commit must be rejected");
            assert!(err.to_string().contains("40-character"), "{bad}: {err}");
        }
        assert!(
            dest.join("keep.txt").exists(),
            "dest must be left untouched"
        );
    }

    #[test]
    fn callback_can_stop_clone_before_first_in_clone_git_command() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        let commands = std::cell::Cell::new(0);
        let git = || {
            commands.set(commands.get() + 1);
            let mut cmd = fixture_git(remote.repo.path(), remote.home.path(), &[]);
            cmd.env("GIT_ALLOW_PROTOCOL", "file");
            cmd
        };

        let result =
            clone_pinned_history_once(&remote.url(), &remote.second, &dest, &git, &|root| {
                assert_eq!(root, dest.canonicalize().unwrap());
                assert!(root.join(".git").is_dir());
                assert_eq!(commands.get(), 1, "only the clone command may have run");
                anyhow::bail!("stop before checkout")
            });

        assert!(!dest.join("a.txt").exists());
        assert!(!dest.join("b.txt").exists());
        assert_eq!(commands.get(), 1);
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 1);
        assert_eq!(result.unwrap_err().to_string(), "stop before checkout");
    }

    fn assert_create_refuses_before_git(url: &str, dest: &Path, reason: &str) {
        let started = std::cell::Cell::new(false);
        let git = || {
            started.set(true);
            let mut cmd = default_git();
            cmd.arg("--version");
            cmd
        };
        let error = create_pinned_history_clone_with(url, &"a".repeat(40), dest, &git, &|_| {
            anyhow::bail!("unexpected clone callback")
        })
        .unwrap_err();
        assert!(!started.get(), "Git started: {error}");
        assert_eq!(error.to_string(), reason);
    }

    #[test]
    fn create_pinned_history_clone_requires_https() {
        let (_parent, dest) = fresh_dest();
        assert_create_refuses_before_git(
            "http://example.invalid/repo",
            &dest,
            "clone URL must use HTTPS",
        );
        assert!(!dest.exists());
    }

    #[test]
    fn create_pinned_history_clone_requires_an_absolute_destination() {
        assert_create_refuses_before_git(
            "https://example.invalid/repo",
            Path::new("relative-clone"),
            "clone destination must be absolute",
        );
    }

    #[test]
    fn create_pinned_history_clone_leaves_existing_destination_unchanged() {
        let (_parent, dest) = fresh_dest();
        std::fs::create_dir(&dest).unwrap();
        let keep = dest.join("keep.txt");
        std::fs::write(&keep, "original contents\n").unwrap();

        assert_create_refuses_before_git(
            "https://example.invalid/repo",
            &dest,
            "clone destination already exists",
        );

        assert_eq!(
            std::fs::read_to_string(keep).unwrap(),
            "original contents\n"
        );
        assert_eq!(std::fs::read_dir(dest).unwrap().count(), 1);
    }

    #[test]
    fn fresh_clone_is_full_history_detached_and_clean() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();

        ensure_pinned_history_clone_from(&remote.url(), &remote.second, &dest).unwrap();

        assert_eq!(state(&dest, &remote.second), PinnedCloneState::Reusable);
        let h = remote.home.path();
        assert_eq!(
            fixture_git_ok(&dest, h, &["rev-list", "--count", "HEAD"]),
            "2"
        );
        assert_eq!(
            fixture_git_ok(&dest, h, &["rev-parse", "--abbrev-ref", "HEAD"]),
            "HEAD",
            "the pinned commit must be checked out detached"
        );
        assert!(dest.join("a.txt").is_file() && dest.join("b.txt").is_file());
    }

    #[test]
    fn second_call_reuses_the_clone_without_touching_the_remote() {
        let remote = FixtureRemote::new();
        let url = remote.url();
        let first = remote.first.clone();
        let (_parent, dest) = fresh_dest();
        ensure_pinned_history_clone_from(&url, &first, &dest).unwrap();

        // Invisible to `git status`; disappears if dest is deleted and re-cloned.
        let sentinel = dest.join(".git").join("reuse-sentinel");
        std::fs::write(&sentinel, "present").unwrap();
        // With the remote gone, any re-clone attempt would fail.
        drop(remote);

        ensure_pinned_history_clone_from(&url, &first, &dest)
            .expect("second call must reuse the clone, not contact the deleted remote");
        assert!(sentinel.exists(), "reuse must not delete or recreate dest");
    }

    #[test]
    fn verify_reports_missing_dest() {
        let (_parent, dest) = fresh_dest();
        assert_eq!(state(&dest, &"a".repeat(40)), PinnedCloneState::Missing);
    }

    #[test]
    fn verify_rejects_wrong_head() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        ensure_pinned_history_clone_from(&remote.url(), &remote.first, &dest).unwrap();

        assert_eq!(
            state(&dest, &remote.second),
            PinnedCloneState::HeadMismatch {
                expected: remote.second.clone(),
                actual: Some(remote.first.clone()),
            }
        );
    }

    #[test]
    fn verify_rejects_shallow_clone_at_the_right_commit() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        let dest_str = dest.to_str().unwrap();
        fixture_git_ok(
            remote.home.path(),
            remote.home.path(),
            &["clone", "--quiet", "--depth", "1", &remote.url(), dest_str],
        );

        // HEAD is `second`, so shallowness is the only failing condition.
        assert_eq!(state(&dest, &remote.second), PinnedCloneState::Shallow);
    }

    #[test]
    fn verify_rejects_untracked_file() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        ensure_pinned_history_clone_from(&remote.url(), &remote.second, &dest).unwrap();
        std::fs::write(dest.join("written-by-skim.txt"), "x").unwrap();

        assert!(matches!(
            state(&dest, &remote.second),
            PinnedCloneState::Dirty { sample } if sample.contains("written-by-skim.txt")
        ));
    }

    #[test]
    fn verify_rejects_modified_tracked_file() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        ensure_pinned_history_clone_from(&remote.url(), &remote.second, &dest).unwrap();
        std::fs::write(dest.join("a.txt"), "changed\n").unwrap();

        assert!(matches!(
            state(&dest, &remote.second),
            PinnedCloneState::Dirty { .. }
        ));
    }

    #[test]
    fn verify_rejects_ignored_file_a_plain_status_would_hide() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        ensure_pinned_history_clone_from(&remote.url(), &remote.second, &dest).unwrap();
        std::fs::write(dest.join(".git").join("info").join("exclude"), "*.log\n").unwrap();
        std::fs::write(dest.join("build.log"), "x").unwrap();

        assert!(matches!(
            state(&dest, &remote.second),
            PinnedCloneState::Dirty { sample } if sample.contains("build.log")
        ));
    }

    #[test]
    fn verify_rejects_empty_dir_nested_in_a_clean_repo_at_the_pinned_commit() {
        // Without a discovery fence, `git -C <empty dir>` walks up and reports
        // the ENCLOSING repo's HEAD — which here is the pinned commit, clean.
        let remote = FixtureRemote::new();
        let (_parent, outer) = fresh_dest();
        ensure_pinned_history_clone_from(&remote.url(), &remote.second, &outer).unwrap();
        let nested = outer.join("nested-corpus");
        std::fs::create_dir(&nested).unwrap();

        assert!(matches!(
            state(&nested, &remote.second),
            PinnedCloneState::NotRepositoryRoot { .. }
        ));
    }

    #[test]
    fn verify_rejects_a_regular_file_as_dest() {
        let (_parent, dest) = fresh_dest();
        std::fs::write(&dest, "not a directory").unwrap();
        assert!(matches!(
            state(&dest, &"a".repeat(40)),
            PinnedCloneState::NotRepositoryRoot { .. }
        ));
    }

    #[test]
    fn ensure_reclones_an_owned_clone_at_the_wrong_commit() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        ensure_pinned_history_clone_from(&remote.url(), &remote.first, &dest).unwrap();

        ensure_pinned_history_clone_from(&remote.url(), &remote.second, &dest).unwrap();

        assert_eq!(state(&dest, &remote.second), PinnedCloneState::Reusable);
    }

    #[test]
    fn ensure_reclones_an_owned_dirty_clone() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        ensure_pinned_history_clone_from(&remote.url(), &remote.second, &dest).unwrap();
        std::fs::write(dest.join("stray.txt"), "x").unwrap();

        ensure_pinned_history_clone_from(&remote.url(), &remote.second, &dest).unwrap();

        assert_eq!(state(&dest, &remote.second), PinnedCloneState::Reusable);
        assert!(!dest.join("stray.txt").exists());
    }

    #[test]
    fn ensure_replaces_an_owned_shallow_clone_with_full_history() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        let h = remote.home.path();
        fixture_git_ok(
            h,
            h,
            &[
                "clone",
                "--quiet",
                "--depth",
                "1",
                &remote.url(),
                dest.to_str().unwrap(),
            ],
        );
        // Simulate a clone this module created earlier.
        std::fs::write(dest.join(".git").join(OWNERSHIP_MARKER), "owned").unwrap();

        ensure_pinned_history_clone_from(&remote.url(), &remote.second, &dest).unwrap();

        assert_eq!(state(&dest, &remote.second), PinnedCloneState::Reusable);
        assert_eq!(
            fixture_git_ok(&dest, h, &["rev-list", "--count", "HEAD"]),
            "2"
        );
    }

    #[test]
    fn ensure_refuses_to_delete_a_directory_it_does_not_own() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("precious.rs"), "fn main() {}\n").unwrap();

        let err = ensure_pinned_history_clone_from(&remote.url(), &remote.second, &dest)
            .expect_err("an unowned non-empty directory must not be deleted");

        assert!(err.to_string().contains("refusing to delete"), "{err}");
        assert!(dest.join("precious.rs").exists());
    }

    #[test]
    fn ensure_refuses_to_replace_an_unowned_checkout() {
        // e.g. a developer's own clone that a mistyped --corpus-dir points at.
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        let h = remote.home.path();
        fixture_git_ok(
            h,
            h,
            &["clone", "--quiet", &remote.url(), dest.to_str().unwrap()],
        );
        std::fs::write(dest.join("work-in-progress.rs"), "fn wip() {}\n").unwrap();

        assert!(ensure_pinned_history_clone_from(&remote.url(), &remote.second, &dest).is_err());
        assert!(dest.join("work-in-progress.rs").exists());
    }

    #[test]
    fn ensure_clones_into_an_existing_empty_directory() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        std::fs::create_dir_all(&dest).unwrap();

        ensure_pinned_history_clone_from(&remote.url(), &remote.first, &dest).unwrap();

        assert_eq!(state(&dest, &remote.first), PinnedCloneState::Reusable);
    }

    #[test]
    fn ensure_fetches_a_pinned_commit_that_no_branch_reaches() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();

        ensure_pinned_history_clone_from(&remote.url(), &remote.off, &dest).unwrap();

        assert_eq!(state(&dest, &remote.off), PinnedCloneState::Reusable);
        assert!(dest.join("c.txt").is_file());
    }

    #[test]
    fn ensure_fails_once_for_a_commit_the_remote_does_not_have() {
        let remote = FixtureRemote::new();
        let (_parent, dest) = fresh_dest();
        let absent = "0123456789abcdef0123456789abcdef01234567";

        let err = ensure_pinned_history_clone_from(&remote.url(), absent, &dest)
            .expect_err("an unknown commit must fail, not loop");

        assert!(err.to_string().contains("not reachable"), "{err}");
    }

    /// Lowercase hex SHA → raw 20 bytes (for hand-built tree objects).
    fn sha_bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    /// Write `bytes` as a tree object without git's own checks
    /// (`hash-object --literally`), returning its SHA.
    fn literal_tree(repo: &Path, home: &Path, bytes: &[u8]) -> String {
        let file = repo.join(".git").join("literal-tree");
        std::fs::write(&file, bytes).unwrap();
        let sha = fixture_git_ok(
            repo,
            home,
            &[
                "hash-object",
                "-t",
                "tree",
                "--literally",
                "-w",
                file.to_str().unwrap(),
            ],
        );
        std::fs::remove_file(&file).unwrap();
        sha
    }

    /// A fixture remote whose only commit (on `main`) has a hand-built root
    /// tree with one entry `<mode> <name>` pointing at a normal subtree that
    /// holds `f.txt`. Returns `(home, repo, commit)`.
    fn remote_with_root_entry(
        mode: &str,
        name: &str,
    ) -> (tempfile::TempDir, tempfile::TempDir, String) {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let (h, r) = (home.path(), repo.path());
        fixture_git_ok(r, h, &["init", "--quiet"]);

        let blob_file = r.join(".git").join("blob-src");
        std::fs::write(&blob_file, "zero padded history\n").unwrap();
        let blob = fixture_git_ok(r, h, &["hash-object", "-w", blob_file.to_str().unwrap()]);

        let mut sub = b"100644 f.txt\0".to_vec();
        sub.extend(sha_bytes(&blob));
        let subtree = literal_tree(r, h, &sub);

        let mut root = format!("{mode} {name}\0").into_bytes();
        root.extend(sha_bytes(&subtree));
        let root_tree = literal_tree(r, h, &root);

        let commit = fixture_git_ok(r, h, &["commit-tree", &root_tree, "-m", "legacy tree"]);
        fixture_git_ok(r, h, &["update-ref", "refs/heads/main", &commit]);
        (home, repo, commit)
    }

    #[test]
    fn ensure_clones_a_history_with_zero_padded_file_modes() {
        // pallets/flask's history carries trees written with `040000`
        // directory modes. Strict transfer fsck rejects them unless that one
        // benign message id is downgraded.
        let (_home, repo, commit) = remote_with_root_entry("040000", "sub");
        let url = format!("file://{}", repo.path().display());
        let (_parent, dest) = fresh_dest();

        ensure_pinned_history_clone_from(&url, &commit, &dest).unwrap();

        assert_eq!(state(&dest, &commit), PinnedCloneState::Reusable);
        assert!(dest.join("sub").join("f.txt").is_file());
    }

    #[test]
    fn ensure_keeps_every_other_fsck_check_and_reports_gits_own_error() {
        // A tree entry named `.git` (hasDotgit) must still abort the clone,
        // and the error must carry git's fsck message, not the leading
        // "Cloning into ..." progress line.
        let (_home, repo, commit) = remote_with_root_entry("40000", ".git");
        let url = format!("file://{}", repo.path().display());
        let (_parent, dest) = fresh_dest();

        let err = ensure_pinned_history_clone_from(&url, &commit, &dest)
            .expect_err("a .git tree entry must fail transfer fsck");

        let msg = format!("{err:#}");
        assert!(msg.contains("hasDotgit"), "{msg}");
    }

    #[cfg(unix)]
    #[test]
    fn busy_spawn_retries_etxtbsy_until_the_command_starts() {
        let mut attempts = 0;
        let result = retry_busy_spawn(|| {
            attempts += 1;
            if attempts == 1 {
                return Err(io::Error::from_raw_os_error(libc::ETXTBSY));
            }
            Ok("started")
        });
        assert_eq!(result.unwrap(), "started");
        assert_eq!(attempts, 2);
    }

    #[cfg(unix)]
    #[test]
    fn busy_spawn_returns_etxtbsy_after_five_attempts() {
        let mut attempts = 0;
        let error = retry_busy_spawn(|| {
            attempts += 1;
            Err::<(), _>(io::Error::from_raw_os_error(libc::ETXTBSY))
        })
        .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ETXTBSY));
        assert_eq!(attempts, 5);
    }

    #[test]
    fn busy_spawn_does_not_retry_other_errors() {
        let mut attempts = 0;
        let error = retry_busy_spawn(|| {
            attempts += 1;
            Err::<(), _>(io::Error::from(io::ErrorKind::PermissionDenied))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(attempts, 1);
    }

    #[cfg(unix)]
    fn capped_fixture(script: &str) -> Command {
        use std::process::Stdio;

        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    #[cfg(unix)]
    fn exchange_fixture(dir: &Path, script: &str) -> Command {
        use std::process::Stdio;

        let path = dir.join("child.sh");
        std::fs::write(
            &path,
            format!("IFS= read -r request && [ \"$request\" = request ] || exit 2\n{script}"),
        )
        .unwrap();
        let mut cmd = Command::new("/bin/sh");
        cmd.arg(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    #[cfg(unix)]
    #[test]
    fn exchange_with_timeout_capped_closes_stdin_after_done_and_drains_output() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("done");
        let mut cmd = exchange_fixture(
            dir.path(),
            "printf 'ready\\n'; /bin/cat >/dev/null; [ -f \"$1\" ] || exit 3; printf 'eof\\n'",
        );
        cmd.arg(&marker);

        let out = exchange_with_timeout_capped(
            cmd,
            "reply then EOF",
            4,
            64,
            b"request\n".to_vec(),
            move |stdout| {
                if stdout == b"ready\n" {
                    // Give premature EOF time to reach the child before acceptance.
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    std::fs::write(&marker, []).unwrap();
                    return true;
                }
                false
            },
        )
        .unwrap();

        assert_eq!(out.status.code(), Some(0));
        assert_eq!(out.stdout, b"ready\neof\n");
        assert_eq!(out.cap_hit, None);
    }

    #[cfg(unix)]
    #[test]
    fn exchange_with_timeout_capped_refuses_unpiped_stdin() {
        let error = exchange_with_timeout_capped(
            capped_fixture("exit 0"),
            "no input pipe",
            4,
            64,
            Vec::new(),
            |_| true,
        )
        .unwrap_err();
        assert!(error.to_string().contains("stdin must be piped"));
    }

    #[cfg(unix)]
    #[test]
    fn exchange_with_timeout_capped_reports_an_incomplete_request() {
        let mut cmd = capped_fixture("exit 0");
        cmd.stdin(std::process::Stdio::piped());
        // Use more than a pipe can hold. The child never reads the request.
        let out = exchange_with_timeout_capped(
            cmd,
            "closed input",
            4,
            64,
            vec![0; 4 * 1024 * 1024],
            |_| false,
        )
        .unwrap();
        assert_eq!(out.status.code(), Some(0));
        assert!(out.stdout.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn exchange_with_timeout_capped_reaps_the_child_if_the_predicate_panics() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let mut cmd = exchange_fixture(
            dir.path(),
            "printf '%s\\n' \"$$\" > \"$1\"; printf 'ready\\n'; exec /bin/sleep 20",
        );
        cmd.arg(&pid_file);

        let error = exchange_with_timeout_capped(
            cmd,
            "predicate panic",
            4,
            64,
            b"request\n".to_vec(),
            |_| std::panic::resume_unwind(Box::new("fixture predicate")),
        )
        .expect_err("the predicate panic must produce an internal error");

        let pid = std::fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let reaped = gone_within(pid, std::time::Duration::ZERO);
        assert_eq!(
            (
                error.downcast_ref::<io::Error>().map(io::Error::kind),
                reaped
            ),
            (Some(io::ErrorKind::Other), true),
            "{error:#}"
        );
        assert!(error.to_string().contains("predicate panicked"));
    }

    #[cfg(unix)]
    #[test]
    fn exchange_with_timeout_capped_retries_an_interrupted_read_before_the_cap() {
        struct InterruptedThenBytes(bool);
        impl Read for InterruptedThenBytes {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                if std::mem::replace(&mut self.0, false) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                buffer[0] = b'x';
                Ok(1)
            }
        }

        let mut observed = Vec::new();
        let (prefix, cap) = read_capped(
            InterruptedThenBytes(true),
            u32::MAX, // Not a valid pid on Unix. This fixture has no child.
            OutputStream::Stdout,
            1,
            2,
            Some(&mut |bytes| observed.extend_from_slice(bytes)),
        )
        .unwrap();

        assert_eq!(observed, b"x");
        assert_eq!(prefix, b"x");
        assert_eq!(
            cap,
            Some(CapHit {
                stream: OutputStream::Stdout,
                limit: 1
            })
        );
    }

    #[cfg(unix)]
    #[test]
    fn exchange_with_timeout_capped_times_out_if_the_child_keeps_running_after_eof() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("eof");
        let mut cmd = exchange_fixture(
            dir.path(),
            "printf 'ready\\n'; /bin/cat >/dev/null; /bin/sleep 20 & printf '%s\\n' \"$!\" > \"$1\"; wait",
        );
        cmd.arg(&marker);

        let err = exchange_with_timeout_capped(
            cmd,
            "runs past EOF",
            2,
            64,
            b"request\n".to_vec(),
            |stdout| stdout == b"ready\n",
        )
        .expect_err("child must time out");

        assert!(marker.is_file(), "child did not receive EOF");
        let pid = std::fs::read_to_string(marker)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            gone_within(pid, std::time::Duration::from_secs(3)),
            "grandchild {pid} survived"
        );
        assert_eq!(
            err.downcast_ref::<io::Error>().map(io::Error::kind),
            Some(io::ErrorKind::TimedOut)
        );
    }

    #[cfg(unix)]
    #[test]
    fn exchange_with_timeout_capped_kills_the_group_at_either_output_cap() {
        for (script, stream) in [
            ("/bin/sleep 20 & printf '%04096d' 0", OutputStream::Stdout),
            (
                "/bin/sleep 20 & printf '%04096d' 0 >&2",
                OutputStream::Stderr,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let cmd = exchange_fixture(dir.path(), script);

            let out = exchange_with_timeout_capped(
                cmd,
                "output flood",
                4,
                64,
                b"request\n".to_vec(),
                |_| false,
            )
            .unwrap();

            let prefix = match stream {
                OutputStream::Stdout => out.stdout,
                OutputStream::Stderr => out.stderr,
            };
            assert_eq!(out.cap_hit, Some(CapHit { stream, limit: 64 }));
            assert_eq!(prefix, vec![b'0'; 64]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn exchange_with_timeout_capped_returns_the_cap_when_the_child_never_reads() {
        let mut cmd = capped_fixture("printf '%04096d' 0; exec /bin/sleep 20");
        cmd.stdin(std::process::Stdio::piped());
        let out = exchange_with_timeout_capped(
            cmd,
            "flood without input reads",
            4,
            64,
            vec![0; 4 * 1024 * 1024],
            |_| false,
        )
        .unwrap();

        assert_eq!(
            out.cap_hit,
            Some(CapHit {
                stream: OutputStream::Stdout,
                limit: 64
            })
        );
        assert_eq!(out.stdout, vec![b'0'; 64]);
    }

    #[cfg(unix)]
    #[test]
    fn exchange_with_timeout_capped_returns_the_cap_over_another_write_error() {
        let cmd = capped_fixture("printf '%04096d' 0 >&2");
        // Inject the write error at the capture boundary. A pipe closed by
        // the child can only raise BrokenPipe in the real writer.
        let out = run_capped(
            cmd,
            "cap and write failure",
            4,
            64,
            |stdout, _, id, limit| {
                let stream = read_capped(stdout, id, OutputStream::Stdout, 64, limit, None)?;
                Ok((stream, Some(io::ErrorKind::PermissionDenied.into())))
            },
        )
        .unwrap();

        assert_eq!(
            out.cap_hit,
            Some(CapHit {
                stream: OutputStream::Stderr,
                limit: 64
            })
        );
        assert_eq!(out.stderr, vec![b'0'; 64]);
    }

    #[cfg(unix)]
    #[test]
    fn capped_stdout_flood_kills_the_group_and_returns_its_prefix() {
        // The sleeper holds stderr open even after the shell exits.
        let cmd = capped_fixture("/bin/sleep 20 & printf '%04096d' 0");
        let result = output_with_timeout_capped(cmd, "stdout flood", 4, 64);
        assert!(result.is_ok(), "{result:?}");
        let out = result.unwrap();
        assert_eq!(
            out.cap_hit,
            Some(CapHit {
                stream: OutputStream::Stdout,
                limit: 64,
            })
        );
        assert_eq!(out.stdout, vec![b'0'; 64]);
        assert!(out.stderr.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn capped_stderr_flood_kills_the_group_and_returns_its_prefix() {
        // The sleeper holds stdout open even after the shell exits.
        let cmd = capped_fixture("/bin/sleep 20 & printf '%04096d' 0 >&2");
        let result = output_with_timeout_capped(cmd, "stderr flood", 4, 64);
        assert!(result.is_ok(), "{result:?}");
        let out = result.unwrap();
        assert_eq!(
            out.cap_hit,
            Some(CapHit {
                stream: OutputStream::Stderr,
                limit: 64,
            })
        );
        assert_eq!(out.stderr, vec![b'0'; 64]);
        assert!(out.stdout.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn capped_output_keeps_exact_bytes_and_status_at_or_below_the_limit() {
        let cmd = capped_fixture(r"printf '\000\377a'; printf 'b\r\n!' >&2; exit 7");
        let out = output_with_timeout_capped(cmd, "binary output", 4, 4).unwrap();
        assert_eq!(out.cap_hit, None);
        assert_eq!(out.stdout, b"\0\xffa");
        assert_eq!(out.stderr, b"b\r\n!");
        assert_eq!(out.status.code(), Some(7));
    }

    #[cfg(unix)]
    #[test]
    fn capped_output_rejects_unpiped_stdout() {
        let mut cmd = capped_fixture("exit 0");
        cmd.stdout(std::process::Stdio::null());
        let result = output_with_timeout_capped(cmd, "missing stdout", 4, 64);
        assert!(matches!(result, Err(err) if err.to_string().contains("stdout must be piped")));
    }

    #[cfg(unix)]
    #[test]
    fn capped_output_rejects_unpiped_stderr() {
        let mut cmd = capped_fixture("exit 0");
        cmd.stderr(std::process::Stdio::null());
        let result = output_with_timeout_capped(cmd, "missing stderr", 4, 64);
        assert!(matches!(result, Err(err) if err.to_string().contains("stderr must be piped")));
    }

    #[cfg(unix)]
    #[test]
    fn capped_output_rejects_an_unrepresentable_read_limit() {
        let cmd = capped_fixture("exit 0");
        let result = output_with_timeout_capped(cmd, "overflow", 4, usize::MAX);
        assert!(matches!(result, Err(err) if err.to_string().contains("output cap is too large")));
    }

    #[cfg(unix)]
    #[test]
    fn capped_timeout_kills_the_grandchild_within_the_bound() {
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let mut cmd = capped_fixture("/bin/sleep 20 & printf '%s\\n' \"$!\" > \"$1\"");
        cmd.arg("sh").arg(&pid_file);
        let start = Instant::now();
        let err = output_with_timeout_capped(cmd, "capped sleeper", 1, 64).unwrap_err();
        let elapsed = start.elapsed();
        let pid = std::fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();

        assert!(err.to_string().contains("capped sleeper timed out"));
        assert_eq!(
            err.downcast_ref::<io::Error>().map(io::Error::kind),
            Some(io::ErrorKind::TimedOut)
        );
        assert!(
            elapsed < Duration::from_secs(4),
            "returned after {elapsed:?}"
        );
        assert!(
            gone_within(pid, Duration::from_secs(3)),
            "grandchild {pid} survived"
        );
    }

    /// Whether `pid` stops existing within `within` (polled every 50 ms).
    #[cfg(unix)]
    fn gone_within(pid: libc::pid_t, within: std::time::Duration) -> bool {
        let step = std::time::Duration::from_millis(50);
        let polls = within.as_millis() / step.as_millis();
        (0..=polls).any(|_| {
            // SAFETY: kill(2) with signal 0 only probes whether `pid` exists.
            let gone = unsafe { libc::kill(pid, 0) } != 0;
            if !gone {
                std::thread::sleep(step);
            }
            gone
        })
    }

    /// A timed-out child is killed with its whole process group, and the
    /// call returns on time even though a grandchild inherited the child's
    /// stdout/stderr pipes (the reader would otherwise wait for its EOF).
    #[cfg(unix)]
    #[test]
    fn a_timeout_kills_the_process_group_and_returns_within_the_bound() {
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg("sleep 30 & echo $! > \"$1\"; sleep 30")
            .arg("sh")
            .arg(&pid_file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let timeout = Duration::from_secs(1);

        let start = Instant::now();
        let err = git_output_with_timeout(cmd, "sleepers", timeout.as_secs())
            .expect_err("a 30 s command must time out after 1 s");
        let elapsed = start.elapsed();

        let slack = Duration::from_secs(3);
        let msg = format!("{err:#}");
        assert!(
            elapsed < timeout + slack,
            "returned after {elapsed:?}, over the {timeout:?} bound: {msg}"
        );
        assert!(msg.contains("sleepers timed out after 1s"), "{msg}");
        let reported: Option<f64> = msg
            .split("gave up after ")
            .nth(1)
            .and_then(|rest| rest.split('s').next())
            .and_then(|n| n.parse().ok());
        assert!(
            reported.is_some_and(|r| {
                r >= timeout.as_secs_f64() && r <= elapsed.as_secs_f64() + 0.05
            }),
            "the message must report the real elapsed time ({elapsed:?} measured): {msg}"
        );
        let grandchild: libc::pid_t = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(
            gone_within(grandchild, Duration::from_secs(5)),
            "grandchild {grandchild} outlived the timeout"
        );
    }
}
