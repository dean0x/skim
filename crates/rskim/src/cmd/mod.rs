//! Subcommand infrastructure for skim CLI.
//!
//! Provides pre-parse routing for optional subcommands while keeping
//! backward compatibility with file-first invocations. Also provides shared
//! helper functions used by subcommand parsers (arg inspection, flag injection,
//! command execution with three-tier parse degradation).
//!
//! # Dispatcher behavioral models
//!
//! There are two distinct behaviors for multi-category dispatchers, chosen
//! intentionally based on how each tool is typically used in practice:
//!
//! **Strict dispatchers** (`cargo`, `go`): Unknown subcommands print an error
//! and return `ExitCode::FAILURE`. These tools have well-defined, finite
//! subcommand sets that skim supports comprehensively. An unrecognized subcommand
//! almost certainly means a typo or a command that belongs in a different context.
//!
//! **Passthrough dispatchers** (`swift`, `dotnet`): Unknown subcommands are
//! forwarded verbatim to the underlying tool and return its exit code. These
//! tools expose a wide surface area of lifecycle subcommands (`build`, `run`,
//! `publish`, `package`, `restore`, …) that agents invoke routinely. Blocking
//! unknown subcommands would make skim unusable in normal project workflows;
//! passthrough lets skim compress only what it understands while staying
//! transparent for everything else.
//!
//! # `println!` is banned for TOOL OUTPUT (and only for tool output)
//!
//! `println!`/`print!`/`eprintln!`/`eprint!` **panic** when the downstream
//! reader has gone away:
//!
//! ```text
//! $ skim git diff HEAD~40 | head -2
//! exit=101
//! thread 'main' panicked at library/std/src/io/stdio.rs:1165:9:
//! failed printing to stdout: Broken pipe (os error 32)
//! ```
//!
//! A panic is not an `Err`, so neither the `StdoutStatus` sinks nor the
//! `is_broken_pipe_chain` boundary in `main.rs` can catch it — the process exits
//! **101** with a panic message on stderr where raw `git diff … | head -2` exits
//! **141** in silence.  That is a louder divergence from raw than the exit-1
//! defect it replaced.
//!
//! **The rule, and its exact boundary:**
//!
//! - **Tool output** — the wrapped tool's own bytes, or a compressed rendering
//!   of them — is unbounded in size, is what a reader pipes into `head`, and
//!   therefore MUST go through
//!   [`execution::write_to_stdout`] / [`execution::write_line_to_stdout`] /
//!   [`execution::write_to_stderr`] / [`execution::write_line_to_stderr`], or
//!   through a `write!`-family macro on a locked handle whose `io::Error`
//!   propagates.  On [`execution::StdoutStatus::PipeClosed`] the handler stops
//!   producing output and returns [`execution::pipe_closed_exit`].
//! - **Skim's own short notices** — help text, usage errors, `[skim]` banners,
//!   the token-stats line — keep `println!`/`eprintln!`.  They are bounded (a
//!   handful of lines), they are the *first* thing a `--help` invocation writes
//!   so a pipe buffer always absorbs them, and converting ~900 of them would
//!   bury the fidelity-relevant change in noise.
//!
//! Reviewers: a new `println!` carrying a tool-derived variable is a defect;
//! a new `println!` carrying a literal is not.

mod agents;
pub(crate) mod build;
mod completions;
mod db;
mod discover;
mod doctor;
mod file;
pub(crate) use db::KNOWN_TOOLS as DB_TOOLS;
pub(crate) use file::env::{
    program_start as env_program_start, surely_starts_program as env_surely_starts_program,
};
pub(crate) use file::{KNOWN_TOOLS as FILE_TOOLS, RAW_BY_DESIGN_TOOLS};
pub(crate) use infra::KNOWN_TOOLS as INFRA_TOOLS;
pub(crate) use pkg::KNOWN_TOOLS as PKG_TOOLS;
mod git;
mod graph;
mod heatmap;
pub(crate) mod hook_log;
mod hooks;
mod infra;
mod init;
pub(crate) use init::resolve_skim_binary;
mod integrity;
mod learn;
pub(crate) mod lint;
mod log;
mod permissions;
mod pkg;
#[cfg(feature = "proxy")]
mod proxy;
mod report_view;
mod rewrite;
mod safe_fs;
pub(crate) use safe_fs::{FileCopyError, copy_file_raw, open_no_follow_to_write};
mod search;
pub(crate) use search::roles::is_partial as is_partial_identifier;
mod session;
pub(crate) mod session_sidecar;
mod stats;
pub(crate) mod stdin_wait;
pub(crate) mod test;
pub(crate) mod ux;

// ============================================================================
// Infrastructure submodules
// ============================================================================

mod dispatch;
pub(crate) use dispatch::{
    Surface, dispatch_explicit, dispatch_for_wrapper, dispatch_non_utf8, redaction_is_mandatory,
    run_inherited_passthrough, run_raw_passthrough,
};

pub(crate) mod execution;
pub(crate) use execution::{
    OutputFormat, ParsedCommandConfig, RunContext, ToolRunConfig, combine_output,
    format_analytics_label, run_parsed_command_with_exit, run_parsed_command_with_mode, run_tool,
};

mod registry;
#[cfg(test)]
pub(crate) use registry::META_SUBCOMMANDS;
pub(crate) use registry::{
    KNOWN_SUBCOMMANDS, is_known_subcommand, is_meta_subcommand, wrapper_targets,
};

mod security;
pub(crate) use security::{
    display_path, redact_mandatory_assignments, sanitize_for_display, scrub_db_args,
    scrub_infra_args,
};

pub(crate) mod stream_pump;

#[cfg(test)]
pub(crate) mod test_utils;

use std::io::{self, Read};
use std::sync::LazyLock;

/// Determine whether to read piped stdin instead of spawning the command.
///
/// Returns `true` when stdin is not a terminal AND the args do not look like
/// real runner arguments (test files, flags).
///
/// The `args.is_empty()` guard is critical: without it, subprocess contexts
/// (Claude Code, CI) where stdin is never a terminal would always read from
/// empty stdin instead of spawning the runner.
///
/// Exception: `args == ["run"]` is treated as stdin-eligible because `run` is
/// a vitest/jest finite-mode routing hint (not a test file or flag). After
/// `skim vitest` became indefinite, callers that want
/// compression via piped stdin should use `skim vitest run`; `should_read_stdin`
/// recognises this single-token case so existing stdin pipelines keep working.
///
/// Note: this is a generic predicate shared by every tool family that supports
/// piped stdin (test, lint, infra, pkg, gh). The `run` exception's rationale is
/// rooted in test-runner semantics, but the check is applied uniformly wherever
/// stdin-eligibility is decided.
///
/// A socket that stays silent for the window of [`stdin_wait`] is not read: the
/// answer is `false`, one notice goes to stderr, and each tool that skim starts
/// gets a null stdin. The answer is the same for the whole process. For all other
/// kinds of stdin this predicate does not wait.
/// Read-only query routes apply the same window to a pipe after this check.
pub(crate) fn should_read_stdin(args: &[String]) -> bool {
    use std::io::IsTerminal;
    let no_real_args = args.is_empty() || (args.len() == 1 && args[0] == "run");
    no_real_args && !std::io::stdin().is_terminal() && !stdin_wait::is_silent_socket()
}

/// Maximum bytes read from stdin.
///
/// Re-exported from [`crate::runner::MAX_OUTPUT_BYTES`] so the stdin cap and
/// the pipe-capture cap stay in sync automatically — no duplicated literal.
pub(crate) use crate::runner::MAX_OUTPUT_BYTES as MAX_STDIN_BYTES;

/// Resolve the skim cache directory for use by callers outside the `cmd` module.
///
/// Delegates to [`hook_log::CacheEnv`] so that `SKIM_CACHE_DIR` overrides are
/// respected consistently everywhere.
pub(crate) fn resolve_cache_dir() -> Option<std::path::PathBuf> {
    hook_log::CacheEnv::from_process().resolve_cache_dir()
}

/// Remove the search index data that older versions of skim left in the cache
/// folder, and print what was removed. Called by `skim --clear-cache` only.
pub(crate) fn clear_legacy_search_data() {
    if let Some(base) = resolve_cache_dir() {
        search::legacy_cache::clear_legacy_index_data(&base);
    }
}

/// Cached PATH-wrappers directory — computed once on first access via [`LazyLock`].
///
/// Resolution order (first non-empty value wins):
/// 1. `SKIM_WRAPPERS_DIR` environment variable (test sandboxing / user override).
///    An empty value is treated as unset — matches the `SKIM_CACHE_DIR` convention.
/// 2. `dirs::home_dir()` + `/.skim/bin` (platform default).
///
/// Returns `None` when the home directory cannot be determined and no env override
/// is set.  `dirs::home_dir()` + two `.join()` calls allocate a fresh `PathBuf`
/// on every invocation; computing this once and caching it eliminates repeated
/// allocation.
///
/// Matches the same pattern used by [`wrapper_targets()`].
static WRAPPERS_DIR_CACHE: LazyLock<Option<std::path::PathBuf>> = LazyLock::new(|| {
    // SKIM_WRAPPERS_DIR env var: test sandboxing and user override.
    // Treat empty as unset — matches the SKIM_CACHE_DIR convention.
    if let Ok(v) = std::env::var("SKIM_WRAPPERS_DIR")
        && !v.is_empty()
    {
        return Some(std::path::PathBuf::from(v));
    }
    dirs::home_dir().map(|h| h.join(".skim").join("bin"))
});

/// Single authoritative source for `~/.skim/bin/` — the PATH-wrappers directory.
///
/// Returns `None` when the home directory cannot be determined and `SKIM_WRAPPERS_DIR`
/// is not set. Both `main::strip_skim_wrappers_from_path` (recursion prevention) and
/// `cmd::init::wrappers::wrappers_dir` (installer/uninstaller) delegate here so that
/// a future directory change requires only one edit.
///
/// Backed by [`WRAPPERS_DIR_CACHE`] — zero allocation on every call. Callers that
/// need an owned `PathBuf` can call `.to_path_buf()` on the returned `&'static Path`.
pub(crate) fn skim_wrappers_dir() -> Option<&'static std::path::Path> {
    WRAPPERS_DIR_CACHE.as_deref()
}

/// Core bounded read loop, injectable for testing.
///
/// Reads from `reader` in 8 KiB chunks until EOF or `max_bytes` is exceeded.
/// Valid UTF-8 is zero-copy (Vec moved into String); invalid UTF-8 falls back
/// to lossy U+FFFD replacement — matching `read_pipe` in `runner.rs`.
///
/// Returns an error if the total bytes read would exceed `max_bytes`.
pub(crate) fn read_bounded(mut reader: impl Read, max_bytes: usize) -> anyhow::Result<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        if buf.len() + n > max_bytes {
            anyhow::bail!("input exceeded {} byte limit", max_bytes);
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Ok(String::from_utf8(buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(&e.into_bytes()).into_owned()))
}

/// Read all of stdin into a `String`, capped at [`MAX_STDIN_BYTES`].
///
/// Thin wrapper around [`read_bounded`] that supplies `stdin().lock()` as the
/// reader. Production code calls this; tests call `read_bounded` directly with
/// an in-memory cursor.
pub(crate) fn read_stdin_bounded() -> anyhow::Result<String> {
    read_bounded(io::stdin().lock(), MAX_STDIN_BYTES)
}

/// The text of stdin up to its end, or `None` if it holds only white space.
pub(crate) fn read_stdin_text() -> anyhow::Result<Option<String>> {
    let text = read_stdin_bounded()?;
    let has_text = text.bytes().any(|b| !b.is_ascii_whitespace());
    Ok(has_text.then_some(text))
}

// ============================================================================
// SKIM_PASSTHROUGH helpers
// ============================================================================

/// Run a tool that skim never compresses.
///
/// With no argument, piped text is the output of the tool, as for each other
/// tool: it goes out as it is, and no program starts. So a text to read never
/// becomes a command for a database.
pub(crate) fn run_without_view(
    program: &str,
    args: &[String],
) -> anyhow::Result<std::process::ExitCode> {
    if should_read_stdin(args)
        && let Some(text) = read_stdin_text()?
    {
        return Ok(match execution::write_to_stdout(&text)? {
            execution::StdoutStatus::PipeClosed => execution::pipe_closed_exit(),
            _ => std::process::ExitCode::SUCCESS,
        });
    }
    run_raw_passthrough(program, args, &[])
}

/// Stream raw stdin with bounded memory, without a size cap or UTF-8 conversion.
///
/// Flush stdout so a short final write also reports a closed pipe. Preserve the
/// I/O error so the main entry point can return the pipe-closed exit code.
pub(crate) fn copy_stdin_raw(mut input: impl Read, out: &mut impl io::Write) -> io::Result<()> {
    io::copy(&mut input, out)?;
    out.flush()
}

/// Check if `SKIM_PASSTHROUGH` is set to a truthy value (`1`, `true`, or `yes`,
/// case-insensitive).
///
/// When passthrough mode is active, all compression is bypassed and raw output
/// is forwarded unchanged. Useful for debugging or when the compressed output
/// is too aggressive for a particular workflow.
///
/// # Where the hatch is honoured
///
/// The claim above is enforced STRUCTURALLY, at the convergence point in
/// [`crate::cmd::dispatch::dispatch`] — not per handler.  Honouring it per
/// handler is what made the claim false in the first place: every `git`
/// subcommand, every `build` tool and `gh run watch` ignored it outright
/// (measured: `SKIM_PASSTHROUGH=1 skim git log -n 3` emitted 361 bytes against
/// 7733 raw), and the handlers that DID honour it read argv AFTER `prepare_args`
/// had injected format flags, so the hatch streamed a command the user never
/// typed (PF-024).  ADR-011 states the constraint directly: "the hatch must be
/// honored centrally rather than re-implemented per handler."
///
/// Eleven call sites remain; each covers something the convergence point
/// structurally cannot:
///
/// - `main.rs::process_single_arg` — the READ path never enters `cmd::dispatch`.
/// - `cmd/log.rs`, `cmd/proxy.rs` — META subcommands, excluded from the gate by
///   construction (exec-ing them as OS binaries would run an unrelated program).
/// - `cmd/execution.rs`, `cmd/test/shared.rs` — the FILTER role (piped stdin, no
///   real args), where the correct answer is "hand the caller's bytes back", not
///   "exec the tool".  The gate declines in that role rather than duplicating
///   these paths against a different arg shape.
/// - `cmd/dispatch.rs` (×2) — the convergence gate itself; one arm fires the
///   central passthrough path, the other guards the daemon-detection check.
/// - `cmd/file/mod.rs` — propagates the flag into `FileOperation` config so the
///   file-read path honours it without re-entering dispatch.
/// - `cmd/rewrite/hook.rs` — the hook JSON responder; it exits early before
///   attempting any command rewrite when the flag is set.
/// - `cmd/test/pytest.rs`, `cmd/test/go.rs` — the FILTER role for piped test
///   output (SKIM_PASSTHROUGH=1 pipes stdin back verbatim).  The dispatch gate
///   declines for filter-role invocations via `handler_reads_stdin`, so these
///   per-handler checks are live, not dead, and cannot be removed.
/// - `main.rs:process_piped_passthrough` — top-level stdin pump for the
///   explicit `skim --passthrough` invocation.
///
/// `cmd/file/env.rs` is the one deliberate REFUSAL: `never_passthrough: true`
/// keeps credential redaction on both branches (PF-012).
///
/// C2: also returns `true` when the `--passthrough` CLI flag has been set via
/// [`set_passthrough_flag`] — providing flag parity with `SKIM_PASSTHROUGH=1`.
pub(crate) fn is_passthrough_mode() -> bool {
    check_passthrough_value(std::env::var("SKIM_PASSTHROUGH").ok()) || is_passthrough_flag_set()
}

// ============================================================================
// --passthrough CLI flag (C2)
// ============================================================================

/// Process-wide flag that activates passthrough mode via `--passthrough`.
///
/// Written with `Release` ordering before `THREADS_SPAWNED` is set in
/// `main()`, so analytics threads always see the correct value.
/// Mirrors the `DEBUG_FORCE_ENABLED` pattern in `debug.rs`.
static PASSTHROUGH_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Enable passthrough mode via the `--passthrough` CLI flag.
///
/// Must be called in `main()` BEFORE `THREADS_SPAWNED.store(true, …)` so
/// that any background analytics threads observe the correct value.  The
/// `strip_skim_wrappers_from_path()` assertion in `main()` catches future
/// reorderings at runtime.
///
/// Thread-safe alternative to `std::env::set_var("SKIM_PASSTHROUGH", "1")`,
/// which is not safe to call after threads are spawned.
pub(crate) fn set_passthrough_flag() {
    PASSTHROUGH_FLAG.store(true, std::sync::atomic::Ordering::Release);
}

/// Check whether `--passthrough` was given on the command line.
///
/// Returns `true` if [`set_passthrough_flag`] has been called.  This is a
/// pure atomic load with no allocations or syscalls.
pub(crate) fn is_passthrough_flag_set() -> bool {
    PASSTHROUGH_FLAG.load(std::sync::atomic::Ordering::Acquire)
}

/// Core truthy-value check for a `SKIM_PASSTHROUGH` value already extracted as
/// a `&str`.
///
/// Returns `true` for `"1"`, `"true"`, `"yes"` (case-insensitive).
///
/// This is the single authoritative definition of "truthy". All other helpers
/// delegate here so the truthy set is never duplicated.
pub(crate) fn check_passthrough_str(val: &str) -> bool {
    matches!(val.to_lowercase().as_str(), "1" | "true" | "yes")
}

/// Pure function version of [`is_passthrough_mode`] — avoids process-wide env var
/// mutation in tests.
///
/// Returns `true` for `"1"`, `"true"`, `"yes"` (case-insensitive).
/// Delegates to [`check_passthrough_str`] so the truthy definition stays in one place.
pub(crate) fn check_passthrough_value(val: Option<String>) -> bool {
    val.map(|v| check_passthrough_str(&v)).unwrap_or(false)
}

// ============================================================================
// Shared helpers for subcommand parsers
// ============================================================================

/// Check whether the user-supplied args already contain any of the given flags.
///
/// Accepts multiple flag prefixes (e.g., `&["--color", "-c"]`) for checking
/// equivalent flag aliases. Matches both `--flag` and `--flag=value` forms.
pub(crate) fn user_has_flag(args: &[String], flags: &[&str]) -> bool {
    args.iter().any(|a| {
        flags.iter().any(|flag| {
            a == flag || (a.starts_with(flag) && a.as_bytes().get(flag.len()) == Some(&b'='))
        })
    })
}

/// Match exact help flags before `--`; later tokens belong to the tool.
/// Callers decide whether an empty argument list also requests help.
#[must_use]
pub(crate) fn wants_skim_help(args: &[String]) -> bool {
    rewrite::args_before_separator(args)
        .iter()
        .any(|arg| matches!(arg.as_str(), "--help" | "-h"))
}

/// Extract the `--show-stats` flag from args, returning filtered args and whether
/// the flag was present.
///
/// This centralises the pattern that was previously copy-pasted across build,
/// git, and test subcommand entry points.
pub(crate) fn extract_show_stats(args: &[String]) -> (Vec<String>, bool) {
    let show_stats = args.iter().any(|a| a == "--show-stats");
    let filtered: Vec<String> = args
        .iter()
        .filter(|a| a.as_str() != "--show-stats")
        .cloned()
        .collect();
    (filtered, show_stats)
}

/// Extract the `--json` flag from args, returning filtered args and whether
/// the flag was present.
///
/// This centralises the pattern that was previously copy-pasted across git,
/// lint, and pkg subcommand entry points.
/// Extract skim's `--json` output flag from args.
///
/// Returns `(filtered_args, is_json)` where `filtered_args` has skim's `--json`
/// removed and `is_json` is true when the flag was present.
///
/// D4 improvements over the original implementation:
/// - **Position-aware**: only strips bare `--json`; never strips `--json=value`
///   (e.g. `gh pr list --json title,number` — the gh field-selector must survive).
/// - **Separator-aware**: never strips `--json` after the POSIX `--` separator
///   (args after `--` are positional arguments, not skim flags).
///
/// Note: tools with their own `--json` flag (rg, tree) should be handled by the
/// caller's passthrough logic (D3/D4: the rewrite surface's `skip_if_flag_prefix`
/// equivalent). On the wrapper surface, `dispatch_for_wrapper` handles `--version`
/// and `--help`; tool-owned `--json` is handled by checking `skip_if_flag_prefix`
/// in `dispatch_for_wrapper` (see D4 extension in dispatch.rs).
pub(crate) fn extract_json_flag(args: &[String]) -> (Vec<String>, bool) {
    let mut is_json = false;
    let mut past_separator = false;
    let mut filtered = Vec::with_capacity(args.len());

    for arg in args {
        if arg == "--" {
            past_separator = true;
            filtered.push(arg.clone());
            continue;
        }
        // Only strip bare `--json` (skim's output-format flag), and only before `--`.
        // `--json=value` is a tool-owned flag (e.g. gh's field-selector) — keep it.
        if !past_separator && arg.as_str() == "--json" {
            is_json = true;
            // Strip from filtered — caller uses json_output=true for JSON formatting.
        } else {
            filtered.push(arg.clone());
        }
    }

    (filtered, is_json)
}

/// Extract `--json` flag from args and return the corresponding [`OutputFormat`].
///
/// Convenience wrapper that combines [`extract_json_flag`] with `OutputFormat`
/// conversion, keeping subcommand handlers consistent.
pub(crate) fn extract_output_format(args: &[String]) -> (Vec<String>, OutputFormat) {
    let (filtered, is_json) = extract_json_flag(args);
    let fmt = if is_json {
        OutputFormat::Json
    } else {
        OutputFormat::Text
    };
    (filtered, fmt)
}

/// Inject a flag before the `--` separator, or at the end if no separator exists.
///
/// This ensures injected flags (like `--message-format=json`) appear in the
/// flags section, not after `--` where they would be treated as positional args
/// by the underlying tool.
pub(crate) fn inject_flag_before_separator(args: &mut Vec<String>, flag: &str) {
    if let Some(pos) = args.iter().position(|a| a == "--") {
        args.insert(pos, flag.to_string());
    } else {
        args.push(flag.to_string());
    }
}

/// Return `true` when `rel` is a safe, repo-relative path that will not escape
/// the repository root when joined via `root.join(rel)`.
///
/// Rejects paths with any of:
/// - [`std::path::Component::ParentDir`] (`..`) — classic path-traversal vector.
/// - [`std::path::Component::RootDir`] (`/`) — makes `Path::join` replace the
///   base rather than append.
/// - [`std::path::Component::Prefix`] (`C:`) — Windows drive-relative paths
///   (e.g. `C:foo`) that escape the root on that platform.
///
/// This is the **single canonical containment guard** for untrusted git-history
/// and git-diff paths. Both call sites that stat a
/// repo-relative string from git output MUST delegate here — not inline their
/// own variant — so the invariant stays in one place and cannot drift:
/// - `cmd::search::universe::split_safe` (git index paths)
/// - `cmd::heatmap::resolve_diff_files` (git diff paths)
///
/// Note: the guard does NOT defend against in-tree symlinks whose targets resolve
/// outside `root` — that is a low-severity, defense-in-depth concern noted for
/// conscious acceptance (AD-408-2).
#[must_use]
pub(crate) fn is_repo_relative_safe(rel: &std::path::Path) -> bool {
    use std::path::Component;
    !rel.components().any(|c| {
        matches!(
            c,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wants_skim_help_matches_exact_flags_before_separator() {
        for (args, expected) in [
            (&[][..], false),
            (&["--"][..], false),
            (&["--help"][..], true),
            (&["run", "-h", "--", "file"][..], true),
            (&["run", "--help", "--", "file"][..], true),
            (&["--", "--help"][..], false),
            (&["run", "--", "-h"][..], false),
            (&["--help=value", "-h=value"][..], false),
        ] {
            let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
            assert_eq!(wants_skim_help(&args), expected, "{args:?}");
        }
    }

    // ========================================================================
    // check_passthrough_value / stderr hint guard
    // ========================================================================

    #[test]
    fn test_check_passthrough_truthy_values() {
        for v in &["1", "true", "yes", "True", "YES", "tRuE"] {
            assert!(
                check_passthrough_value(Some((*v).to_string())),
                "expected truthy for {v:?}"
            );
        }
    }

    #[test]
    fn test_check_passthrough_falsy_values() {
        assert!(!check_passthrough_value(Some("0".to_string())));
        assert!(!check_passthrough_value(Some("false".to_string())));
        assert!(!check_passthrough_value(Some("no".to_string())));
        assert!(!check_passthrough_value(None));
    }

    #[test]
    fn test_check_passthrough_str_truthy_values() {
        for v in &["1", "true", "yes", "True", "YES", "tRuE"] {
            assert!(check_passthrough_str(v), "expected truthy for {v:?}");
        }
    }

    #[test]
    fn test_check_passthrough_str_falsy_values() {
        assert!(!check_passthrough_str("0"));
        assert!(!check_passthrough_str("false"));
        assert!(!check_passthrough_str("no"));
        assert!(!check_passthrough_str(""));
    }

    #[test]
    fn test_extract_json_flag_present() {
        let args: Vec<String> = vec!["--json".into(), "--cached".into()];
        let (filtered, is_json) = extract_json_flag(&args);
        assert!(is_json);
        assert_eq!(filtered, vec!["--cached"]);
    }

    #[test]
    fn test_extract_json_flag_absent() {
        let args: Vec<String> = vec!["--cached".into()];
        let (filtered, is_json) = extract_json_flag(&args);
        assert!(!is_json);
        assert_eq!(filtered, vec!["--cached"]);
    }

    // D4 additions: value-aware and separator-aware extract_json_flag tests.

    /// `--json=value` is a tool-owned flag (e.g. gh field-selector); must NOT be stripped.
    #[test]
    fn test_extract_json_flag_with_value_not_stripped() {
        let args: Vec<String> = vec!["--json=title,number".into(), "--limit=10".into()];
        let (filtered, is_json) = extract_json_flag(&args);
        // Tool-owned --json=value must survive — skim only strips bare --json.
        assert!(
            !is_json,
            "--json=value must not set skim's json_output flag"
        );
        assert_eq!(
            filtered,
            vec!["--json=title,number", "--limit=10"],
            "--json=value must not be stripped from tool args"
        );
    }

    /// `--json` after `--` is a positional argument; must NOT be stripped.
    #[test]
    fn test_extract_json_flag_after_separator_not_stripped() {
        let args: Vec<String> = vec!["--cached".into(), "--".into(), "--json".into()];
        let (filtered, is_json) = extract_json_flag(&args);
        // --json after -- is a positional arg passed to the tool, not skim's flag.
        assert!(
            !is_json,
            "--json after -- must not set skim's json_output flag"
        );
        assert_eq!(
            filtered,
            vec!["--cached", "--", "--json"],
            "--json after -- must survive in filtered args"
        );
    }

    /// Bare `--json` before `--` is still stripped (skim's output-format flag).
    #[test]
    fn test_extract_json_flag_before_separator_is_stripped() {
        let args: Vec<String> = vec!["--json".into(), "--".into(), "positional".into()];
        let (filtered, is_json) = extract_json_flag(&args);
        assert!(is_json, "bare --json before -- must set json_output=true");
        assert_eq!(
            filtered,
            vec!["--", "positional"],
            "bare --json before -- must be stripped; positional args must survive"
        );
    }

    // ========================================================================
    // should_read_stdin tests
    // ========================================================================

    #[test]
    fn test_should_read_stdin_false_when_args_present() {
        let args = vec!["--run".to_string(), "math".to_string()];
        assert!(
            !should_read_stdin(&args),
            "non-empty args must prevent stdin mode"
        );
    }

    #[test]
    fn test_should_read_stdin_args_gate_short_circuits() {
        // Real args (flags, test files, multi-token) prevent stdin mode.
        // Note: args==["run"] is intentionally excluded — it is treated as a
        // routing hint, not a real arg, and is stdin-eligible (see next test).
        for args in [
            vec!["--reporter=verbose".to_string()],
            vec!["--reporter=verbose".to_string(), "math".to_string()],
            vec!["src/utils.test.ts".to_string()],
        ] {
            assert!(
                !should_read_stdin(&args),
                "should_read_stdin must return false for args: {args:?}"
            );
        }
    }

    /// `args == ["run"]` is the vitest/jest finite-mode subcommand, not a real
    /// argument, so it gives the same answer as empty args.
    #[test]
    fn test_should_read_stdin_run_subcommand_is_no_real_argument() {
        assert_eq!(
            should_read_stdin(&["run".to_string()]),
            should_read_stdin(&[])
        );
    }

    #[test]
    fn test_should_read_stdin_never_reads_a_terminal_or_a_silent_socket() {
        use std::io::IsTerminal;
        let refused = std::io::stdin().is_terminal() || stdin_wait::is_silent_socket();
        assert_eq!(should_read_stdin(&[]), !refused);
    }

    // ========================================================================
    // read_bounded tests
    // ========================================================================

    #[test]
    fn test_read_bounded_under_limit() {
        let data = b"hello world";
        let result = read_bounded(data.as_ref(), 1024).unwrap();
        assert_eq!(result, "hello world");
    }

    #[test]
    fn test_read_bounded_exactly_at_limit_is_ok() {
        // buf.len() + n > max_bytes triggers the error, so exactly max_bytes
        // bytes must succeed.
        let data = vec![b'A'; 100];
        let result = read_bounded(data.as_slice(), 100).unwrap();
        assert_eq!(result.len(), 100);
    }

    #[test]
    fn test_read_bounded_over_limit_returns_error() {
        let data = vec![b'X'; 200];
        let err = read_bounded(data.as_slice(), 100).unwrap_err();
        assert!(
            err.to_string().contains("exceeded"),
            "expected 'exceeded' in error message, got: {err}"
        );
    }

    #[test]
    fn test_read_bounded_invalid_utf8_falls_back_to_lossy() {
        let data: &[u8] = b"\xff\xfeok";
        let result = read_bounded(data, 1024).unwrap();
        assert_eq!(result, "\u{FFFD}\u{FFFD}ok");
    }

    #[test]
    fn test_copy_stdin_raw_preserves_valid_and_invalid_utf8() {
        for input in ["café\r\nlog".as_bytes(), b"caf\xe9\r\n\0log"] {
            let mut out = Vec::new();
            copy_stdin_raw(input, &mut out).unwrap();
            assert_eq!(out, input);
        }
    }

    #[test]
    fn test_read_bounded_empty_input() {
        let result = read_bounded(b"".as_ref(), 1024).unwrap();
        assert!(result.is_empty());
    }
}
