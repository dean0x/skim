//! skim CLI - Command-line interface for rskim-core
//!
//! ARCHITECTURE: Thin I/O layer over rskim-core library.
//! This binary handles:
//! - File I/O (reading from disk/stdin)
//! - CLI argument parsing (clap)
//! - Output formatting (stdout/stderr)
//! - Process exit codes
//! - Multi-file glob pattern matching
//! - File-based caching with mtime invalidation

mod analytics;
mod cache;
mod cascade;
mod cmd;
mod debug;
mod format;
mod multi;
mod output;
mod process;
mod run_budget;
mod runner;
mod symbol;
mod tokens;

use clap::Parser;
use std::path::PathBuf;
use std::process::ExitCode;

use rskim_core::{Language, Mode};

// ============================================================================
// Thread-spawn guard
// ============================================================================

/// Set to `true` immediately before the first thread is spawned (just before
/// `cmd::dispatch()`).  `strip_skim_wrappers_from_path()` and
/// `set_env_before_threads()` (every `set_var` of the start-up path) assert this
/// is still `false` so that a future reordering of `main()` is caught at
/// runtime rather than silently producing a data race on `set_var`.
static THREADS_SPAWNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

// ============================================================================
// Pre-parse routing (subcommand disambiguation)
// ============================================================================

/// Resolved invocation after pre-parse disambiguation.
enum Invocation {
    /// Classic file/directory/glob/stdin operation (existing behavior).
    FileOperation,
    /// A known subcommand with its remaining args.
    Subcommand { name: String, args: Vec<String> },
}

/// Returns true if `flag` is a flag that consumes the next token as its value.
///
/// SYNC NOTE: If you add a new flag with a value to `Args`, add it here too.
/// Failure to sync only causes a bug if the flag's value happens to match a
/// known subcommand name AND no file with that name exists on disk.
fn is_flag_with_value(flag: &str) -> bool {
    matches!(
        flag,
        "--mode"
            | "-m"
            | "--language"
            | "-l"
            | "--lang"
            | "--filename"
            | "--jobs"
            | "-j"
            | "--max-lines"
            | "--last-lines"
            | "--symbol"
            | "--tokens"
            | "--since"
            | "--session"
            | "--agent"
            | "--format"
            | "--session-id"
    )
}

/// Returns true if `token` looks like a file path, directory, or glob pattern
/// rather than a subcommand name.
///
/// Heuristics (any match means file-like):
/// - Contains `.` (file extension)
/// - Contains `/` or `\` (path separator)
/// - Is `-` (stdin)
/// - Contains `*`, `?`, `[`, or `{` (glob metacharacter via [`multi::GLOB_METACHARACTERS`])
fn looks_like_file_or_glob(token: &str) -> bool {
    token == "-" || token.contains(['.', '/', '\\']) || token.contains(multi::GLOB_METACHARACTERS)
}

/// Index of the first *positional* token in `args` (argv with `argv[0]` already
/// dropped), or `None` when there is none.
///
/// A token is positional only if it is neither a flag nor the separate-token
/// **value** of a preceding value-taking flag.  `starts_with('-')` alone cannot
/// tell those apart: in `--mode structure file.ts` the token `structure` does
/// not start with `-` yet is not a positional, and treating it as one is
/// precisely the bug this function exists to prevent (F11).  Value-taking flags
/// come from [`is_flag_with_value`] — the single existing table — so no second
/// flag-arity list is introduced here.
///
/// A POSIX `--` ends the scan with `None`: everything after it is data, never a
/// token skim routes on.
///
/// PURITY: a total function of the already-materialised slice.  No I/O, no env
/// reads, no allocation, spawns nothing — so it is safe to call before
/// `THREADS_SPAWNED` is set (see [`strip_skim_wrappers_from_path`]).
fn first_positional(args: &[String]) -> Option<usize> {
    let mut i = 0;

    while i < args.len() {
        let arg = args[i].as_str();

        // CRITICAL: `--` must be checked before `starts_with('-')`.
        // Without this, `skim -- test` would skip `--`, find `test`,
        // and incorrectly route to Subcommand.
        if arg == "--" {
            return None;
        }

        if arg.starts_with('-') {
            if arg.contains('=') {
                // `--flag=value` carries its value in the same token — skip one.
                i += 1;
            } else if is_flag_with_value(arg) {
                i += 2; // skip the flag AND its separate-token value
            } else {
                i += 1; // boolean flag
            }
            continue;
        }

        // Found a positional argument
        return Some(i);
    }

    None
}

/// Whether `token`, appearing as the first positional, routes to a subcommand
/// rather than to a file operation.
///
/// This is exactly the conjunction [`resolve_invocation`] applies, and both call
/// it — file-like shapes win over a same-named subcommand, so `skim ./grep`
/// still reads a file.  Sharing the predicate is the point: the skim-flag zone
/// must stop on precisely the tokens for which `resolve_invocation` hands the
/// remaining argv to another program, and a second copy of the rule could drift
/// away from that guarantee (security-5).
///
/// PURITY: same contract as [`first_positional`] — pure, allocation-free, spawns
/// nothing.  `cmd::is_known_subcommand` is a `binary_search` over a `'static`
/// array.
fn is_subcommand_token(token: &str) -> bool {
    !looks_like_file_or_glob(token) && cmd::is_known_subcommand(token)
}

/// The sub-slice of `pre_sep` in which skim's **own** flags (`--debug`,
/// `--passthrough`) are legal on a **skim-typed** command line (`skim …`).
/// [`wrapper_flag_zone`] is the rule for the PATH-wrapper surface.
///
/// `pre_sep` is argv without `argv[0]` and already truncated at the first POSIX
/// `--`.  The zone is then bounded by one further rule:
///
/// | first positional in `pre_sep`        | zone            | why |
/// |--------------------------------------|-----------------|-----|
/// | none (all flags)                     | all of `pre_sep`| nothing else owns these args |
/// | a subcommand token (`grep`, `git`)   | `..idx`         | the wrapped tool owns everything from `idx` on — **security-5** |
/// | anything else (a file / path / glob) | all of `pre_sep`| `Invocation::FileOperation`; no other program receives these args |
///
/// The middle row is the security property: `skim grep -e --passthrough f` must
/// leave `--passthrough` alone, because it is grep's `-e` *pattern data*.  If it
/// were consumed, `strip_skim_flags` would also delete it from grep's argv, so
/// grep would search stdin for the filename — a wrong answer with exit 0 and no
/// diagnostic.  Because [`is_subcommand_token`] is the same predicate
/// `resolve_invocation` routes on, the zone provably stops wherever a
/// `Invocation::Subcommand` dispatch would forward argv onward, and widens only
/// where it would not.
///
/// PURITY: pure, allocation-free, spawns nothing (see [`first_positional`]).
fn skim_flag_zone(pre_sep: &[String]) -> &[String] {
    match first_positional(pre_sep) {
        Some(idx) if is_subcommand_token(pre_sep[idx].as_str()) => &pre_sep[..idx],
        _ => pre_sep,
    }
}

/// The skim-flag zone on the **PATH-wrapper** surface: always empty.
///
/// Under a `~/.skim/bin/<tool>` symlink `argv[0]` is the tool, so *every*
/// argument belongs to the tool and skim reads no flag of its own from the
/// line.  `SKIM_PASSTHROUGH=1` and `SKIM_DEBUG=1` are the controls on this
/// surface.
///
/// No prefix rule is safe here, because skim cannot tell its own flag from a
/// token that the tool owns.  Two measured shapes:
///
/// - After a positional: [`skim_flag_zone`] would widen to the whole line,
///   because no positional is a subcommand token.  `docker run img cmd
///   --passthrough` would then switch skim to passthrough mode on the
///   containerised command's own argument, and `strip_skim_flags` would delete
///   the token from docker's argv.
/// - Inside a leading run of flags: the separate-token value of a tool flag
///   starts with `-` too.  In `grep -e --passthrough f` the token is the
///   pattern of `-e`.  A leading-flag rule would delete it, so grep would read
///   its pattern `f` from stdin and answer wrongly with exit 0.
///
/// PURITY: pure, allocation-free, spawns nothing (see [`first_positional`]).
fn wrapper_flag_zone(pre_sep: &[String]) -> &[String] {
    &pre_sep[..0]
}

/// Exit code for CLI usage errors (including invalid UTF-8 arguments).
const USAGE_EXIT_CODE: u8 = 2;

/// Usage error text when a command-line argument is not valid UTF-8.
const NON_UTF8_ARG_ERROR: &str = "argument is not valid UTF-8";

/// Which usage-error formatter applies when `argv[1..]` contains invalid UTF-8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NonUtf8Target {
    /// `skim search` — prints `skim search: …` on stderr and, when `json`,
    /// `{"error": …}` on stdout.
    Search { json: bool },
    /// `skim graph` — prints `skim graph: …` on stderr and, when `json`,
    /// `{"error": …}` on stdout.
    Graph { json: bool },
    /// Any other `skim` command or PATH wrapper — prints `skim: …` on stderr.
    Generic,
}

/// Convert `args` (`argv[1..]`) to UTF-8 strings, returning `None` if any
/// argument contains invalid UTF-8.
fn decode_utf8_args(args: &[std::ffi::OsString]) -> Option<Vec<String>> {
    args.iter()
        .map(|arg| arg.to_str().map(str::to_owned))
        .collect()
}

/// Whether raw subcommand arguments ask for `--json` before a POSIX `--`.
///
/// Mirrors `cmd::search::args::wants_json` on `&[OsString]` so non-UTF-8
/// arguments never block detecting `--json`.
fn wants_json_os(args: &[std::ffi::OsString]) -> bool {
    args.iter()
        .take_while(|a| a.as_os_str() != "--")
        .any(|a| a.as_os_str() == "--json")
}

/// Classify a non-UTF-8 invocation so commands that support `--json` error
/// objects (`search` and `graph`) still emit their documented error shape.
///
/// Follows the same leading-flag skip rule as [`first_positional`]. If a
/// non-UTF-8 token appears before any subcommand name (either as a standalone
/// token or as the value of a leading value-taking flag), the error belongs to
/// top-level `skim` rather than a subcommand after it.
fn classify_non_utf8_target(
    wrapper_tool: Option<&str>,
    cli_args: &[std::ffi::OsString],
) -> NonUtf8Target {
    if wrapper_tool.is_some() {
        return NonUtf8Target::Generic;
    }

    let mut i = 0;
    let subcommand = loop {
        let Some(arg) = cli_args.get(i) else {
            break None;
        };
        let Some(text) = arg.to_str() else {
            break None;
        };
        if text == "--" {
            break None;
        }
        if text.starts_with('-') {
            if text.contains('=') {
                i += 1;
            } else if is_flag_with_value(text) {
                if cli_args.get(i + 1).and_then(|v| v.to_str()).is_none() {
                    break None;
                }
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        break Some((text, &cli_args[i + 1..]));
    };

    match subcommand {
        Some(("search", rest)) => NonUtf8Target::Search {
            json: wants_json_os(rest),
        },
        Some(("graph", rest)) => NonUtf8Target::Graph {
            json: wants_json_os(rest),
        },
        _ => NonUtf8Target::Generic,
    }
}

/// Report a non-UTF-8 argument usage error and return exit code 2 (or 141 if a
/// JSON error write hits a closed stdout pipe).
fn fail_non_utf8_args(wrapper_tool: Option<&str>, cli_args: &[std::ffi::OsString]) -> ExitCode {
    match classify_non_utf8_target(wrapper_tool, cli_args) {
        NonUtf8Target::Search { json } => cmd::fail_search_usage(NON_UTF8_ARG_ERROR, json),
        NonUtf8Target::Graph { json } => cmd::fail_graph_usage(NON_UTF8_ARG_ERROR, json),
        NonUtf8Target::Generic => {
            let _ = cmd::execution::write_line_to_stderr(&format!("skim: {NON_UTF8_ARG_ERROR}"));
            ExitCode::from(USAGE_EXIT_CODE)
        }
    }
}

/// Pre-parse `args` (`argv[1..]`, already validated as UTF-8) to decide
/// whether to route to a subcommand or fall through to the existing file
/// operation path.
///
/// Disambiguation rules (priority-ordered, first match wins):
///
/// | Condition                                    | Route         |
/// |----------------------------------------------|---------------|
/// | No positional arg found                      | FileOperation |
/// | `--` appears before first positional          | FileOperation |
/// | Contains `.`                                  | FileOperation |
/// | Contains `/` or `\`                           | FileOperation |
/// | Is `-`                                        | FileOperation |
/// | Contains `*`, `?`, `[`, or `{`                  | FileOperation |
/// | Is known subcommand                           | Subcommand    |
/// | Everything else                               | FileOperation |
fn resolve_invocation(args: &[String]) -> anyhow::Result<Invocation> {
    // Shared with the skim-flag zone in `main()` so the two cannot drift.
    let Some(pos_idx) = first_positional(args) else {
        return Ok(Invocation::FileOperation);
    };
    let positional = args[pos_idx].as_str();

    // File-like heuristics: if it looks like a file/path/glob, treat as file
    if looks_like_file_or_glob(positional) {
        return Ok(Invocation::FileOperation);
    }

    // Known subcommand check — subcommands always take priority.
    // Use `skim ./name` or a full path to read a file that shares a subcommand name.
    if is_subcommand_token(positional) {
        let name = positional.to_string();
        let remaining_args: Vec<String> = args[pos_idx + 1..].to_vec();
        return Ok(Invocation::Subcommand {
            name,
            args: remaining_args,
        });
    }

    // #352: `proxy` is compiled out of default builds. Bare `skim proxy` must fail
    // actionably instead of falling into the file-op path (which would error with
    // "No such file or directory" — or silently skim a file named `proxy`). This
    // also keeps subcommand-over-file shadowing identical across feature configs.
    #[cfg(not(feature = "proxy"))]
    if positional == "proxy" {
        anyhow::bail!("'proxy' requires a build with --features proxy");
    }

    // Unknown word — fall through to FileOperation (clap handles errors)
    Ok(Invocation::FileOperation)
}

/// Maximum number of parallel jobs (threads) to prevent resource exhaustion
const MAX_JOBS: usize = 128;

/// Maximum value for --max-lines to prevent unreasonable memory allocation
const MAX_MAX_LINES: usize = 1_000_000;

/// Maximum value for --tokens to prevent unreasonable values
const MAX_TOKEN_BUDGET: usize = 10_000_000;

/// skim - Smart code reader for AI agents
///
/// Transform source code by stripping implementation details while
/// preserving structure, signatures, and types.
/// Version string: "X.Y.Z (shortsha)" — or "X.Y.Z (unknown)" for tarball builds.
const VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (",
    env!("SKIM_GIT_COMMIT"),
    ")"
);

#[derive(Parser, Debug)]
#[command(name = "skim")]
#[command(author, version = VERSION, about, long_about = None)]
#[command(after_help = "EXAMPLES:\n  \
    skim file.ts                             Read TypeScript with structure mode (cached)\n  \
    skim file.py --mode signatures           Extract Python signatures\n  \
    skim file.rs | bat -l rust               Skim Rust and highlight\n  \
    cat code.ts | skim - --lang=ts           Read from stdin with --lang alias\n  \
    skim - -l python < script.py             Short form language flag\n  \
    skim - --filename=main.rs < main.rs      Detect language from filename hint\n  \
    skim src/                                Process all files in directory recursively\n  \
    skim 'src/**/*.ts'                       Process all TypeScript files (glob pattern)\n  \
    skim '*.{js,ts}' --no-header             Process multiple files without headers\n  \
    skim . --jobs 8                          Process current directory with 8 threads\n  \
    skim file.ts --no-cache                  Disable caching for pure transformation\n  \
    skim --clear-cache                       Clear the parser cache and old search index data\n\n\
INPUT NOTES:\n  \
    Skim reads existing paths literally, even if they contain glob characters.\n  \
    With SKIM_PASSTHROUGH=1, skim - and skim log copy stdin bytes unchanged.\n  \
    On Unix, npm ls/list/outdated, yarn/pnpm outdated, pip list, ls and tree can read stdin.\n  \
    If an eligible pipe or socket gives no data or EOF within 300 ms, skim runs the tool without stdin.\n  \
    Skim prints a notice. On Windows and other non-Unix systems, the read can still block.\n\n\
SUBCOMMANDS:\n  \
    cargo <test|build|clippy|nextest|audit>  Cargo subcommand compression\n  \
    go test                                  Go test compression\n  \
    pytest / vitest / jest                   Test runner compression\n  \
    tsc                                      TypeScript build compression\n  \
    eslint / ruff / mypy / biome / ...       Lint output compression\n  \
    npm / pnpm / pip                         Package manager compression\n  \
    gh / aws / curl / wget                   Infrastructure tool compression\n  \
    find / grep / ls / rg / tree             File operation compression\n  \
    git                                      Git output compression (diff, status, log, ...)\n  \
    graph                                    Find calls by name\n  \
    heatmap                                  Git history risk/coupling analysis\n  \
    log                                      Log output compression\n  \
    agents                                   Show detected AI agents\n  \
    completions <SHELL>                      Generate shell completions\n  \
    discover                                 Identify missed optimizations\n  \
    doctor                                   Check skim installation health and report provenance drift\n  \
    init                                     Initialize skim configuration\n  \
    learn                                    Detect CLI error patterns\n  \
    rewrite <COMMAND>...                     Rewrite commands into skim equivalents\n  \
    search                                   Find where a name is defined and used\n  \
    stats [--since N] [--format json]        Token analytics dashboard\n\n\
For more info: https://github.com/dean0x/skim")]
struct Args {
    /// Files, directories, or glob patterns to process (use '-' for stdin).
    /// Multiple arguments are accepted: `skim file1.ts file2.ts` or `skim 'src/**/*.ts' file.py`.
    #[arg(value_name = "FILE")]
    files: Vec<String>,

    /// Transformation mode
    #[arg(short, long, value_enum, default_value = "structure")]
    #[arg(help = "Transformation mode: structure, signatures, types, full, minimal, or pseudo")]
    mode: ModeArg,

    /// Override language detection. Without a detected language, stdin uses the raw text view.
    /// The default character limit still applies to that view.
    #[arg(short, long, alias = "lang", value_enum)]
    #[arg(
        help = "Programming language: typescript, javascript, python, rust, go, java, c, cpp, csharp, ruby, sql, kotlin, swift, bash, markdown, json, yaml, toml (or use --filename for auto-detection from stdin)"
    )]
    language: Option<LanguageArg>,

    /// Filename hint for language detection when reading from stdin
    #[arg(long, value_name = "NAME")]
    #[arg(help = "Filename hint for stdin language detection (e.g., main.rs)")]
    filename: Option<String>,

    /// Deprecated: accepted for backward compatibility but has no effect.
    ///
    /// This flag was dead code (never referenced in logic) and will be
    /// removed in a future major version. Hidden from --help output.
    #[arg(long, hide = true)]
    _force: bool,

    /// Disable file headers when processing multiple files
    #[arg(long, help = "Don't print file path headers for multi-file output")]
    no_header: bool,

    /// Number of parallel jobs (default: number of CPUs)
    #[arg(
        short,
        long,
        help = "Number of parallel jobs for multi-file processing"
    )]
    jobs: Option<usize>,

    /// Don't respect .gitignore rules when scanning directories or globs.
    /// Also includes hidden files and directories (dotfiles) that are excluded by default.
    #[arg(
        long,
        help = "Don't respect .gitignore rules (include all files, including hidden/dotfiles)"
    )]
    no_ignore: bool,

    /// Disable caching (caching is enabled by default for performance)
    #[arg(long, help = "Disable caching of transformed output")]
    no_cache: bool,

    /// Clear the parser cache and the old search index data (the cache folder holds both)
    #[arg(
        long,
        help = "Clear the parser cache and old search index data, and exit"
    )]
    clear_cache: bool,

    /// Show token count statistics (output to stderr)
    #[arg(long, help = "Show token reduction statistics")]
    show_stats: bool,

    /// Maximum output lines (AST-aware smart truncation)
    ///
    /// Emits at most N lines total, including the elision marker. For N > 1:
    /// N-1 content lines + 1 marker = exactly N. For N = 1 (the irreconcilable
    /// case): 1 content line + 1 marker = 2 total — spending the only slot on
    /// the marker would return a view with no code, violating ADR-016.
    /// The marker only appears when the output is actually truncated; files
    /// with fewer than N lines are emitted verbatim with no marker.
    ///
    /// Types and signatures are kept over imports, which are kept over bodies.
    /// Never cuts mid-signature or mid-type-definition.
    #[arg(
        long,
        value_name = "N",
        help = "Emit at most N lines in total, including the elision marker \
                (N=1 emits one content line plus the marker); equivalent to `head -N` with disclosure"
    )]
    max_lines: Option<usize>,

    /// Keep only the last N lines of output
    ///
    /// Emits at most N lines total from the tail, including the elision marker.
    /// For N > 1: 1 marker + N-1 content lines = exactly N. For N = 1 (the
    /// irreconcilable case): 1 marker + 1 content line = 2 total — spending
    /// the only slot on the marker would return a view with no code, violating
    /// ADR-016. The marker only appears when the output is actually truncated;
    /// files with fewer than N lines are emitted verbatim with no marker.
    /// Mirrors `--max-lines` semantics; mutually exclusive with it.
    #[arg(
        long,
        value_name = "N",
        help = "Emit at most N lines in total from the tail, including the elision marker \
                (N=1 emits one content line plus the marker); equivalent to `tail -N` with disclosure"
    )]
    last_lines: Option<usize>,

    /// Print only the source lines of the declaration or Markdown section named NAME
    ///
    /// Prints the raw source lines of one function, type, class or other
    /// declaration of a single file. `Type::name` or `Type.name` selects a
    /// member of `Type`. When several declarations share the name, all are
    /// printed, each under a `==> path:A-B name (k of n) <==` header.
    ///
    /// Stderr carries a notice that gives the lines shown and the lines above
    /// and below that are not. `--max-lines`, `--last-lines` and
    /// `--line-numbers` apply to the selected lines; line numbers start at
    /// the declaration's first line. Needs exactly one file path; does not
    /// combine with `--tokens` or a `--mode` other than `full`. For a
    /// Markdown file, NAME is the heading text without its `#` marks (case
    /// sensitive), and the read prints that section with its subsections.
    /// Not available for JSON, YAML or TOML.
    ///
    /// Exit codes: 1 no declaration with that name, 2 the options cannot
    /// mean a symbol read, 3 the file's language has no declarations.
    #[arg(
        long,
        value_name = "NAME",
        help = "Print only the source lines of the declaration or Markdown section named NAME (Type::name selects a member)"
    )]
    symbol: Option<String>,

    /// One budget covers the whole output of a run, with headers and markers.
    ///
    /// The budget counts stdout, not stderr.
    /// Modes: full -> minimal -> pseudo -> structure -> signatures -> types.
    /// Start at --mode if set, else structure. A step-down serves types over
    /// signatures when types fits and keeps more declarations. If no view fits, cut whole lines
    /// with exact counts, then omit trailing files.
    ///
    /// For tiny multi-file budgets, the omitted-files line can exceed N; no file
    /// content prints. For tiny single-file or stdin budgets, the count stays on
    /// stdout and the SKIM_PASSTHROUGH=1 remedy prints on stderr.
    #[arg(
        long,
        value_name = "N",
        help = "One budget covers the whole output of a run, with headers and markers. \
                The budget counts stdout, not stderr. \
                Modes: full -> minimal -> pseudo -> structure -> signatures -> types. \
                A step-down serves types over signatures when types fits and keeps more declarations. \
                Cut whole lines, then omit trailing files. For tiny multi-file budgets, \
                the omitted-files line can exceed N; no file content prints. \
                Use SKIM_PASSTHROUGH=1 for full output"
    )]
    tokens: Option<usize>,

    /// Annotate output with original source line numbers.
    ///
    /// Each output line is prefixed with its 1-indexed source line number and a tab:
    /// `{source_line}\t{content}`. Omission/truncation markers have no prefix.
    ///
    /// Useful when you need line numbers for Edit operations but want to survey
    /// structure first: `skim file.ts -n` gives both structure AND line numbers.
    #[arg(
        short = 'n',
        long,
        help = "Annotate output with original source line numbers"
    )]
    line_numbers: bool,

    /// Disable analytics recording for this invocation
    #[arg(long, help = "Disable analytics recording")]
    disable_analytics: bool,

    /// Session attribution ID injected by the rewrite hook (#317).
    ///
    /// Consumed pre-clap by `parse_session_id`; this field exists ONLY so the
    /// FileOperation path accepts the flag. Without it, every hook-rewritten
    /// `cat <file>` (→ `skim --session-id=… <file>`) errored with
    /// "unexpected argument '--session-id'".
    #[arg(
        long = "session-id",
        hide = true,
        require_equals = true,
        value_name = "ID"
    )]
    _session_id: Option<String>,

    /// Enable debug output (warnings/notices on stderr)
    #[arg(long, global = true)]
    debug: bool,

    /// Bypass all compression and exec the real tool with raw argv.
    ///
    /// Equivalent to setting `SKIM_PASSTHROUGH=1`. When set, skim-only flags
    /// are stripped from the forwarded argv so the underlying tool never sees
    /// flags it does not understand.
    ///
    /// Stripped flags (all tools): `--show-stats`, `--passthrough`, `--debug`
    /// (unless the tool owns `--debug` per its rewrite rule), `--max-lines N`
    /// / `--max-lines=N` (value-bearing), `--tokens N` / `--tokens=N`
    /// (value-bearing), `--line-numbers` (long form only; `-n` is NOT
    /// stripped — `git log -n <count>` is tool-owned), `--last-lines N` /
    /// `--last-lines=N` (value-bearing; stripped if present).
    ///
    /// Additionally stripped for `git` only: bare `--json` (before `--`),
    /// `--mode` / `--mode=<val>`.
    ///
    /// Nothing is stripped after a bare `--` end-of-options separator.
    ///
    /// ORDERING: detected and latched into an atomic BEFORE threads are
    /// spawned (see `main()` startup sequence), so analytics background
    /// threads always observe the correct passthrough state.
    #[arg(
        long,
        help = "Bypass all compression (equivalent to SKIM_PASSTHROUGH=1)"
    )]
    passthrough: bool,
}

/// Build the clap `Command` from `Args` for use by shell completion generation.
///
/// This exposes only the `Command`, not the `Args` struct itself. Used by
/// `cmd/completions.rs` to build a synthetic completion-aware command.
pub(crate) fn file_operation_command() -> clap::Command {
    <Args as clap::CommandFactory>::command()
}

/// Mode argument (clap value_enum wrapper)
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum ModeArg {
    Structure,
    Signatures,
    Types,
    Full,
    Minimal,
    /// Pseudo mode — strips syntactic noise (types, decorators) while preserving logic and visibility
    Pseudo,
}

impl From<ModeArg> for Mode {
    fn from(arg: ModeArg) -> Self {
        match arg {
            ModeArg::Structure => Mode::Structure,
            ModeArg::Signatures => Mode::Signatures,
            ModeArg::Types => Mode::Types,
            ModeArg::Full => Mode::Full,
            ModeArg::Minimal => Mode::Minimal,
            ModeArg::Pseudo => Mode::Pseudo,
        }
    }
}

/// Language argument (clap value_enum wrapper)
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum LanguageArg {
    #[value(name = "typescript", alias = "ts")]
    TypeScript,
    #[value(name = "javascript", alias = "js")]
    JavaScript,
    #[value(alias = "py")]
    Python,
    #[value(alias = "rs")]
    Rust,
    Go,
    Java,
    #[value(alias = "md")]
    Markdown,
    Json,
    #[value(alias = "yml")]
    Yaml,
    C,
    #[value(alias = "c++", alias = "cxx")]
    Cpp,
    Toml,
    #[value(name = "csharp", alias = "cs", alias = "c#")]
    CSharp,
    #[value(alias = "rb")]
    Ruby,
    Sql,
    #[value(alias = "kt")]
    Kotlin,
    Swift,
    #[value(alias = "sh")]
    Bash,
}

impl From<LanguageArg> for Language {
    fn from(arg: LanguageArg) -> Self {
        match arg {
            LanguageArg::TypeScript => Language::TypeScript,
            LanguageArg::JavaScript => Language::JavaScript,
            LanguageArg::Python => Language::Python,
            LanguageArg::Rust => Language::Rust,
            LanguageArg::Go => Language::Go,
            LanguageArg::Java => Language::Java,
            LanguageArg::Markdown => Language::Markdown,
            LanguageArg::Json => Language::Json,
            LanguageArg::Yaml => Language::Yaml,
            LanguageArg::C => Language::C,
            LanguageArg::Cpp => Language::Cpp,
            LanguageArg::Toml => Language::Toml,
            LanguageArg::CSharp => Language::CSharp,
            LanguageArg::Ruby => Language::Ruby,
            LanguageArg::Sql => Language::Sql,
            LanguageArg::Kotlin => Language::Kotlin,
            LanguageArg::Swift => Language::Swift,
            LanguageArg::Bash => Language::Bash,
        }
    }
}

/// Validate a numeric CLI flag is within `[1, max]`.
///
/// `zero_hint` is appended to the zero-value error when present (e.g.
/// "Use --max-lines 1 to get a single line of output."). Pass `None`
/// for flags like `--jobs` where no extra guidance is needed.
fn validate_bounded_arg(
    value: Option<usize>,
    flag_name: &str,
    max: usize,
    zero_hint: Option<&str>,
    max_reason: &str,
) -> anyhow::Result<()> {
    let Some(v) = value else {
        return Ok(());
    };

    if v == 0 {
        let suffix = zero_hint.map_or(String::new(), |hint| format!("\n{hint}"));
        anyhow::bail!("{flag_name} must be at least 1{suffix}");
    }
    if v > max {
        anyhow::bail!("{flag_name} value too high: {v} (maximum: {max})\n{max_reason}");
    }

    Ok(())
}

/// Validate all numeric CLI flags (`--jobs`, `--max-lines`, `--last-lines`, `--tokens`)
fn validate_args(args: &Args) -> anyhow::Result<()> {
    validate_bounded_arg(
        args.jobs,
        "--jobs",
        MAX_JOBS,
        None,
        "Using too many threads can exhaust system resources.\n\
         Recommended: Use default (number of CPUs) or specify a moderate value.",
    )?;
    validate_bounded_arg(
        args.max_lines,
        "--max-lines",
        MAX_MAX_LINES,
        Some("Use --max-lines 1 to get a single line of output."),
        "Files exceeding this limit should be processed without truncation.",
    )?;
    validate_bounded_arg(
        args.last_lines,
        "--last-lines",
        MAX_MAX_LINES,
        Some("Use --last-lines 1 to get a single line of output."),
        "Files exceeding this limit should be processed without truncation.",
    )?;
    validate_bounded_arg(
        args.tokens,
        "--tokens",
        MAX_TOKEN_BUDGET,
        Some("Use --tokens 1 to get the minimum possible output."),
        "This exceeds any reasonable LLM context window.",
    )?;

    if args.max_lines.is_some() && args.last_lines.is_some() {
        anyhow::bail!(
            "--max-lines and --last-lines are mutually exclusive\n\
             Use --max-lines to keep the first N lines, or --last-lines to keep the last N lines."
        );
    }

    // --filename is only valid when the single argument is '-' (stdin)
    if args.filename.is_some() && !(args.files.len() == 1 && args.files[0] == "-") {
        anyhow::bail!(
            "--filename is only valid when reading from stdin (file argument is '-')\n\
             For files on disk, language is auto-detected from the file extension."
        );
    }

    Ok(())
}

/// Reject the option mixes that cannot mean `--symbol NAME`.
///
/// Every refusal is a [`symbol::SymbolError::Usage`] (exit 2). `mode_given` is
/// true only when `--mode` was typed: the default is `structure`, which would
/// otherwise look like a conflicting choice on every symbol read.
fn validate_symbol_args(args: &Args, mode_given: bool) -> anyhow::Result<()> {
    let Some(name) = args.symbol.as_deref() else {
        return Ok(());
    };
    let usage = |message: String| anyhow::Error::from(symbol::SymbolError::Usage(message));

    if name.is_empty() {
        return Err(usage("--symbol needs a non-empty name".to_string()));
    }
    if args.files.len() != 1 || args.files[0] == "-" {
        return Err(usage("--symbol needs exactly one file path".to_string()));
    }
    if mode_given && !matches!(args.mode, ModeArg::Full) {
        return Err(usage(format!(
            "--symbol prints source lines and needs --mode full, not --mode {:?}",
            Mode::from(args.mode).name()
        )));
    }
    if args.tokens.is_some() {
        return Err(usage("--symbol does not combine with --tokens".to_string()));
    }
    Ok(())
}

/// Detect whether this binary was invoked via a symlink with a tool name as argv[0].
///
/// When `~/.skim/bin/git` is invoked, argv[0] will be something like
/// `/Users/x/.skim/bin/git`. We extract the file stem (`"git"`), check that
/// it is a known non-meta subcommand, and return `Some((name, remaining_args))`.
///
/// Returns `None` when:
/// - argv[0] stem is `"skim"` or `"rskim"` (normal invocation)
/// - stem is not a known subcommand (unrecognized tool)
/// - stem is a meta subcommand (`init`, `stats`, etc.) — those should not be symlinked
///
/// This function is `pub(crate)` only for testability. `main()` calls it via
/// `wrapper_tool_from_argv0()`, which reads `argv[0]` from `std::env::args_os()`.
///
/// DESIGN: passthrough mode (`SKIM_PASSTHROUGH=1`) is intentionally NOT checked
/// here. The handler dispatched from `cmd::dispatch()` already checks it
/// internally via `is_passthrough_mode()`.
pub(crate) fn detect_argv0_for(name: &str) -> bool {
    // Normal binary names: not a symlink dispatch
    if name == "skim" || name == "rskim" {
        return false;
    }
    // Must be a known subcommand
    if !cmd::is_known_subcommand(name) {
        return false;
    }
    // Meta subcommands should not be symlink targets
    if cmd::is_meta_subcommand(name) {
        return false;
    }
    true
}

/// Extract the file stem from an `argv[0]` OS string.
///
/// Returns the last path component (without extension) of `argv0` as a
/// `String`, or `None` if the path has no file name component or its stem
/// contains non-UTF-8 bytes. Non-UTF-8 bytes in parent directory components do
/// not prevent extracting a valid UTF-8 stem.
///
/// Examples:
/// - `"/Users/x/.skim/bin/git"` → `Some("git")`
/// - `"skim"` → `Some("skim")`
/// - `"rskim"` → `Some("rskim")`
///
/// Extracted as a pure function so it can be unit-tested independently of
/// `std::env::args_os()`.
fn extract_argv0_stem(argv0: impl AsRef<std::ffi::OsStr>) -> Option<String> {
    std::path::Path::new(argv0.as_ref())
        .file_stem()?
        .to_str()
        .map(str::to_string)
}

/// The wrapped tool this process is standing in for, from `argv[0]` alone.
///
/// `Some("git")` when invoked as `~/.skim/bin/git`; `None` for a `skim`-typed
/// invocation.  Sole composition of [`extract_argv0_stem`] + [`detect_argv0_for`]
/// — both wrapper dispatch and the skim-flag zone in `main()` go through it,
/// so the two cannot disagree about which surface is live.
fn wrapper_tool_from_argv0(argv0: Option<&std::ffi::OsStr>) -> Option<String> {
    let stem = extract_argv0_stem(argv0?)?;
    detect_argv0_for(&stem).then_some(stem)
}

/// Extract and validate `--session-id=VALUE` from a command-line argument iterator.
///
/// Returns `Some(value)` when exactly one `--session-id=VALUE` argument is present
/// and `value` passes [`analytics::is_safe_session_id`]. Returns `None` when the
/// flag is absent, the value is empty, the value is unsafe, or the value exceeds
/// 128 characters.
///
/// Only the equals form (`--session-id=VALUE`) is recognised. The space-separated
/// form (`--session-id VALUE`) is not supported — accepting the space form would
/// complicate the pre-parse routing logic.
///
/// **Priority**: this function is the forward-compat *fallback* only (#1.1).
/// The hook no longer injects `--session-id` into the rewritten command; the flag
/// is honoured here only so an OLD hook talking to a NEW binary (skew scenario)
/// is not silently dropped. New code should attribute via sidecar or env var.
///
/// This is a pure function over an iterator so it can be unit-tested without
/// mutating `std::env::args()`.
fn parse_session_id<I, S>(args: I) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    args.into_iter()
        .find_map(|a| a.as_ref().strip_prefix("--session-id=").map(str::to_string))
        .filter(|s| analytics::is_safe_session_id(s))
}

/// Pure PATH filter: removes all entries that match the wrappers directory from `path`.
///
/// Returns `Some(filtered)` when at least one entry was removed, `None` when
/// the wrappers directory is absent from `path` or nothing was removed.
///
/// Extracted as a pure function (no `set_var`) so it can be unit-tested
/// directly without touching the process environment.
///
/// The `wrappers_dir` parameter is the resolved wrappers directory (from
/// `cmd::skim_wrappers_dir()`).  Accepting it explicitly rather than calling
/// `skim_wrappers_dir()` internally keeps the function testable with arbitrary
/// paths — including paths that do NOT contain `.skim` (D6 fix: the old
/// hardcoded `b".skim"` fast-path check would silently skip filtering when
/// `SKIM_WRAPPERS_DIR` pointed outside `~/.skim/`, leaving the wrapper dir in
/// PATH and causing infinite recursion in the tool handler).
fn filter_wrappers_from_path(
    path: &std::ffi::OsStr,
    wrappers_dir: Option<&std::path::Path>,
) -> Option<std::ffi::OsString> {
    let wrappers_dir = wrappers_dir?;

    // Fast-path: if the raw PATH bytes contain no substring matching the
    // wrappers directory, the directory cannot be present. Skip the expensive
    // split-normalize-filter-join — this is the common case when
    // `skim init --wrappers` has not been run.
    //
    // D6: the needle is derived from the ACTUAL resolved wrappers_dir rather
    // than a hardcoded b".skim" substring. This ensures that
    // SKIM_WRAPPERS_DIR=/custom/skim-wrappers (a path without ".skim") is
    // still correctly stripped from PATH.
    let dir_bytes = wrappers_dir.as_os_str().as_encoded_bytes();
    if !dir_bytes.is_empty()
        && !path
            .as_encoded_bytes()
            .windows(dir_bytes.len())
            .any(|w| w == dir_bytes)
    {
        return None;
    }

    // Syntactic normalization only: collapses trailing slashes and `..`
    // segments so they don't defeat the equality check.  Filesystem symlinks
    // in *parent* directories are NOT resolved — use std::fs::canonicalize
    // if that guarantee is ever needed (PF-003).
    let wrappers_dir_canonical: std::path::PathBuf = wrappers_dir.components().collect();

    let entries: Vec<_> = std::env::split_paths(path).collect();
    let filtered: Vec<_> = entries
        .iter()
        .filter(|p| {
            let normalized: std::path::PathBuf = p.components().collect();
            normalized != wrappers_dir_canonical
        })
        .cloned()
        .collect();

    if filtered.len() == entries.len() {
        // Nothing was removed; caller can skip the set_var.
        return None;
    }

    std::env::join_paths(&filtered).ok()
}

// ============================================================================
// PATH preparation and restart-loop guard
// ============================================================================

/// Exit status for a start that skim refuses because it would start itself
/// again.  It is the shell's "found, cannot run" status.  Exit 1 cannot carry
/// this: for grep, rg, diff and cmp it is a real answer.
const RESTART_REFUSED_EXIT: u8 = 126;

/// Env var that counts the skim processes in one chain of starts.  A literal
/// `const` so the sandbox guard in `tests/cli_init.rs` can resolve the name.
const SKIM_DEPTH_ENV: &str = "SKIM_DEPTH";

/// Env var that names the wrapper process that started a child, as
/// `<tool>:<pid>`.
const SKIM_WRAPPER_PARENT_ENV: &str = "SKIM_WRAPPER_PARENT";

/// Most skim processes allowed in one chain of starts.  Real chains are two to
/// five deep.
const SKIM_DEPTH_LIMIT: u32 = 32;

/// What `stat` reports to identify a file: `(device, inode)`.
type FileId = (u64, u64);

/// Why skim refuses to start.
#[derive(Debug, PartialEq, Eq)]
enum LoopRefusal {
    /// After the PATH change, the first `<tool>` on `PATH` is this binary.
    SelfFirstOnPath,
    /// The direct parent is a skim wrapper for the same tool.
    SameToolParent,
    /// The chain of skim processes is longer than [`SKIM_DEPTH_LIMIT`].
    TooDeep,
}

impl LoopRefusal {
    /// Every refusal skim can print.  [`find_refusal_line`] reads it, so a new
    /// variant must be listed here.
    const ALL: [Self; 3] = [Self::SelfFirstOnPath, Self::SameToolParent, Self::TooDeep];

    /// What went wrong, for a process named `name`.
    fn cause(&self, name: &str) -> String {
        match self {
            Self::SelfFirstOnPath => format!("the first {name} on PATH is skim itself"),
            Self::SameToolParent => format!("a skim named {name} started it"),
            Self::TooDeep => format!(
                "skim started itself {SKIM_DEPTH_LIMIT} times in a row (limit {SKIM_DEPTH_LIMIT})"
            ),
        }
    }

    /// The one stderr line for a refused wrapper start.  It names the tool, and
    /// says how to cure the cause.
    fn line(&self, tool: &str) -> String {
        format!(
            "error: {tool}: {}; a link or copy of skim named {tool} is on PATH outside \
             the skim wrappers folder — remove it or run the real {tool} by its full path",
            self.cause(tool)
        )
    }

    /// The one stderr line for a refused `skim`-typed start, named `program`.
    ///
    /// Only the depth limit refuses such a start.  No link named for a tool is
    /// known then, so the cure names the program that starts skim again.
    fn plain_line(&self, program: &str) -> String {
        format!(
            "error: {program}: {}; a program that skim starts runs skim again — remove \
             that program or run the real tool by its full path",
            self.cause(program)
        )
    }
}

/// The refusal line in `stderr`, when a skim process printed one.
///
/// A line counts only when it equals, byte for byte, a line that [`LoopRefusal`]
/// prints for the program it names.  A tool that exits 126 for its own reason
/// does not match.
pub(crate) fn find_refusal_line(stderr: &str) -> Option<&str> {
    stderr.lines().find(|line| {
        line.strip_prefix("error: ")
            .and_then(|rest| rest.split_once(": "))
            .is_some_and(|(name, _)| {
                LoopRefusal::ALL
                    .iter()
                    .any(|refusal| *line == refusal.line(name) || *line == refusal.plain_line(name))
            })
    })
}

/// `(device, inode)` of what `path` names, following links.  `None` when `stat`
/// fails, and on a platform without inodes.
#[cfg(unix)]
fn file_id_at(path: &std::path::Path) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn file_id_at(_path: &std::path::Path) -> Option<FileId> {
    None
}

/// Identity of the running binary, or `None` when it cannot be read.
fn running_binary_id() -> Option<FileId> {
    file_id_at(&std::env::current_exe().ok()?)
}

/// Parse a decimal count.  Only ASCII digits are valid: no sign, no space, no
/// prefix.
fn parse_decimal_u32(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The depth of this process: the inherited count plus one, saturating.  A
/// missing, malformed or out-of-range inherited value counts as zero.
fn next_depth(current: Option<&std::ffi::OsStr>) -> u32 {
    current
        .and_then(std::ffi::OsStr::to_str)
        .and_then(parse_decimal_u32)
        .unwrap_or(0)
        .saturating_add(1)
}

/// The [`SKIM_WRAPPER_PARENT_ENV`] value that process `pid` exports for `tool`.
fn parent_marker(tool: &str, pid: u32) -> String {
    format!("{tool}:{pid}")
}

/// Whether `marker` says that process `parent_pid` is a skim wrapper for `tool`.
///
/// The parse is closed: `<tool>:<decimal pid>` and nothing else.
fn parent_marker_matches(marker: Option<&std::ffi::OsStr>, tool: &str, parent_pid: u32) -> bool {
    marker
        .and_then(std::ffi::OsStr::to_str)
        .and_then(|text| text.rsplit_once(':'))
        .is_some_and(|(marked_tool, marked_pid)| {
            marked_tool == tool && parse_decimal_u32(marked_pid) == Some(parent_pid)
        })
}

/// Pure verdict for one new skim process: the depth it gets, or why it stops.
///
/// `tool` is `Some` only on the wrapper surface, and only there are `parent_env`
/// and `parent_pid` used.
fn next_level(
    depth_env: Option<&std::ffi::OsStr>,
    parent_env: Option<&std::ffi::OsStr>,
    tool: Option<&str>,
    parent_pid: Option<u32>,
) -> Result<u32, LoopRefusal> {
    let depth = next_depth(depth_env);
    if depth > SKIM_DEPTH_LIMIT {
        return Err(LoopRefusal::TooDeep);
    }
    if let (Some(tool), Some(parent_pid)) = (tool, parent_pid)
        && parent_marker_matches(parent_env, tool, parent_pid)
    {
        return Err(LoopRefusal::SameToolParent);
    }
    Ok(depth)
}

/// What `<folder>/<tool>` is, for the demotion of folders on `PATH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolAt {
    /// The running binary: same device and inode, which holds for a link, a hard
    /// link, a `..` spelling and a symlinked parent alike.
    RunningBinary,
    /// An executable file that is not the running binary.  A spawn of `<tool>`
    /// starts this file and reads no folder after it.
    OtherExecutable,
    /// No file a spawn would start, or a file that cannot be examined.
    NotRunnable,
}

/// Classify `candidate`, the `<tool>` of one `PATH` folder.
fn classify_tool(candidate: &std::path::Path, self_id: FileId) -> ToolAt {
    match file_id_at(candidate) {
        Some(id) if id == self_id => ToolAt::RunningBinary,
        Some(_) if runner::is_executable(candidate) => ToolAt::OtherExecutable,
        _ => ToolAt::NotRunnable,
    }
}

/// Move to the end of `path` every folder whose `<tool>` is the running binary,
/// up to the first folder that holds another executable `<tool>`.
///
/// `Some(new_path)` only when the order changes.  Order is kept in both groups.
/// A folder that cannot be examined stays where it is.  Nothing is removed, so a
/// second program in the same folder still resolves.
///
/// The scan stops at the first other executable `<tool>`: a spawn of `<tool>`
/// reads no folder after it, so a folder after it does not change how `<tool>`
/// resolves.  It also keeps a slow folder after the real tool (a network mount)
/// out of every wrapper start.
///
/// `tool` is `None` for a `skim`-typed start: then no lookup runs at all.
/// `self_id` is a closure for the same reason; it runs at most once.
fn demote_self_dirs(
    path: &std::ffi::OsStr,
    tool: Option<&str>,
    self_id: impl FnOnce() -> Option<FileId>,
) -> Option<std::ffi::OsString> {
    let tool = tool?;
    let self_id = self_id()?;
    demote_until_real_tool(path, |dir| classify_tool(&dir.join(tool), self_id))
}

/// The ordering rule of [`demote_self_dirs`], with `classify` as the one probe
/// of a folder.  It runs once per folder, up to and including the first
/// [`ToolAt::OtherExecutable`], and never after it.
fn demote_until_real_tool(
    path: &std::ffi::OsStr,
    mut classify: impl FnMut(&std::path::Path) -> ToolAt,
) -> Option<std::ffi::OsString> {
    let entries: Vec<std::path::PathBuf> = std::env::split_paths(path).collect();
    let mut reordered: Vec<std::path::PathBuf> = Vec::with_capacity(entries.len());
    let mut selves: Vec<std::path::PathBuf> = Vec::new();
    let mut rest = entries.iter();
    for dir in rest.by_ref() {
        match classify(dir) {
            ToolAt::RunningBinary => selves.push(dir.clone()),
            ToolAt::NotRunnable => reordered.push(dir.clone()),
            ToolAt::OtherExecutable => {
                reordered.push(dir.clone());
                break;
            }
        }
    }
    // Folders after the real tool were not examined and keep their place.
    reordered.extend(rest.cloned());
    reordered.extend(selves);
    if reordered == entries {
        return None;
    }
    std::env::join_paths(&reordered).ok()
}

/// Whether the first executable `<tool>` on `path` is the file `self_id` names.
///
/// This is the file a spawn of `<tool>` would start.
fn first_tool_is_self(path: &std::ffi::OsStr, tool: &str, self_id: FileId) -> bool {
    std::env::split_paths(path)
        .map(|dir| dir.join(tool))
        .find(|candidate| runner::is_executable(candidate))
        .and_then(|candidate| file_id_at(&candidate))
        == Some(self_id)
}

/// The `PATH` a skim process must run with, as `Ok(Some(path))` when it
/// differs from `path`.
///
/// 1. Remove the wrappers folder, so a wrapper link there is not found again.
/// 2. On the wrapper surface only, demote every other folder ahead of the real
///    `<tool>` whose `<tool>` is the running binary (see [`demote_self_dirs`]).
/// 3. Refuse when the first `<tool>` on the result is still the running binary:
///    a spawn of the real tool would only start skim again.
///
/// A `skim`-typed start (`tool` is `None`) gets step 1 only, and `self_id` does
/// not run.
fn plan_wrapper_path(
    path: &std::ffi::OsStr,
    wrappers_dir: Option<&std::path::Path>,
    tool: Option<&str>,
    self_id: impl Fn() -> Option<FileId>,
) -> Result<Option<std::ffi::OsString>, LoopRefusal> {
    let stripped = filter_wrappers_from_path(path, wrappers_dir);
    let Some(tool) = tool else {
        return Ok(stripped);
    };
    let base = stripped.as_deref().unwrap_or(path);
    let demoted = demote_self_dirs(base, Some(tool), &self_id);
    let result = demoted.as_deref().unwrap_or(base);
    if self_id().is_some_and(|id| first_tool_is_self(result, tool, id)) {
        return Err(LoopRefusal::SelfFirstOnPath);
    }
    Ok(demoted.or(stripped))
}

/// `set_var` for the single-threaded start of `main()`.
fn set_env_before_threads(key: &str, value: &std::ffi::OsStr) {
    // Machine-checked single-thread invariant: if a future refactor moves a
    // call below the thread boundary, this panics loudly rather than racing
    // on the environment.
    assert!(
        !THREADS_SPAWNED.load(std::sync::atomic::Ordering::SeqCst),
        "set_env_before_threads({key}) called after threads were spawned"
    );
    // SAFETY: THREADS_SPAWNED is false (asserted above), so no other thread can
    // be reading the environment concurrently.
    unsafe {
        std::env::set_var(key, value);
    }
}

/// Prepare `PATH` so that a spawn of the wrapped tool finds the real tool, and
/// stop at once when it would only find skim again.
///
/// This MUST be the first thing called in `main()`, before any thread is
/// spawned, because `set_var` is not thread-safe.  It writes `PATH` at most
/// once.
///
/// # Why this is needed
///
/// When a link such as `~/.skim/bin/git` starts this binary, that folder is
/// early on `PATH`.  If it stayed there, a handler that spawns `git` would find
/// the link again and start skim again without end.  [`plan_wrapper_path`]
/// removes the wrappers folder, and on the wrapper surface also moves to the end
/// of `PATH` every other folder ahead of the real tool that holds a link to this
/// binary under the tool's name.
///
/// Reading the environment and the file system only: `PATH` is left as it is
/// when the running binary or a folder cannot be examined.
fn strip_skim_wrappers_from_path(tool: Option<&str>) -> Result<(), LoopRefusal> {
    assert!(
        !THREADS_SPAWNED.load(std::sync::atomic::Ordering::SeqCst),
        "strip_skim_wrappers_from_path() called after threads were spawned"
    );
    let Some(path) = std::env::var_os("PATH") else {
        return Ok(());
    };
    let self_id = std::cell::OnceCell::new();
    let lookup = || *self_id.get_or_init(running_binary_id);
    if let Some(new_path) = plan_wrapper_path(&path, cmd::skim_wrappers_dir(), tool, lookup)? {
        set_env_before_threads("PATH", &new_path);
    }
    Ok(())
}

/// Count this process in the chain of skim starts, and mark a wrapper process
/// for its children.  Refuses when the chain is too long or a wrapper for the
/// same tool started this one.  Runs once in `main()`, before any thread.
fn enter_skim_level(tool: Option<&str>) -> Result<(), LoopRefusal> {
    let depth = next_level(
        std::env::var_os(SKIM_DEPTH_ENV).as_deref(),
        std::env::var_os(SKIM_WRAPPER_PARENT_ENV).as_deref(),
        tool,
        tool.and_then(|_| cmd::session_sidecar::get_ppid()),
    )?;
    set_env_before_threads(SKIM_DEPTH_ENV, std::ffi::OsStr::new(&depth.to_string()));
    if let Some(tool) = tool {
        set_env_before_threads(
            SKIM_WRAPPER_PARENT_ENV,
            std::ffi::OsStr::new(&parent_marker(tool, std::process::id())),
        );
    }
    Ok(())
}

// ============================================================================
// D2b (#370) / D5: stdout gate — serve raw when stdout is not a TTY or pipe
// ============================================================================

/// Testable seam: return `true` when stdout should serve raw bytes.
///
/// The gate compresses **iff fd 1 is a terminal or a FIFO**, and serves raw for
/// everything else — regular files, non-terminal character devices, sockets,
/// block devices, directories.
///
/// Kept separate from [`stdout_should_serve_raw`] so tests can drive it with a
/// `Metadata` obtained from a real fd of a chosen type plus an explicit
/// `is_tty`, without having to install that fd as the process's own fd 1.
///
/// # Why `is_tty` is a parameter and not `FileType::is_char_device()`
///
/// This gate used `is_char_device()` as a stand-in for `isatty(1)`. Every
/// character device that is *not* a terminal — `/dev/null`, `/dev/zero`,
/// `/dev/random` — was therefore misclassified as a terminal and compressed
/// into. `is_tty` must come from a real `isatty(1)` test
/// (`std::io::stdout().is_terminal()`); the file type alone cannot answer it.
///
/// # Pipes are ambiguous here by construction
///
/// `| cat` and `| tee out.txt` present fd 1 as the same FIFO. `fstat` cannot
/// see the far end of a pipe, so this gate deliberately defaults FIFOs to
/// *compress* — `| cat` is the overwhelmingly common shape and compressing it
/// is skim's core value. The byte-exact pipe shapes are resolved on the one
/// surface that can observe pipeline structure, the rewrite engine, which
/// hands its verdict to the wrapper out of band (see [`force_raw_requested`]).
#[cfg(unix)]
fn stdout_should_serve_raw_impl(meta: std::io::Result<std::fs::Metadata>, is_tty: bool) -> bool {
    use std::os::unix::fs::FileTypeExt;
    if is_tty {
        // A terminal is a live reader — compression is the whole point.
        return false;
    }
    match meta {
        // Cannot determine the sink (e.g. fd 1 closed) — compress. Preserves
        // the pre-existing defensive default; there is no file to corrupt.
        Err(_) => false,
        Ok(m) => !m.file_type().is_fifo(),
    }
}

/// Return `true` when the process's stdout (fd 1) should receive raw bytes.
///
/// Compress iff fd 1 is a terminal or a pipe; serve raw for every other sink.
///
/// **Shared invariant (cross-surface):** "stdout going somewhere that needs an
/// exact capture must receive the tool's raw bytes, never a skim summary."
/// This invariant is enforced by two independent mechanisms — one per
/// interception surface — because each surface observes the destination at a
/// different stage, and each can see something the other structurally cannot:
/// - **Wrapper surface (here, runtime):** `fstat(fd 1)` + `isatty(1)` after the
///   shell has already consumed `>` and opened the target; no redirect token
///   remains in argv. Ground truth about the fd — blind to the far end of a pipe.
/// - **Rewrite surface (static):** `stdout_redirected_to_file` and
///   `command_needs_exact_bytes` in `cmd/rewrite/compound.rs` — a syntactic scan
///   before the command runs. Blind to what the shell actually did — but it is
///   the only surface that can see `| tee out.txt` and `$(…)`.
///
/// Ground truth decides where it can observe; syntax fills the one gap it cannot
/// (see [`force_raw_requested`]).
///
/// Non-Unix: always returns `false` (compression proceeds normally).
#[cfg(unix)]
#[allow(clippy::disallowed_methods)] // fd 1 identity check: ManuallyDrop borrow without I/O; not a write sink
fn stdout_should_serve_raw() -> bool {
    use std::io::IsTerminal;
    use std::mem::ManuallyDrop;
    use std::os::unix::io::FromRawFd;
    // Borrow fd 1 via a ManuallyDrop wrapper so the destructor never closes it.
    // SAFETY: ManuallyDrop suppresses File's Drop, so fd 1 is never closed
    // (no double-close). If fd 1 is invalid (e.g. the process was started with
    // stdout closed), metadata() returns Err; we fall back to false (compress).
    let f = unsafe { ManuallyDrop::new(std::fs::File::from_raw_fd(1)) };
    stdout_should_serve_raw_impl(f.metadata(), std::io::stdout().is_terminal())
}

#[cfg(not(unix))]
fn stdout_should_serve_raw() -> bool {
    false
}

/// Return `true` when the rewrite surface marked the current command as needing
/// byte-exact stdout **for `tool`**.
///
/// This closes the one gap `fstat` cannot: a pipe's far end. When the PreToolUse
/// hook sees `| tee out.txt`, `$(…)`, or a redirect onto a file/named FIFO, it
/// records a force-raw marker in the PID-keyed sidecar; this wrapper invocation
/// discovers it by walking its process ancestry. The marker is re-evaluated —
/// set *or cleared* — by every hook invocation that reaches command extraction,
/// so it never outlives a command the hook actually processed; five early exits
/// (passthrough mode, AwarenessOnly agents, stdin read error, JSON parse error,
/// missing command field) skip the write.
///
/// # Why the tool name is part of the key
///
/// PPID is not a command identity. Every command an agent runs shares that one
/// PID, so a PPID-only marker was shared mutable state: a `| tee` verdict leaked
/// onto every *other* wrapper invocation under the same agent — a concurrent
/// tool call, a background job, a hook-less nested sub-agent — and an unrelated
/// command's clear could delete a live one. Keying on the command heads the hook
/// saw (`cmd/rewrite/compound.rs::command_heads`) narrows it to the tools that
/// command actually names. See `set_force_raw` for the residual exposure that
/// remains: two *same-tool* commands under one agent still share a key.
///
/// **ACCEPTED LIMITATION (documented, and pinned by
/// `no_hook_means_fstat_only_behaviour` in `tests/cli_stdout_destination.rs`):**
/// the marker exists only when the hook actually fires. A bare wrapper
/// invocation with no PreToolUse hook installed — a plain interactive shell with
/// `~/.skim/bin` on `PATH`, or an agent that bypasses hooks — gets `fstat`-only
/// behaviour, so `git log | tee out.txt` still compresses there. Closing that
/// would require the wrapper to inspect its sibling processes, which is neither
/// portable nor reliable. Skim does not pretend otherwise.
///
/// Failure direction: a stale or missing marker makes a FIFO compress. For
/// `| cat` that is lossless; for a byte-exact consumer (`| tee f`,
/// `| sha256sum`) it is byte loss — measured 304 bytes served instead of 6803,
/// with nothing on stderr. See `session_sidecar.rs` on the same-tool clear
/// (#514) and `no_hook_means_fstat_only_behaviour` for the hook-less case.
fn force_raw_requested(tool: &str) -> bool {
    cmd::resolve_cache_dir()
        .as_deref()
        .is_some_and(|dir| cmd::session_sidecar::read_force_raw(dir, tool))
}

fn main() -> ExitCode {
    // Collect raw OS arguments once so no non-UTF-8 byte in argv can panic
    // inside `std::env::args()`.
    let raw_args_os: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let argv0 = raw_args_os.first().map(std::ffi::OsString::as_os_str);
    let wrapper_tool = wrapper_tool_from_argv0(argv0);

    // Prepare PATH FIRST — before any thread is spawned.  This prevents
    // infinite recursion when invoked as a link or copy named for a wrapped
    // tool.  A start that would only start itself again stops here with exit
    // 126, before it starts any other process.
    if let Err(refusal) = strip_skim_wrappers_from_path(wrapper_tool.as_deref())
        .and_then(|()| enter_skim_level(wrapper_tool.as_deref()))
    {
        let line = match wrapper_tool.as_deref() {
            Some(tool) => refusal.line(tool),
            None => refusal.plain_line(
                &argv0
                    .and_then(extract_argv0_stem)
                    .unwrap_or_else(|| "skim".to_string()),
            ),
        };
        eprintln!("{line}");
        return ExitCode::from(RESTART_REFUSED_EXIT);
    }

    // Validate argv[1..] as UTF-8 before any flag scanning or dispatch.
    // A non-UTF-8 argument ends with a usage error (exit 2) rather than a
    // panic (exit 101), preserving the `--json` error object where supported.
    let cli_args_os = raw_args_os.get(1..).unwrap_or_default();
    let Some(cli_args) = decode_utf8_args(cli_args_os) else {
        return fail_non_utf8_args(wrapper_tool.as_deref(), cli_args_os);
    };

    // Initialise debug flag from SKIM_DEBUG env var once, before any threads
    // are spawned. After this call, is_debug_enabled() is a pure atomic load.
    debug::init_debug_from_env();

    // security-5: anchor the pre-routing flag scan to skim's own flag positions.
    //
    // The old `std::env::args().any(|a| a == "--passthrough")` matched the token
    // anywhere in argv, including inside a tool's data arguments:
    //   `skim grep -e --passthrough file`
    // would enable passthrough AND strip_skim_flags would drop the token, so
    // grep received `["-e", "file"]` — the pattern arg was corrupted.
    //
    // Two cuts, in order.  First: stop at POSIX `--` (same logic as
    // `cmd::rewrite::args_before_separator`, inlined here because the `rewrite`
    // module is private).  Second: the per-surface zone rule.
    //
    // F11: the second cut used to be `take_while(|a| a.starts_with('-'))` on
    // both surfaces, and on a skim-typed command line that is not a positional
    // test at all — it could not tell a subcommand (must stop) from a file (must
    // not) from the separate-token value of a preceding flag (not a positional
    // in the first place).  So `skim f.ts --passthrough` and
    // `skim --mode structure --passthrough f.ts` both dropped the flag, silently,
    // exit 0.  `skim_flag_zone` keys on `resolve_invocation`'s own classification
    // instead, which is what preserves security-5.
    //
    // The rule is surface-scoped because the two surfaces ask different
    // questions: on a skim-typed line the args before a wrapped tool's name are
    // skim's, while under a `~/.skim/bin/<tool>` symlink every arg is the tool's
    // and the zone is empty.  See `wrapper_flag_zone` for the measured shapes
    // that keep them apart.
    let sep_pos = cli_args
        .iter()
        .position(|a| a == "--")
        .unwrap_or(cli_args.len());
    let pre_sep = &cli_args[..sep_pos];
    // Borrow the slice for each flag check without allocation.
    let flag_zone = if wrapper_tool.is_some() {
        wrapper_flag_zone(pre_sep)
    } else {
        skim_flag_zone(pre_sep)
    };

    // Extract --debug before routing so it applies to the whole run, not just
    // the file-operation path.  Scope is the flag zone, so `skim --debug stats`
    // is honoured while `skim stats --debug` is the `stats` subcommand's own
    // flag — measured, and deliberate: see `skim_flag_zone`.
    if flag_zone.iter().any(|a| a.as_str() == "--debug") {
        debug::force_enable_debug();
    }

    // C2: latch --passthrough into an atomic BEFORE THREADS_SPAWNED so that
    // analytics background threads always observe the correct value.
    // Mirrors the --debug pre-parse pattern above.
    //
    // ORDERING INVARIANT: this store happens before THREADS_SPAWNED.store(true)
    // below. strip_skim_wrappers_from_path() asserts THREADS_SPAWNED is still
    // false at the top of main(), so any future reordering that moves code
    // below THREADS_SPAWNED will be caught by that assertion.
    if flag_zone.iter().any(|a| a.as_str() == "--passthrough") {
        cmd::set_passthrough_flag();
    }

    // B4: hidden early-exit used by `skim doctor` to identify each binary on $PATH.
    //
    // Must fire before analytics setup and thread spawning — it exits immediately.
    // Hidden from `--help` output (not a clap flag); handled here, before clap parsing.
    // Old skim binaries without this flag return non-zero; doctor treats that as "unknown".
    if flag_zone.iter().any(|a| a == "--commit") {
        println!("{}", option_env!("SKIM_GIT_COMMIT").unwrap_or("unknown"));
        return ExitCode::SUCCESS;
    }

    // B5a: emit a structured startup line when debug is active.
    //
    // MUST be suppressed in hook mode: Claude Code treats any stderr output on
    // exit 0 as an error (GRANITE #361). When `--hook` is present in argv we
    // route the startup line to hook.log instead. The `SKIM_DEBUG=1` env var
    // is a per-session global that could otherwise pollute every hook call.
    //
    // Zero-cost when off: `debug::is_debug_enabled()` is a single atomic load.
    // `current_exe()` and `id()` are never evaluated when debug is disabled —
    // they are inside the `if` branch, not eagerly computed before it.
    if debug::is_debug_enabled() {
        let in_hook_mode = cli_args.iter().any(|a| a == "--hook");
        let pid = std::process::id();
        let exe = std::env::current_exe()
            .ok()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(unknown)".to_string());
        let msg = format!("[skim] {VERSION} exe={exe} pid={pid}");
        if in_hook_mode {
            // Route to hook.log — never stderr in hook mode (GRANITE #361).
            cmd::hook_log::log_hook_warning(&msg);
        } else {
            let _ = cmd::execution::write_line_to_stderr(&msg);
        }
    }

    // Read analytics config from env + CLI flag once at the system boundary.
    // Thread the struct down to all callers — no per-call env reads.
    let cli_disable_analytics = cli_args.iter().any(|a| a == "--disable-analytics");
    // Resolution priority (skew-proof, #1.1):
    //   1. Sidecar (out-of-band, written by the hook) — preferred path.
    //      Resolves via ancestry walk so even a child two levels deep finds it.
    //   2. SKIM_SESSION_ID env var — wrapper surface attribution (profile export).
    //   3. --session-id=VALUE flag — forward-compat fallback only.
    //      Honoured so an OLD hook that still injects the flag is not lost, but
    //      it is never the primary path. Flag injection was removed from the
    //      hook (#1.1 / fix/rewrite-compression-batch) to prevent version-skew
    //      hard-failures ("unexpected argument --session-id" on older binaries).
    let session_id = {
        let dir = cmd::resolve_cache_dir();
        dir.as_deref()
            .and_then(cmd::session_sidecar::read_session_id)
    }
    .or_else(|| {
        std::env::var("SKIM_SESSION_ID")
            .ok()
            .filter(|s| analytics::is_safe_session_id(s))
    })
    .or_else(|| parse_session_id(&cli_args));
    let analytics = analytics::AnalyticsConfig::from_process(cli_disable_analytics, session_id);

    // Mark the thread-spawn boundary.  Any code below this line may spawn
    // threads; any code above may not.  strip_skim_wrappers_from_path()
    // asserts this flag is still false, so future reorderings are caught.
    THREADS_SPAWNED.store(true, std::sync::atomic::Ordering::SeqCst);

    // argv[0] dispatch: when invoked as ~/.skim/bin/git, bypass normal clap
    // parsing and route directly to the appropriate handler. PATH stripping
    // above ensures the handler won't find the symlink again (no recursion).
    let result: anyhow::Result<ExitCode> = if let Some(name) = wrapper_tool {
        let args = cli_args;
        // D2b (#370): when stdout is going somewhere that needs an exact
        // capture, the shell has already wired fd 1 up before exec-ing us. Run
        // the real tool with inherited stdio so its raw bytes reach that
        // destination unmodified (#317).
        //
        // Two inputs, one per observable: `stdout_should_serve_raw` is
        // ground truth about fd 1 (files, non-terminal char devices, sockets);
        // `force_raw_requested` carries the rewrite surface's verdict about the
        // one thing fd 1 cannot reveal — the far end of a pipe (`| tee f`,
        // `$(…)`) — for THIS tool. TTYs and plain `| cat` match neither and
        // still compress.
        //
        // Guard is scoped to this wrapper-dispatch branch only. The Subcommand
        // and FileOperation branches below are intentionally NOT guarded:
        // `skim file.ts > out.txt` and `skim grep … > out.txt` are explicit skim
        // invocations where the user wants skim's output saved — hoisting this
        // guard above wrapper dispatch would break that workflow. See the
        // case-8 rationale on `stdout_redirected_to_file` in cmd/rewrite/compound.rs.
        if stdout_should_serve_raw() || force_raw_requested(&name) {
            if cmd::redaction_is_mandatory(&name) {
                // ADR-011 class 1: raw bytes were requested for a tool whose
                // handler enforces credential redaction.  Serving the raw tool
                // output here would expose secrets (`GITHUB_TOKEN`, etc.) that
                // the compressed view would have redacted to `***` — a
                // *different-bytes* path in ADR-011 terms.  Unconditional
                // marker: block the raw serve and fall through to the handler.
                // (PF-012 / security-1)
                // `env PROGRAM` prints the program's own output, which the
                // handler does not change, so nothing is blocked there.
                if cmd::env_program_start(&name, &args).is_none() {
                    eprintln!(
                        "[skim] {name}: raw output blocked — redaction is mandatory; \
                         routing through handler to protect secrets"
                    );
                }
                cmd::dispatch_for_wrapper(&name, &args, &analytics)
            } else {
                // ADR-011 class 2: choosing raw loses nothing (no redaction
                // control applies to this tool), so this is a debug-gated
                // banner, never an unconditional marker.
                crate::debug_log!(
                    "[skim] wrapper: stdout needs exact bytes; serving raw for '{name}'"
                );
                Ok(cmd::run_inherited_passthrough(&name, &args))
            }
        } else {
            // D3/D4/D5 gates live inside dispatch_for_wrapper → dispatch_inner
            // so `grep --help`, `git --help`, etc. forward to the real tool.
            cmd::dispatch_for_wrapper(&name, &args, &analytics)
        }
    } else {
        match resolve_invocation(&cli_args) {
            Ok(Invocation::FileOperation) => {
                run_file_operation(&analytics).map(|()| ExitCode::SUCCESS)
            }
            Ok(Invocation::Subcommand { name, args }) => {
                cmd::dispatch_explicit(&name, &args, &analytics)
            }
            Err(e) => Err(e),
        }
    };

    let exit_code = match (result, runner::chain_refusal()) {
        // A skim process that this one started refused to start, so the chain of
        // starts is refused.  Every later start of this process failed at once.
        // Whatever the handler made of those failures, print the one refusal
        // line and exit 126.
        (_, Some(line)) => {
            eprintln!("{line}");
            ExitCode::from(RESTART_REFUSED_EXIT)
        }
        (Ok(code), None) => code,
        // A closed downstream pipe (`skim … | head -20`) is a normal
        // end-of-consumption event, not a failure.  Three sinks in
        // `cmd/execution.rs` return `StdoutStatus::PipeClosed` directly; this
        // boundary catches every *other* buffered write site so no
        // `Error: Broken pipe (os error 32)` can reach a user and, critically,
        // so the process never exits `1` — for grep/rg/diff exit 1 means "no
        // matches found", which would be a false negative.
        //
        // ADR-011 classification: nothing is lost here (the reader chose to stop
        // reading), so any diagnostic is a class-(2) no-loss raw-fallback
        // banner and is debug-gated.  It is emphatically NOT an elision marker:
        // no `output::elision_marker`, no unconditional stderr line.  Raw grep
        // is silent in this exact situation, so an unconditional notice would
        // itself be a divergence from raw.
        (Err(e), None) if cmd::execution::is_broken_pipe_chain(&e) => {
            crate::debug_log!(
                "[skim] downstream pipe closed; exiting {}.",
                cmd::execution::pipe_closed_code()
            );
            cmd::execution::pipe_closed_exit()
        }
        // A refused `--symbol` read carries its own exit code and prints as
        // `skim: <message>`, without the `Error:` prefix.
        (Err(e), None) if e.is::<symbol::SymbolError>() => {
            eprintln!("skim: {e}");
            ExitCode::from(
                e.downcast_ref::<symbol::SymbolError>()
                    .map_or(1, symbol::SymbolError::exit_code),
            )
        }
        (Err(e), None) => {
            eprintln!("Error: {e:#}");
            // Map known SkimError variants to documented exit codes:
            //   exit 2 — parse error (grammar/syntax failure)
            //   exit 3 — unsupported language / detection failure
            //   exit 1 — all other errors (I/O, config, etc.)
            if let Some(skim_err) = e.downcast_ref::<rskim_core::SkimError>() {
                match skim_err {
                    rskim_core::SkimError::ParseError(_) => ExitCode::from(2),
                    rskim_core::SkimError::UnsupportedLanguage(_) => ExitCode::from(3),
                    _ => ExitCode::FAILURE,
                }
            } else {
                ExitCode::FAILURE
            }
        }
    };

    // Join all pending analytics background threads before the process exits.
    // This ensures DB writes complete even for fast/short-lived commands.
    analytics::flush_pending();

    exit_code
}

/// A transformed read is default only if the user did not select a view or limit.
/// `mode_given` comes from clap's value source, not from the mode value.
fn default_read(args: &Args, mode_given: bool) -> bool {
    !mode_given
        && args.max_lines.is_none()
        && args.last_lines.is_none()
        && args.tokens.is_none()
        && args.symbol.is_none()
}

/// Set the per-input character budget for default single-file and stdin reads.
/// A default batch has a separate character budget for the whole run.
fn file_process_options(args: &Args, mode_given: bool, batch: bool) -> process::ProcessOptions {
    process::ProcessOptions {
        mode: Mode::from(args.mode),
        explicit_lang: args.language.map(Language::from),
        use_cache: !args.no_cache,
        show_stats: args.show_stats,
        trunc: cascade::TruncationOptions {
            max_lines: args.max_lines,
            last_lines: args.last_lines,
            token_budget: args.tokens,
            char_budget: (!batch && default_read(args, mode_given))
                .then_some(output::MAX_STDOUT_CHARS),
        },
        line_numbers: args.line_numbers,
        batch,
    }
}

/// File/directory/glob/stdin processing pipeline.
///
/// Parses CLI args via clap, validates constraints, then routes to
/// the appropriate processor based on argument count:
/// - 0 args → usage error
/// - 1 arg  → `process_single_arg` (stdin, directory, glob, or single file)
/// - N args → explicit multi-file list (no stdin mixing allowed)
fn run_file_operation(analytics: &analytics::AnalyticsConfig) -> anyhow::Result<()> {
    // The same parse `Args::parse()` does, but the matches stay in hand: only
    // they tell a typed `--mode` from the default.
    let mut command = <Args as clap::CommandFactory>::command();
    let matches = command.get_matches_mut();
    let args = match <Args as clap::FromArgMatches>::from_arg_matches(&matches) {
        Ok(args) => args,
        Err(error) => error.format(&mut command).exit(),
    };
    let mode_given = matches.value_source("mode") == Some(clap::parser::ValueSource::CommandLine);
    validate_args(&args)?;

    if args.clear_cache {
        cache::clear_cache()?;
        cmd::clear_legacy_search_data();
        println!("Cache cleared successfully");
        return Ok(());
    }

    if args.files.is_empty() {
        anyhow::bail!(
            "FILE argument is required\n\
             Usage: skim <FILE|DIR|GLOB> [--mode structure|signatures|types|full|minimal|pseudo]\n\
             Use 'skim --help' for more information."
        );
    }
    validate_symbol_args(&args, mode_given)?;

    let process_options = file_process_options(&args, mode_given, false);

    let multi_options = multi::MultiFileOptions {
        process: file_process_options(&args, mode_given, true),
        char_run: default_read(&args, mode_given),
        no_header: args.no_header,
        jobs: args.jobs,
        no_ignore: args.no_ignore,
        analytics_enabled: analytics.enabled,
        session_id: analytics.session_id.clone(),
    };

    if args.files.len() == 1 {
        return process_single_arg(
            &args.files[0],
            &args,
            analytics,
            process_options,
            multi_options,
        );
    }

    // === Multiple arguments: `skim file1.ts file2.ts` ===
    //
    // Stdin (`-`) cannot be mixed with other files: the single stdin stream
    // cannot be read once per file argument.
    if args.files.iter().any(|f| f == "-") {
        anyhow::bail!(
            "stdin ('-') cannot be combined with other file arguments\n\
             Use 'skim -' alone to read from stdin, or specify file paths directly."
        );
    }

    if cmd::is_passthrough_mode() {
        return multi::passthrough_explicit_files(&args.files, args.no_ignore);
    }

    // Expand each argument: glob pattern → expand, directory → collect,
    // plain file → add directly.  All results are gathered into a single Vec
    // and processed together via process_files.
    multi::process_explicit_files(&args.files, multi_options)
}

/// Dispatch a single argument to the appropriate processor.
///
/// Handles four cases in priority order:
/// 1. `-`       → read from stdin
/// 2. directory → recursive directory walk
/// 3. glob      → glob pattern expansion
/// 4. file path → single file processing
#[allow(clippy::disallowed_methods)] // Top-level arg dispatcher; delegates to write_result_and_stats and process_files which hold the locks
fn process_single_arg(
    file: &str,
    args: &Args,
    analytics: &analytics::AnalyticsConfig,
    process_options: process::ProcessOptions,
    multi_options: multi::MultiFileOptions,
) -> anyhow::Result<()> {
    // B1 / ADR-011: structural passthrough gate for the read path.
    //
    // When SKIM_PASSTHROUGH=1, emit raw bytes without any transformation.
    // Covers all four dispatch shapes that `process_single_arg` handles:
    // stdin (`-`), directory, glob, and single file.
    //
    // architecture-1: write failures use bare `?` so the `io::Error` stays as
    // the chain head and `is_broken_pipe_chain` at the top-level boundary can
    // detect `EPIPE` and exit 141 rather than 1.  Wrapping with `anyhow::anyhow!`
    // produces a `Message` error with no source, which `chain()` cannot walk.
    //
    // Directories, globs and explicit lists share the raw multi-file writer.
    // All three use the transform collectors and the same no_ignore value.
    if cmd::is_passthrough_mode() {
        if file == "-" {
            let mut out = std::io::stdout().lock();
            cmd::copy_stdin_raw(std::io::stdin().lock(), &mut out)?;
            return Ok(());
        }
        let path = std::path::Path::new(file);
        if path.is_dir() {
            return multi::passthrough_paths(&multi::collect_passthrough_paths_dir(
                path,
                args.no_ignore,
            ));
        }
        if multi::is_glob_arg(file) {
            return multi::passthrough_paths(&multi::collect_passthrough_paths_glob(
                file,
                args.no_ignore,
            )?);
        }
        // Stream one file without a size limit or UTF-8 check.
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        return match cmd::copy_file_raw(path, &mut out) {
            Ok(()) => Ok(()),
            Err(cmd::FileCopyError::Input(error)) => {
                anyhow::bail!("passthrough read {}: {error}", path.display())
            }
            Err(cmd::FileCopyError::Output(error)) => Err(error)?,
        };
    }

    if let Some(name) = args.symbol.as_deref() {
        return run_symbol_read(file, name, process_options, args.show_stats);
    }

    // Capture cwd on the main thread before any background threads are spawned.
    // (std::env::current_dir is not safe to call from background threads in general.)
    let cwd = std::env::current_dir()
        .unwrap_or_default()
        .display()
        .to_string();
    // `Mode::name` is the canonical lowercase spelling (one match arm per
    // variant in rskim-core). The marker `write_result_and_stats` prints, the
    // cost `record_file_analytics` charges, the analytics `mode` column, and
    // the guard charge inside `process::view_notice_absolute` all read it, so
    // none of them can spell a mode differently from the others.
    let mode_str = process_options.mode.name();

    if file == "-" {
        let result = process::process_stdin(process_options, args.filename.as_deref())?;
        process::write_result_and_stats(&result, args.show_stats, mode_str)?;
        record_file_analytics(
            analytics.enabled,
            result,
            "skim -",
            process_options,
            analytics.session_id.as_deref(),
            cwd,
            None, // stdin: no path to re-read
        );
        return Ok(());
    }

    let path = PathBuf::from(file);

    if path.is_dir() {
        return multi::process_directory(&path, multi_options);
    }

    if multi::is_glob_arg(file) {
        return multi::process_glob(file, multi_options);
    }

    let result = process::process_file(&path, process_options)?;
    process::write_result_and_stats(&result, args.show_stats, mode_str)?;
    let cmd = format!("skim {file}");
    record_file_analytics(
        analytics.enabled,
        result,
        &cmd,
        process_options,
        analytics.session_id.as_deref(),
        cwd,
        Some(path), // file: re-read from disk in background
    );
    Ok(())
}

/// `skim FILE --symbol NAME`: print one declaration of one file.
///
/// A directory or a glob cannot be the one file a symbol read needs, so both
/// are usage errors (exit 2). A path that names an existing file is that file
/// even when its name holds a glob character, as `pages/[id].tsx` does. Stdin
/// and several files are refused earlier, in [`validate_symbol_args`]. The
/// read records no analytics row: the row would count the selection as a
/// token saving.
fn run_symbol_read(
    file: &str,
    name: &str,
    options: process::ProcessOptions,
    show_stats: bool,
) -> anyhow::Result<()> {
    let path = PathBuf::from(file);
    let not_a_file = if path.is_dir() {
        Some("a directory")
    } else if multi::is_glob_arg(file) {
        Some("a glob")
    } else {
        None
    };
    if let Some(kind) = not_a_file {
        return Err(symbol::SymbolError::Usage(format!(
            "--symbol needs exactly one file path, not {kind}: {file:?}"
        ))
        .into());
    }

    let read = process::process_symbol_file(&path, name, options)?;
    process::write_symbol_result(&read, show_stats)
}

/// Build the charged notice from the same result fields as the emitter.
fn file_analytics_notice(
    result: &process::ProcessResult,
    mode_str: &str,
) -> Option<output::EmittedNotice> {
    process::single_file_notice(
        result.notice_mode(mode_str),
        result.view_differs,
        result.bound,
    )
}

/// Record token analytics for file operations (single file or stdin).
///
/// Takes `result` by value so `output` and `stdin_raw` can be moved into the
/// background thread without cloning.
///
/// `file_path` is `Some` for single-file ops (re-read on background thread) and
/// `None` for stdin (buffer already captured in `result.stdin_raw`).
///
/// # Delivered cost
///
/// The disclosure charged here is rebuilt by `process::single_file_notice` —
/// the same constructor `write_result_and_stats` just used to PRINT it, from
/// the same mode spelling, `view_differs` and bound outcome, so the recorded cost is
/// the emitted cost by construction. It is not re-derived from a per-mode table
/// or re-estimated from the mode name; those agree until the marker text
/// changes and then disagree silently.
///
/// Both call sites pair `write_result_and_stats` with this function on adjacent
/// lines (stdin at the `-` branch, files just below it), which is what makes
/// "the notice that was emitted" and "the notice that was charged" the same
/// event rather than two events that usually coincide.
fn record_file_analytics(
    enabled: bool,
    result: process::ProcessResult,
    cmd: &str,
    options: process::ProcessOptions,
    session_id: Option<&str>,
    cwd: String,
    file_path: Option<PathBuf>,
) {
    let mode_str = options.mode.name();
    let notice = file_analytics_notice(&result, mode_str);
    let served = result.served;
    let Some(counts) = analytics::FileCounts::for_read(
        (result.original_tokens, result.transformed_tokens),
        process::raw_window(options.mode, options.trunc),
        result.output,
        || match file_path {
            Some(path) => Some(analytics::RawSource::Reread(path)),
            None => result.stdin_raw.map(analytics::RawSource::Inline),
        },
    ) else {
        return;
    };

    let language = result.language.map(|l| l.as_str().to_string());
    let parse_tier = result.parse_tier.map(str::to_string);

    analytics::record_file_ops(
        enabled,
        vec![analytics::FileOpRow {
            counts,
            original_cmd: cmd.to_string(),
            language,
            parse_tier,
            notice,
            // Single-file: the marker is per-file, so `notice: None` here is a
            // measured zero rather than the batch regime's "not measured".
            notice_measured: true,
            served,
        }],
        analytics::FileOpCommon {
            mode: Some(mode_str.to_owned()),
            project_path: cwd,
            session_id: session_id.map(str::to_string),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // stdout_should_serve_raw_impl — compress iff terminal or FIFO
    //
    // Every case below is driven by a REAL fd of the relevant type (a real
    // /dev/null, a real socketpair, a real mkfifo), not by synthetic metadata:
    // the whole defect this gate had was believing a file-type bit answered a
    // question only isatty() can answer, so the tests must exercise the real
    // types the kernel reports.
    // ========================================================================

    /// Regular file → serve raw (the `> out.txt` case).
    #[cfg(unix)]
    #[test]
    fn test_stdout_should_serve_raw_true_for_regular_file() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        assert!(
            stdout_should_serve_raw_impl(tmp.as_file().metadata(), false),
            "regular file must serve raw"
        );
    }

    /// Error result → compress (defensive default; nothing to corrupt).
    #[cfg(unix)]
    #[test]
    fn test_stdout_should_serve_raw_false_for_err() {
        let meta: std::io::Result<std::fs::Metadata> =
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert!(
            !stdout_should_serve_raw_impl(meta, false),
            "Err metadata must fall through to compress (defensive)"
        );
    }

    /// Directory → serve raw (not a terminal, not a FIFO).
    #[cfg(unix)]
    #[test]
    fn test_stdout_should_serve_raw_true_for_directory() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(
            stdout_should_serve_raw_impl(std::fs::metadata(tmp.path()), false),
            "directory metadata (not terminal, not FIFO) must serve raw"
        );
    }

    /// A terminal compresses — that is the whole point of skim.
    ///
    /// Driven through the `is_tty` parameter rather than a real pty because
    /// `is_tty` is exactly what `isatty(1)` produces at the call site.
    #[cfg(unix)]
    #[test]
    fn test_stdout_should_serve_raw_false_for_terminal() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        assert!(
            !stdout_should_serve_raw_impl(tmp.as_file().metadata(), true),
            "a terminal must compress regardless of the underlying file type"
        );
    }

    /// **The char-device bug.** `/dev/null` is a character device but NOT a
    /// terminal. The old gate used `is_char_device()` as an `isatty()` proxy and
    /// therefore compressed into `/dev/null`, `/dev/zero` and `/dev/random`
    /// alike. A real `/dev/null` fd, with `is_tty` false as `isatty(1)` would
    /// report it, must serve raw.
    #[cfg(unix)]
    #[test]
    fn test_stdout_should_serve_raw_true_for_non_terminal_char_device() {
        use std::os::unix::fs::FileTypeExt;
        let devnull = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/null")
            .expect("/dev/null must be openable");
        let meta = devnull.metadata().expect("metadata on /dev/null");
        // Guard the premise: if this is not a char device the test proves nothing.
        assert!(
            meta.file_type().is_char_device(),
            "/dev/null must be a character device for this test to be meaningful"
        );
        assert!(
            stdout_should_serve_raw_impl(devnull.metadata(), false),
            "/dev/null is a char device but not a terminal — must serve raw, \
             not be mistaken for a TTY"
        );
    }

    /// A FIFO compresses by default: `fstat` cannot see the far end, and
    /// `| cat` is the common shape. The byte-exact pipe shapes are resolved by
    /// `force_raw_requested`, not here.
    #[cfg(unix)]
    #[test]
    fn test_stdout_should_serve_raw_false_for_fifo() {
        use std::os::unix::fs::FileTypeExt;
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("p");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: mkfifo takes a NUL-terminated path and a mode; both are valid.
        assert_eq!(
            unsafe { libc::mkfifo(c.as_ptr(), 0o600) },
            0,
            "mkfifo failed"
        );
        let meta = std::fs::metadata(&fifo).expect("metadata on fifo");
        assert!(meta.file_type().is_fifo(), "premise: path must be a FIFO");
        assert!(
            !stdout_should_serve_raw_impl(std::fs::metadata(&fifo), false),
            "a FIFO must compress by default — `| cat` must not regress"
        );
    }

    /// An AF_UNIX socket is neither a terminal nor a FIFO → serve raw.
    #[cfg(unix)]
    #[test]
    fn test_stdout_should_serve_raw_true_for_socket() {
        use std::os::unix::io::FromRawFd;
        let mut fds = [0i32; 2];
        // SAFETY: socketpair fills a 2-element array of fds; the buffer is sized
        // correctly and the domain/type constants are valid.
        let rc = unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) };
        assert_eq!(rc, 0, "socketpair failed");
        // SAFETY: fds[0] is a fresh, owned fd from socketpair; File takes ownership.
        let sock = unsafe { std::fs::File::from_raw_fd(fds[0]) };
        // SAFETY: same for the peer end; dropped at end of scope.
        let _peer = unsafe { std::fs::File::from_raw_fd(fds[1]) };
        assert!(
            stdout_should_serve_raw_impl(sock.metadata(), false),
            "an AF_UNIX socket is neither a terminal nor a FIFO — must serve raw"
        );
    }

    // ========================================================================
    // validate_bounded_arg unit tests (B3)
    // ========================================================================

    #[test]
    fn test_validate_bounded_arg_none_passes() {
        let result = validate_bounded_arg(None, "--test", 128, None, "reason");
        assert!(result.is_ok());
    }

    #[test]
    fn test_validate_bounded_arg_valid_value_passes() {
        let result = validate_bounded_arg(Some(4), "--test", 128, None, "reason");
        assert!(result.is_ok());
    }

    #[test]
    fn test_validate_bounded_arg_at_max_passes() {
        let result = validate_bounded_arg(Some(128), "--test", 128, None, "reason");
        assert!(result.is_ok());
    }

    #[test]
    fn test_validate_bounded_arg_zero_without_hint() {
        let result = validate_bounded_arg(Some(0), "--jobs", 128, None, "reason");
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("--jobs must be at least 1"), "got: {msg}");
        // Should NOT contain a hint line
        assert_eq!(msg.lines().count(), 1, "expected single line, got: {msg}");
    }

    #[test]
    fn test_validate_bounded_arg_zero_with_hint() {
        let result = validate_bounded_arg(
            Some(0),
            "--max-lines",
            1_000_000,
            Some("Use --max-lines 1 to get a single line of output."),
            "reason",
        );
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("--max-lines must be at least 1"), "got: {msg}");
        assert!(
            msg.contains("Use --max-lines 1"),
            "expected hint in message, got: {msg}"
        );
    }

    #[test]
    fn test_validate_bounded_arg_over_max() {
        let result = validate_bounded_arg(Some(200), "--jobs", 128, None, "Too many threads.");
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("200"), "expected value in message, got: {msg}");
        assert!(
            msg.contains("maximum: 128"),
            "expected max in message, got: {msg}"
        );
        assert!(
            msg.contains("Too many threads."),
            "expected reason in message, got: {msg}"
        );
    }

    // ========================================================================
    // is_flag_with_value sync tests (batch-A flag-sync)
    // ========================================================================

    /// Exhaustive list of flags that consume the next token as a value.
    /// Derived from `Args` struct fields that are NOT bool, plus subcommand
    /// flags (--since, --session, --agent) registered in `is_flag_with_value`.
    ///
    /// UPDATE THIS LIST if you add/remove a value-consuming flag.
    const VALUE_FLAGS: &[&str] = &[
        "--mode",
        "-m",
        "--language",
        "-l",
        "--lang", // alias for --language
        "--filename",
        "--jobs",
        "-j",
        "--max-lines",
        "--last-lines",
        "--symbol",
        "--tokens",
        "--since",
        "--session",
        "--agent",
        "--format",
        "--session-id",
    ];

    /// Ensure every value-consuming flag (non-boolean, non-positional) in `Args`
    /// is registered in `is_flag_with_value()`.
    ///
    /// If you add a new flag with a value to `Args`, this test will remind you
    /// to register it in `is_flag_with_value()`.
    #[test]
    fn test_is_flag_with_value_covers_all_value_flags() {
        for flag in VALUE_FLAGS {
            assert!(
                is_flag_with_value(flag),
                "Value-consuming flag {flag} is NOT registered in is_flag_with_value(). \
                 Add it to prevent subcommand mis-routing."
            );
        }
    }

    // ========================================================================
    // validate_symbol_args — option mixes that cannot mean `--symbol NAME`
    // ========================================================================

    fn symbol_args(argv: &[&str]) -> Args {
        Args::try_parse_from(std::iter::once("skim").chain(argv.iter().copied())).unwrap()
    }

    #[test]
    fn view_selection_controls_default_read_and_single_input_char_budget() {
        use clap::{CommandFactory, FromArgMatches, parser::ValueSource};
        let cases: &[(&[&str], Option<usize>)] = &[
            (&["a.rs"], Some(output::MAX_STDOUT_CHARS)),
            (
                &["-", "-n", "--language", "rust"],
                Some(output::MAX_STDOUT_CHARS),
            ),
            (&["a.rs", "--show-stats"], Some(output::MAX_STDOUT_CHARS)),
            (&["a.rs", "--no-header"], Some(output::MAX_STDOUT_CHARS)),
            (&["a.rs", "--mode", "structure"], None),
            (&["a.rs", "--mode=full"], None),
            (&["a.rs", "--max-lines", "10"], None),
            (&["a.rs", "--last-lines", "10"], None),
            (&["a.rs", "--tokens", "10"], None),
            (&["a.rs", "--symbol", "a"], None),
        ];
        for (argv, expected) in cases {
            let matches = Args::command()
                .try_get_matches_from(std::iter::once("skim").chain(argv.iter().copied()))
                .unwrap();
            let args = Args::from_arg_matches(&matches).unwrap();
            let mode_given = matches.value_source("mode") == Some(ValueSource::CommandLine);
            assert_eq!(
                default_read(&args, mode_given),
                expected.is_some(),
                "{argv:?}"
            );
            let single = file_process_options(&args, mode_given, false);
            assert_eq!(single.trunc.char_budget, *expected, "{argv:?}");
            let multi = file_process_options(&args, mode_given, true);
            assert_eq!(multi.trunc.char_budget, None, "batch {argv:?}");
            assert!(multi.batch);
        }
    }

    #[test]
    fn validate_symbol_args_refuses_each_unusable_mix_with_exit_2() {
        let refused: &[(&[&str], bool)] = &[
            (&["a.rs", "--symbol", ""], false),
            (&["-", "--symbol", "x"], false),
            (&["a.rs", "b.rs", "--symbol", "x"], false),
            (&["a.rs", "--symbol", "x", "--tokens", "10"], false),
            (&["a.rs", "--symbol", "x", "--mode", "structure"], true),
            (&["a.rs", "--symbol", "x", "--mode", "pseudo"], true),
        ];
        for (argv, mode_given) in refused {
            let error = validate_symbol_args(&symbol_args(argv), *mode_given)
                .expect_err(&format!("{argv:?} must be refused"));
            let exit = error
                .downcast_ref::<symbol::SymbolError>()
                .map(symbol::SymbolError::exit_code);
            assert_eq!(exit, Some(2), "{argv:?}: {error}");
        }
    }

    #[test]
    fn validate_symbol_args_lets_a_plain_symbol_read_through() {
        // The default mode is `structure`; only a typed --mode can conflict.
        let accepted: &[(&[&str], bool)] = &[
            (&["a.rs", "--symbol", "x"], false),
            (&["a.rs", "--symbol", "x", "--mode", "full"], true),
            (&["a.rs", "--symbol", "x", "--max-lines", "5", "-n"], false),
            (&["a.rs", "b.rs"], false),
            (&["a.rs", "--tokens", "10"], false),
        ];
        for (argv, mode_given) in accepted {
            assert!(
                validate_symbol_args(&symbol_args(argv), *mode_given).is_ok(),
                "{argv:?}"
            );
        }
    }

    /// Ensure boolean flags are NOT registered as value-consuming.
    #[test]
    fn test_is_flag_with_value_rejects_boolean_flags() {
        let boolean_flags: &[&str] = &[
            "--no-header",
            "--no-ignore",
            "--no-cache",
            "--clear-cache",
            "--show-stats",
            "--disable-analytics",
            "--debug",
        ];

        for flag in boolean_flags {
            assert!(
                !is_flag_with_value(flag),
                "Boolean flag {flag} is incorrectly registered as value-consuming \
                 in is_flag_with_value(). Remove it."
            );
        }
    }

    /// Behavioral test: a flag's value that matches a subcommand name must be
    /// consumed as the flag's value, not treated as a subcommand.
    ///
    /// Example: `skim --mode test file.ts` should parse `test` as the value
    /// for `--mode`, not route to the `test` subcommand.
    #[test]
    fn test_flag_value_matching_subcommand_is_consumed() {
        // Verify "cargo" is actually a known subcommand (precondition)
        assert!(
            cmd::is_known_subcommand("cargo"),
            "precondition: 'cargo' must be a known subcommand for this test"
        );

        // All value-consuming flags should consume "cargo" as their value,
        // so resolve_invocation should never route to Subcommand when the
        // flag is followed by a subcommand name as its value.
        //
        // We can't call resolve_invocation() directly (it reads env args),
        // so we test the building blocks: is_flag_with_value must return
        // true for every flag that takes a value, ensuring the pre-parser
        // skips past the value token.
        for flag in VALUE_FLAGS {
            assert!(
                is_flag_with_value(flag),
                "If {flag} does not consume its value, `skim {flag} cargo` would \
                 incorrectly route to the 'cargo' subcommand."
            );
        }
    }

    // ========================================================================
    // F11: first_positional / is_subcommand_token / skim_flag_zone
    //
    // The zone bounds which argv positions skim reads its OWN flags from.
    // Before F11 it was `take_while(|a| a.starts_with('-'))`, which is not a
    // positional test: it stopped at the separate-token VALUE of a preceding
    // flag, and it could not tell a subcommand (must stop — security-5) from a
    // file (must not).  Measured against the 2.11.0 baseline: both
    // `skim f.ts --passthrough` and `skim --mode structure --passthrough f.ts`
    // served the compressed 739-byte view instead of the 1151-byte raw file,
    // exit 0, no diagnostic.
    //
    // Assertions below are on the observable both consumers compute — "is this
    // flag inside the zone `main()` scans" — not on the scan's internals.
    // ========================================================================

    /// Mirror of `main()`'s two cuts over an argv with `argv[0]` already
    /// dropped: truncate at POSIX `--`, then take the skim-flag zone.  This is
    /// byte-for-byte the slice `main()` hands to the `--debug` and
    /// `--passthrough` scans.
    fn zone(args: &[&str]) -> Vec<String> {
        let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let sep = owned.iter().position(|a| a == "--").unwrap_or(owned.len());
        skim_flag_zone(&owned[..sep]).to_vec()
    }

    /// Does `main()` honour `flag` for this argv?
    fn honours(args: &[&str], flag: &str) -> bool {
        zone(args).iter().any(|a| a.as_str() == flag)
    }

    fn owned(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| (*s).to_string()).collect()
    }

    /// An all-flags argv has no positional at all.
    #[test]
    fn test_first_positional_none_when_all_flags() {
        assert_eq!(
            first_positional(&owned(&["--debug", "--passthrough"])),
            None
        );
        assert_eq!(first_positional(&owned(&[])), None);
    }

    /// The first token being a positional is index 0 (the `skim grep …` shape).
    #[test]
    fn test_first_positional_at_index_zero() {
        assert_eq!(first_positional(&owned(&["grep", "-e", "pat"])), Some(0));
    }

    /// F11 core: the separate-token value of a value-taking flag is NOT a
    /// positional.  `structure` belongs to `--mode`; the positional is `f.ts`.
    #[test]
    fn test_first_positional_skips_separate_token_flag_value() {
        assert_eq!(
            first_positional(&owned(&["--mode", "structure", "--passthrough", "f.ts"])),
            Some(3),
            "`structure` is --mode's value, not a positional"
        );
    }

    /// The `--flag=value` form carries its value in one token — skip one, not two.
    #[test]
    fn test_first_positional_equals_form_skips_one_token() {
        assert_eq!(
            first_positional(&owned(&["--mode=structure", "f.ts"])),
            Some(1)
        );
    }

    /// A value-taking flag with its value missing must not index past the end.
    #[test]
    fn test_first_positional_tolerates_truncated_value_flag() {
        assert_eq!(first_positional(&owned(&["--mode"])), None);
        assert_eq!(first_positional(&owned(&["-j"])), None);
    }

    /// `--` ends the scan: everything after it is data, never a routing token.
    /// This is why `skim -- test` reads a file called `test` (see the CRITICAL
    /// comment in `first_positional`).
    #[test]
    fn test_first_positional_stops_at_separator() {
        assert_eq!(first_positional(&owned(&["--", "test"])), None);
        assert_eq!(first_positional(&owned(&["--debug", "--", "grep"])), None);
    }

    /// `-` (stdin) is consumed as a flag by the scan, so it yields no positional
    /// — preserving `skim -` as a file operation.
    #[test]
    fn test_first_positional_treats_bare_dash_as_flag() {
        assert_eq!(first_positional(&owned(&["-"])), None);
    }

    /// A registered subcommand routes to a subcommand …
    #[test]
    fn test_is_subcommand_token_accepts_known_names() {
        for name in ["grep", "git", "cargo", "stats"] {
            assert!(
                is_subcommand_token(name),
                "precondition: {name} must be a known subcommand"
            );
        }
    }

    /// … but a file-like shape wins over a same-named subcommand, so
    /// `skim ./grep` reads a file and its trailing skim flags stay skim's.
    #[test]
    fn test_is_subcommand_token_rejects_file_like_and_unknown() {
        for token in ["./grep", "grep.ts", "src/grep", "gr*p", "-", "unknownword"] {
            assert!(
                !is_subcommand_token(token),
                "{token} must not be treated as a subcommand token"
            );
        }
    }

    /// No positional → the whole pre-`--` slice is skim's.
    #[test]
    fn test_zone_is_whole_slice_without_positional() {
        assert_eq!(
            zone(&["--debug", "--passthrough"]),
            owned(&["--debug", "--passthrough"])
        );
    }

    /// security-5: a subcommand positional ends the zone AT that token, so a
    /// flag-shaped data argument reaches the wrapped tool untouched.
    /// `skim grep -e --passthrough f` — `--passthrough` is grep's `-e` pattern.
    #[test]
    fn test_zone_stops_at_subcommand_positional() {
        assert!(zone(&["grep", "-e", "--passthrough", "f.txt"]).is_empty());
        assert!(!honours(
            &["grep", "-e", "--passthrough", "f.txt"],
            "--passthrough"
        ));
        assert!(!honours(
            &["git", "status", "--passthrough"],
            "--passthrough"
        ));
        assert!(!honours(&["stats", "--debug"], "--debug"));
        // A flag BEFORE the subcommand is still skim's.
        assert_eq!(
            zone(&["-j", "4", "git", "status", "--passthrough"]),
            owned(&["-j", "4"])
        );
        assert!(honours(
            &["--passthrough", "git", "status"],
            "--passthrough"
        ));
    }

    /// F11 manifestation 1: a flag AFTER a file positional is honoured.
    #[test]
    fn test_zone_honours_flag_after_file_positional() {
        assert!(honours(&["sample.ts", "--passthrough"], "--passthrough"));
        assert!(honours(&["sample.ts", "--debug"], "--debug"));
        assert!(honours(&["src/", "--passthrough"], "--passthrough"));
        assert!(honours(&["./grep", "--passthrough"], "--passthrough"));
    }

    /// F11 manifestation 2: a flag after a separate-token flag VALUE is
    /// honoured — the flag is before the positional, so "after the first
    /// positional" never described this case.
    #[test]
    fn test_zone_honours_flag_after_separate_token_flag_value() {
        assert!(honours(
            &["--mode", "structure", "--passthrough", "sample.ts"],
            "--passthrough"
        ));
        assert!(honours(
            &["--mode", "structure", "--debug", "sample.ts"],
            "--debug"
        ));
        // The `=` form already worked; it must keep working.
        assert!(honours(
            &["--mode=structure", "--passthrough", "sample.ts"],
            "--passthrough"
        ));
    }

    /// POSIX `--` still ends the zone: a file literally named `--passthrough`
    /// is a filename, never a skim flag.
    #[test]
    fn test_zone_respects_end_of_options_separator() {
        assert!(!honours(
            &["--", "--passthrough", "sample.ts"],
            "--passthrough"
        ));
        assert!(honours(
            &["--passthrough", "--", "sample.ts"],
            "--passthrough"
        ));
    }

    /// The wrapper surface reads no skim flag from the command line.  Under a
    /// `~/.skim/bin/<tool>` symlink every argument is the tool's, so the zone is
    /// empty.  `docker run img cmd --passthrough` must not flip skim's mode, and
    /// `grep -e --passthrough f` must not lose its pattern from grep's argv.
    #[test]
    fn test_wrapper_zone_is_empty() {
        let argvs: &[&[&str]] = &[
            &["run", "img", "cmd", "--passthrough"],
            &["status", "--passthrough"],
            &["install", "--debug"],
            &["--passthrough", "foo"],
            &["--debug", "--passthrough"],
            &["-e", "--passthrough", "f"],
            &["-e", "--debug", "f"],
            &[],
        ];
        for argv in argvs {
            let args = owned(argv);
            assert!(
                wrapper_flag_zone(&args).is_empty(),
                "wrapper zone must be empty for {argv:?}"
            );
        }
    }

    /// The zone widens only where `resolve_invocation` would route to
    /// `FileOperation` — i.e. never where argv is forwarded to another program.
    /// This is the structural statement of the security-5 guarantee: both sites
    /// consult `is_subcommand_token`, so they cannot disagree.
    #[test]
    fn test_zone_never_widens_on_a_subcommand_route() {
        let argvs: &[&[&str]] = &[
            &["grep", "-e", "--passthrough", "f.txt"],
            &["git", "status", "--passthrough"],
            &["cargo", "check", "--passthrough"],
            &["stats", "--debug"],
            &["-j", "4", "git", "status", "--debug"],
        ];
        for argv in argvs {
            let args = owned(argv);
            let idx = first_positional(&args).expect("each case has a positional");
            assert!(
                is_subcommand_token(args[idx].as_str()),
                "precondition: {argv:?} must route to a subcommand"
            );
            assert_eq!(
                zone(argv).len(),
                idx,
                "zone must end exactly at the subcommand token for {argv:?}"
            );
        }
    }

    // ========================================================================
    // parse_session_id tests (F7, F9, F10)
    // ========================================================================

    /// F7: --session-id=VALUE is extracted as Some(VALUE).
    #[test]
    fn test_parse_session_id_present() {
        let result = parse_session_id(["skim", "--session-id=abc-123"]);
        assert_eq!(result.as_deref(), Some("abc-123"));
    }

    /// F7: absent flag returns None.
    #[test]
    fn test_parse_session_id_absent() {
        let result = parse_session_id(["skim", "test", "cargo"]);
        assert!(result.is_none(), "no --session-id should yield None");
    }

    /// F7: empty value --session-id= returns None (rejects empty at validation).
    #[test]
    fn test_parse_session_id_empty() {
        let result = parse_session_id(["skim", "--session-id="]);
        assert!(
            result.is_none(),
            "--session-id= (empty value) must yield None"
        );
    }

    /// F7: unsafe value with shell metacharacters returns None.
    #[test]
    fn test_parse_session_id_unsafe() {
        let result = parse_session_id(["skim", "--session-id=a;b"]);
        assert!(
            result.is_none(),
            "--session-id=a;b (metacharacter) must yield None"
        );
    }

    /// F1: value exceeding 128 chars returns None.
    #[test]
    fn test_parse_session_id_too_long() {
        let long_value = format!("--session-id={}", "a".repeat(129));
        let result = parse_session_id(["skim", long_value.as_str()]);
        assert!(result.is_none(), "129-char session_id must be rejected");
    }

    /// F9: space-separated form --session-id VALUE is not recognised.
    #[test]
    fn test_parse_session_id_space_form() {
        // Space form: the hook always injects in equals form; space form is intentionally unsupported.
        let result = parse_session_id(["skim", "--session-id", "abc-123"]);
        assert!(
            result.is_none(),
            "--session-id <space> VALUE must not be recognised (only equals form supported)"
        );
    }

    // ========================================================================
    // Resolution priority: sidecar > env > flag (skew-proof, #1.1)
    //
    // New priority (fix/rewrite-compression-batch):
    //   1. Sidecar  — written by hook; skim child finds it via ancestry walk
    //   2. Env var  — SKIM_SESSION_ID (wrapper surface / profile export)
    //   3. Flag     — --session-id=VALUE forward-compat fallback (old hook)
    //
    // This is the inverse of the OLD priority (flag > sidecar > env).
    // The flag is no longer injected by the hook, so it must never win over
    // a fresh sidecar (which is more authoritative).
    // ========================================================================

    /// Priority 1: sidecar is used when present (with or without a flag).
    ///
    /// Exercises the composition in main():
    ///   sidecar.or_else(env).or_else(flag)
    ///
    /// Writes a sidecar for the current PID, then asserts it is found first.
    #[test]
    fn test_resolution_sidecar_wins() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::write(
            sessions_dir.join(format!("{}.id", std::process::id())),
            "sidecar-session-42",
        )
        .unwrap();

        // Compose sidecar > env > flag (as main() now does).
        let resolved = cmd::session_sidecar::read_session_id(dir.path())
            .or_else(|| {
                // env (not set in this test)
                std::env::var("SKIM_SESSION_ID")
                    .ok()
                    .filter(|s| analytics::is_safe_session_id(s))
            })
            .or_else(|| parse_session_id(["skim", "git", "status"]));

        assert_eq!(
            resolved.as_deref(),
            Some("sidecar-session-42"),
            "sidecar must be first in the priority chain"
        );
    }

    /// Priority 1b: sidecar wins over a stray --session-id flag (old hook compat).
    ///
    /// If the sidecar says "session-A" and an old hook injected "--session-id=session-B",
    /// the sidecar must still win so we don't regress to flag-first behaviour.
    #[test]
    fn test_resolution_sidecar_wins_over_flag() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::write(
            sessions_dir.join(format!("{}.id", std::process::id())),
            "sidecar-wins-session",
        )
        .unwrap();

        // Simulate: sidecar present, flag also present (old hook scenario).
        let resolved = cmd::session_sidecar::read_session_id(dir.path())
            .or_else(|| parse_session_id(["skim", "--session-id=flag-session"]));

        assert_eq!(
            resolved.as_deref(),
            Some("sidecar-wins-session"),
            "sidecar must win over stray --session-id flag (old-hook compat)"
        );
    }

    /// Priority 2: env var is used when sidecar is absent.
    ///
    /// `#[serial_test::serial]` prevents concurrent env-var mutation.
    #[serial_test::serial]
    #[test]
    fn test_resolution_env_wins_when_no_sidecar() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap(); // empty — no sidecar
        let env_session = "env-session-007";

        unsafe { std::env::set_var("SKIM_SESSION_ID", env_session) };

        let outcome = std::panic::catch_unwind(|| {
            // No sidecar → first leg is None.
            let from_sidecar = cmd::session_sidecar::read_session_id(dir.path());
            assert!(from_sidecar.is_none(), "precondition: no sidecar");

            // Env var supplies the session.
            let resolved = from_sidecar.or_else(|| {
                std::env::var("SKIM_SESSION_ID")
                    .ok()
                    .filter(|s| analytics::is_safe_session_id(s))
            });
            assert_eq!(
                resolved.as_deref(),
                Some(env_session),
                "SKIM_SESSION_ID env var must be the second priority when no sidecar"
            );
        });

        unsafe { std::env::remove_var("SKIM_SESSION_ID") };
        outcome.expect("test panicked while SKIM_SESSION_ID was set");
    }

    /// Priority 3: flag is the final fallback when sidecar and env are both absent.
    ///
    /// This is the forward-compat path: an OLD hook still injects the flag, and
    /// a new binary honours it — but only as a last resort.
    #[serial_test::serial]
    #[test]
    fn test_resolution_flag_is_last_resort() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap(); // empty — no sidecar

        // Ensure SKIM_SESSION_ID is not set.
        unsafe { std::env::remove_var("SKIM_SESSION_ID") };

        let outcome = std::panic::catch_unwind(|| {
            // No sidecar.
            let from_sidecar = cmd::session_sidecar::read_session_id(dir.path());
            assert!(from_sidecar.is_none(), "precondition: no sidecar");

            // No env var (not set).
            let after_env = from_sidecar.or_else(|| {
                std::env::var("SKIM_SESSION_ID")
                    .ok()
                    .filter(|s| analytics::is_safe_session_id(s))
            });
            assert!(after_env.is_none(), "precondition: no env var");

            // Flag (old hook forward-compat fallback).
            let resolved =
                after_env.or_else(|| parse_session_id(["skim", "--session-id=old-hook-flag"]));
            assert_eq!(
                resolved.as_deref(),
                Some("old-hook-flag"),
                "--session-id flag must be the last-resort fallback"
            );
        });

        outcome.expect("test panicked");
    }

    /// AD-SC-1: When neither sidecar, env, nor flag is present, result is None.
    ///
    /// Graceful degradation: no attribution — no hard failure.
    #[serial_test::serial]
    #[test]
    fn test_resolution_none_when_all_absent() {
        use tempfile::TempDir;

        let dir = TempDir::new().unwrap();
        unsafe { std::env::remove_var("SKIM_SESSION_ID") };

        let outcome = std::panic::catch_unwind(|| {
            let resolved = cmd::session_sidecar::read_session_id(dir.path())
                .or_else(|| {
                    std::env::var("SKIM_SESSION_ID")
                        .ok()
                        .filter(|s| analytics::is_safe_session_id(s))
                })
                .or_else(|| parse_session_id(["skim", "git", "status"]));
            assert!(
                resolved.is_none(),
                "all sources absent must yield None (no panic, graceful degradation)"
            );
        });

        outcome.expect("test panicked");
    }

    // ========================================================================
    // filter_wrappers_from_path tests (pure function, no set_var)
    // ========================================================================

    /// PATH containing ~/.skim/bin has that entry removed.
    #[test]
    fn test_strip_skim_wrappers_removes_wrapper_dir() {
        let home = dirs::home_dir().unwrap();
        let wrappers = home.join(".skim").join("bin");
        let other = std::path::PathBuf::from("/usr/bin");

        let input_paths = vec![wrappers.clone(), other.clone()];
        let path_str = std::env::join_paths(&input_paths).unwrap();

        // D6: pass wrappers_dir explicitly — the function no longer reads it
        // from the LazyLock cache internally.
        let result = filter_wrappers_from_path(&path_str, Some(&wrappers))
            .expect("wrappers dir present — filter must return Some");

        let result_paths: Vec<_> = std::env::split_paths(&result).collect();
        assert!(
            !result_paths.contains(&wrappers),
            "wrappers dir must be removed from PATH"
        );
        assert!(
            result_paths.contains(&other),
            "non-wrapper dirs must be preserved"
        );
    }

    /// PATH without ~/.skim/bin returns None (no change needed).
    #[test]
    fn test_strip_skim_wrappers_no_change_when_absent() {
        let home = dirs::home_dir().unwrap();
        let wrappers = home.join(".skim").join("bin");
        let other = std::path::PathBuf::from("/usr/local/bin");
        let other2 = std::path::PathBuf::from("/usr/bin");

        let input_paths = vec![other.clone(), other2.clone()];
        let path_str = std::env::join_paths(&input_paths).unwrap();

        // D6: pass wrappers_dir explicitly.
        let result = filter_wrappers_from_path(&path_str, Some(&wrappers));
        assert!(
            result.is_none(),
            "path without wrappers dir must return None (no change)"
        );
    }

    /// Wrappers dir in the middle of PATH: only that entry is removed, order preserved.
    #[test]
    fn test_strip_skim_wrappers_middle_entry_removed_order_preserved() {
        let home = dirs::home_dir().unwrap();
        let wrappers = home.join(".skim").join("bin");
        let before = std::path::PathBuf::from("/usr/local/bin");
        let after = std::path::PathBuf::from("/usr/bin");

        let input_paths = vec![before.clone(), wrappers.clone(), after.clone()];
        let path_str = std::env::join_paths(&input_paths).unwrap();

        let result = filter_wrappers_from_path(&path_str, Some(&wrappers))
            .expect("wrappers dir present — filter must return Some");
        let filtered: Vec<_> = std::env::split_paths(&result).collect();

        assert_eq!(filtered.len(), 2, "only the wrappers dir is removed");
        assert_eq!(
            filtered[0], before,
            "order before wrappers must be preserved"
        );
        assert_eq!(filtered[1], after, "order after wrappers must be preserved");
    }

    /// Duplicate ~/.skim/bin entries in PATH: both are removed.
    #[test]
    fn test_strip_skim_wrappers_removes_duplicate_entries() {
        let home = dirs::home_dir().unwrap();
        let wrappers = home.join(".skim").join("bin");
        let other = std::path::PathBuf::from("/usr/bin");

        // PATH=~/.skim/bin:/usr/bin:~/.skim/bin — duplicates must both be removed.
        let input_paths = vec![wrappers.clone(), other.clone(), wrappers.clone()];
        let path_str = std::env::join_paths(&input_paths).unwrap();

        let result = filter_wrappers_from_path(&path_str, Some(&wrappers))
            .expect("wrappers dir present — filter must return Some");
        let filtered: Vec<_> = std::env::split_paths(&result).collect();

        assert_eq!(
            filtered.len(),
            1,
            "both duplicate wrappers entries must be removed"
        );
        assert_eq!(filtered[0], other, "only /usr/bin must remain");
    }

    /// D6 regression: when SKIM_WRAPPERS_DIR points to a path without ".skim",
    /// filter_wrappers_from_path must still correctly remove it from PATH.
    ///
    /// The old code fast-pathed on `b".skim"` — a path like
    /// `/custom/skim-wrappers/bin` would pass the fast-path check (no ".skim"
    /// substring) and return None, leaving the wrapper dir in PATH and causing
    /// infinite recursion. The D6 fix derives the fast-path needle from the
    /// actual resolved wrappers_dir.
    #[test]
    fn test_strip_skim_wrappers_custom_dir_without_skim_substring() {
        // A custom wrappers dir whose path does NOT contain ".skim".
        let custom_wrappers = std::path::PathBuf::from("/opt/custom-wrappers/bin");
        let other = std::path::PathBuf::from("/usr/bin");

        let input_paths = vec![custom_wrappers.clone(), other.clone()];
        let path_str = std::env::join_paths(&input_paths).unwrap();

        // The old code (windows(5).any(|w| w == b".skim")) would return None here
        // because "/opt/custom-wrappers/bin" contains no ".skim" substring.
        // The D6 fix correctly detects and removes the custom wrappers dir.
        let result = filter_wrappers_from_path(&path_str, Some(&custom_wrappers))
            .expect("custom wrappers dir in PATH — filter must return Some (D6 regression)");

        let result_paths: Vec<_> = std::env::split_paths(&result).collect();
        assert!(
            !result_paths.contains(&custom_wrappers),
            "custom wrappers dir without '.skim' in path must be removed (D6)"
        );
        assert!(
            result_paths.contains(&other),
            "non-wrapper dirs must be preserved"
        );
    }

    // ========================================================================
    // extract_argv0_stem tests
    // ========================================================================

    /// Full absolute path: stem is the last component.
    #[test]
    fn test_extract_argv0_stem_full_path() {
        assert_eq!(
            extract_argv0_stem("/Users/x/.skim/bin/git").as_deref(),
            Some("git"),
            "full path must yield the filename stem"
        );
    }

    /// Bare binary name: stem is the name itself.
    #[test]
    fn test_extract_argv0_stem_bare_name() {
        assert_eq!(extract_argv0_stem("skim").as_deref(), Some("skim"),);
        assert_eq!(extract_argv0_stem("rskim").as_deref(), Some("rskim"),);
    }

    /// Deep nested path resolves correctly.
    #[test]
    fn test_extract_argv0_stem_nested_path() {
        assert_eq!(
            extract_argv0_stem("/home/runner/.skim/bin/npm").as_deref(),
            Some("npm"),
        );
    }

    /// Relative path is handled correctly.
    #[test]
    fn test_extract_argv0_stem_relative_path() {
        assert_eq!(
            extract_argv0_stem(".skim/bin/grep").as_deref(),
            Some("grep"),
        );
    }

    /// Empty string yields None (no file name component).
    #[test]
    fn test_extract_argv0_stem_empty_string() {
        // An empty string has no file name component.
        let result = extract_argv0_stem("");
        // Path::new("").file_stem() returns None on all platforms.
        assert!(result.is_none(), "empty argv0 must yield None");
    }

    /// Path with extension: stem strips the extension (covers Windows .exe).
    #[test]
    fn test_extract_argv0_stem_strips_extension() {
        assert_eq!(
            extract_argv0_stem("/Users/x/.skim/bin/git.exe").as_deref(),
            Some("git"),
            "file_stem() must strip .exe so Windows wrappers dispatch correctly"
        );
        assert_eq!(
            extract_argv0_stem("npm.cmd").as_deref(),
            Some("npm"),
            "file_stem() must strip .cmd extension"
        );
    }

    // ========================================================================
    // detect_argv0_for tests
    // ========================================================================

    /// "skim" stem: normal invocation, returns false.
    #[test]
    fn test_detect_argv0_for_skim() {
        assert!(
            !detect_argv0_for("skim"),
            "'skim' must not trigger argv0 dispatch"
        );
    }

    /// "rskim" stem: normal invocation, returns false.
    #[test]
    fn test_detect_argv0_for_rskim() {
        assert!(
            !detect_argv0_for("rskim"),
            "'rskim' must not trigger argv0 dispatch"
        );
    }

    /// "git": known non-meta subcommand, returns true.
    #[test]
    fn test_detect_argv0_for_git() {
        assert!(detect_argv0_for("git"), "'git' must trigger argv0 dispatch");
    }

    /// "cargo": known non-meta subcommand, returns true.
    #[test]
    fn test_detect_argv0_for_cargo() {
        assert!(
            detect_argv0_for("cargo"),
            "'cargo' must trigger argv0 dispatch"
        );
    }

    /// Unknown tool: returns false.
    #[test]
    fn test_detect_argv0_for_unknown_tool() {
        assert!(
            !detect_argv0_for("unknown_tool_xyz"),
            "unknown tool must not trigger argv0 dispatch"
        );
    }

    /// "init": meta subcommand, returns false.
    #[test]
    fn test_detect_argv0_for_init_meta() {
        assert!(
            !detect_argv0_for("init"),
            "'init' (meta) must not trigger argv0 dispatch"
        );
    }

    /// "stats": meta subcommand, returns false.
    #[test]
    fn test_detect_argv0_for_stats_meta() {
        assert!(
            !detect_argv0_for("stats"),
            "'stats' (meta) must not trigger argv0 dispatch"
        );
    }

    #[test]
    fn test_detect_argv0_for_graph_meta() {
        assert!(cmd::is_known_subcommand("graph"));
        assert!(cmd::is_meta_subcommand("graph"));
        assert!(!detect_argv0_for("graph"));
        assert!(!cmd::wrapper_targets().contains(&"graph"));
    }

    /// "heatmap": meta subcommand, returns false.
    #[test]
    fn test_detect_argv0_for_heatmap_meta() {
        assert!(
            !detect_argv0_for("heatmap"),
            "'heatmap' (meta) must not trigger argv0 dispatch"
        );
    }

    // ========================================================================
    // SKIM_SESSION_ID env var fallback tests
    // ========================================================================

    /// Empty string is rejected by is_safe_session_id.
    #[test]
    fn test_skim_session_id_empty_yields_none() {
        assert!(
            !analytics::is_safe_session_id(""),
            "empty session ID must be rejected by is_safe_session_id"
        );
    }

    /// SKIM_SESSION_ID with shell metacharacters yields None.
    #[test]
    fn test_skim_session_id_bad_chars_yields_none() {
        assert!(
            !analytics::is_safe_session_id("bad;chars"),
            "session ID with ';' must be rejected"
        );
        assert!(
            !analytics::is_safe_session_id("bad|pipe"),
            "session ID with '|' must be rejected"
        );
    }

    /// SKIM_SESSION_ID with 129+ chars yields None.
    #[test]
    fn test_skim_session_id_too_long_yields_none() {
        let long_id = "a".repeat(129);
        assert!(
            !analytics::is_safe_session_id(&long_id),
            "129-char session ID must be rejected"
        );
    }

    /// Valid SKIM_SESSION_ID is accepted.
    #[test]
    fn test_skim_session_id_valid_accepted() {
        let valid = "session-2024-01-15_abc123";
        assert!(
            analytics::is_safe_session_id(valid),
            "valid session ID must be accepted"
        );
    }

    // ========================================================================
    // filter_wrappers_from_path tests
    // ========================================================================

    /// Fast-path: PATH with no wrappers_dir substring returns None without allocation.
    #[test]
    fn test_filter_wrappers_fast_path_no_skim() {
        let wrappers = std::path::Path::new("/home/user/.skim/bin");
        let path = std::ffi::OsString::from("/usr/local/bin:/usr/bin:/bin");
        let result = filter_wrappers_from_path(&path, Some(wrappers));
        assert!(
            result.is_none(),
            "PATH without the wrappers_dir must return None (no filtering needed)"
        );
    }

    /// Fast-path passes through to full filter when a similar-looking path is
    /// present but does not match the exact wrappers directory — result is None.
    #[test]
    fn test_filter_wrappers_fast_path_skim_present_but_no_match() {
        // D6: the needle is derived from wrappers_dir, not a hardcoded ".skim".
        // A path containing a similar-looking segment is NOT filtered unless it
        // matches the exact wrappers_dir bytes.
        let wrappers = std::path::Path::new("/home/user/.skim/bin");
        let path = std::ffi::OsString::from("/usr/local/bin:/some/.skim-other/bin:/usr/bin");
        let result = filter_wrappers_from_path(&path, Some(wrappers));
        // The path does not contain "/home/user/.skim/bin", so nothing is filtered.
        assert!(
            result.is_none(),
            "PATH without exact wrappers_dir match must return None"
        );
    }

    // ========================================================================
    // Restart-loop guard: depth counter, parent marker, PATH demotion
    // ========================================================================

    fn os(s: &str) -> &std::ffi::OsStr {
        std::ffi::OsStr::new(s)
    }

    #[test]
    fn next_depth_starts_at_one_when_unset() {
        assert_eq!(next_depth(None), 1);
    }

    #[test]
    fn next_depth_adds_one_to_a_valid_count() {
        assert_eq!(next_depth(Some(os("0"))), 1);
        assert_eq!(next_depth(Some(os("7"))), 8);
        assert_eq!(next_depth(Some(os("32"))), 33);
    }

    #[test]
    fn next_depth_counts_a_bad_value_as_zero() {
        for bad in [
            "",
            "abc",
            "-1",
            "+5",
            " 5",
            "5 ",
            "1.5",
            "0x10",
            "4294967296",
            "99999999999999999999",
        ] {
            assert_eq!(next_depth(Some(os(bad))), 1, "{bad:?} must count as 0");
        }
    }

    #[cfg(unix)]
    #[test]
    fn next_depth_counts_a_non_utf8_value_as_zero() {
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(
            next_depth(Some(std::ffi::OsStr::from_bytes(b"\xff\xfe"))),
            1
        );
    }

    #[test]
    fn next_depth_saturates_at_the_top_of_the_range() {
        assert_eq!(next_depth(Some(os("4294967295"))), u32::MAX);
    }

    #[test]
    fn parent_marker_matches_the_same_tool_and_pid() {
        let marker = parent_marker("git", 4242);
        assert_eq!(marker, "git:4242");
        assert!(parent_marker_matches(Some(os(&marker)), "git", 4242));
    }

    #[test]
    fn parent_marker_ignores_another_tool_or_pid_or_no_marker() {
        assert!(!parent_marker_matches(Some(os("git:4242")), "grep", 4242));
        assert!(!parent_marker_matches(Some(os("git:4242")), "git", 4243));
        assert!(!parent_marker_matches(None, "git", 4242));
    }

    #[test]
    fn parent_marker_parse_is_closed() {
        for bad in [
            "git",
            "git:",
            ":4242",
            "git:+4242",
            "git: 4242",
            "git:4242:",
            "git:4242:4242",
            "git:0x10",
            "git:-1",
            "git:99999999999",
        ] {
            assert!(
                !parent_marker_matches(Some(os(bad)), "git", 4242),
                "{bad:?} must not match"
            );
        }
    }

    #[test]
    fn next_level_allows_the_limit_and_refuses_one_past_it() {
        assert_eq!(next_level(Some(os("31")), None, None, None), Ok(32));
        assert_eq!(
            next_level(Some(os("32")), None, None, None),
            Err(LoopRefusal::TooDeep)
        );
    }

    #[test]
    fn next_level_refuses_a_wrapper_started_by_a_wrapper_of_the_same_tool() {
        assert_eq!(
            next_level(None, Some(os("git:100")), Some("git"), Some(100)),
            Err(LoopRefusal::SameToolParent)
        );
    }

    #[test]
    fn next_level_allows_a_marker_of_another_tool_or_pid() {
        assert_eq!(
            next_level(None, Some(os("git:100")), Some("grep"), Some(100)),
            Ok(1)
        );
        assert_eq!(
            next_level(None, Some(os("git:100")), Some("git"), Some(101)),
            Ok(1)
        );
        assert_eq!(
            next_level(None, Some(os("git:100")), Some("git"), None),
            Ok(1)
        );
    }

    #[test]
    fn next_level_ignores_the_marker_for_a_plain_skim_start() {
        assert_eq!(
            next_level(None, Some(os("git:100")), None, Some(100)),
            Ok(1)
        );
    }

    #[test]
    fn every_refusal_line_names_the_tool_and_the_cure() {
        for refusal in [
            LoopRefusal::SelfFirstOnPath,
            LoopRefusal::SameToolParent,
            LoopRefusal::TooDeep,
        ] {
            let line = refusal.line("git");
            assert!(!line.contains('\n'), "one line: {line:?}");
            assert!(line.starts_with("error: git: "), "{line:?}");
            assert!(
                line.ends_with("remove it or run the real git by its full path"),
                "{line:?}"
            );
        }
        assert_eq!(
            LoopRefusal::TooDeep.line("git"),
            "error: git: skim started itself 32 times in a row (limit 32); a link or copy \
             of skim named git is on PATH outside the skim wrappers folder — remove it or \
             run the real git by its full path"
        );
    }

    /// A `skim`-typed start has no tool name, so its line must not blame a
    /// "link of skim named skim".
    #[test]
    fn plain_refusal_line_names_the_program_and_not_a_tool_link() {
        let line = LoopRefusal::TooDeep.plain_line("skim");
        assert_eq!(
            line,
            "error: skim: skim started itself 32 times in a row (limit 32); a program that \
             skim starts runs skim again — remove that program or run the real tool by its \
             full path"
        );
        assert!(!line.contains("named skim"), "{line:?}");
    }

    #[test]
    fn find_refusal_line_reads_every_line_skim_prints() {
        for refusal in LoopRefusal::ALL {
            for line in [refusal.line("git"), refusal.plain_line("skim")] {
                let stderr = format!("noise before\n{line}\nnoise after\n");
                assert_eq!(find_refusal_line(&stderr), Some(line.as_str()));
            }
        }
    }

    #[test]
    fn find_refusal_line_ignores_text_that_is_not_a_refusal_line() {
        let refusal = LoopRefusal::TooDeep.line("git");
        let not_refusals = [
            "git: its own reason".to_string(),
            "error: git: its own reason".to_string(),
            format!("remote: {refusal}"),
            format!("{refusal} and more"),
            // The name inside the line is not the name after `error: `.
            refusal.replacen("error: git:", "error: rg:", 1),
            String::new(),
        ];
        for text in not_refusals {
            assert_eq!(find_refusal_line(&text), None, "{text:?}");
        }
    }

    /// Temp tree for PATH tests: a stand-in for the running binary, plus the
    /// folders and files a test puts on a `PATH`.  Nothing here starts a process.
    #[cfg(unix)]
    struct PathTree {
        root: tempfile::TempDir,
        skim: std::path::PathBuf,
    }

    #[cfg(unix)]
    fn write_exec(path: &std::path::Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, body).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    fn join_dirs(dirs: &[&std::path::Path]) -> std::ffi::OsString {
        std::env::join_paths(dirs).unwrap()
    }

    #[cfg(unix)]
    impl PathTree {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let skim = root.path().join("skim-bin");
            write_exec(&skim, "#!/bin/sh\n# stands in for the running skim\n");
            Self { root, skim }
        }

        fn dir(&self, name: &str) -> std::path::PathBuf {
            let dir = self.root.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            dir
        }

        fn self_id(&self) -> Option<FileId> {
            file_id_at(&self.skim)
        }

        fn link(&self, dir: &std::path::Path, tool: &str) {
            std::os::unix::fs::symlink(&self.skim, dir.join(tool)).unwrap();
        }

        fn hard_link(&self, dir: &std::path::Path, tool: &str) {
            std::fs::hard_link(&self.skim, dir.join(tool)).unwrap();
        }

        /// A copy has the same bytes and another inode.
        fn copy(&self, dir: &std::path::Path, tool: &str) {
            std::fs::copy(&self.skim, dir.join(tool)).unwrap();
        }

        fn real(&self, dir: &std::path::Path, tool: &str) {
            write_exec(&dir.join(tool), "#!/bin/sh\nexit 0\n");
        }
    }

    #[cfg(unix)]
    #[test]
    fn demote_moves_a_folder_with_a_symlink_to_the_end() {
        let t = PathTree::new();
        let (a, b, c) = (t.dir("a"), t.dir("b"), t.dir("c"));
        t.link(&a, "git");
        t.real(&c, "git");
        let got = demote_self_dirs(&join_dirs(&[&a, &b, &c]), Some("git"), || t.self_id());
        assert_eq!(got, Some(join_dirs(&[&b, &c, &a])));
    }

    #[cfg(unix)]
    #[test]
    fn demote_moves_a_folder_with_a_hard_link_to_the_end() {
        let t = PathTree::new();
        let (a, c) = (t.dir("a"), t.dir("c"));
        t.hard_link(&a, "git");
        t.real(&c, "git");
        let got = demote_self_dirs(&join_dirs(&[&a, &c]), Some("git"), || t.self_id());
        assert_eq!(got, Some(join_dirs(&[&c, &a])));
    }

    #[cfg(unix)]
    #[test]
    fn demote_matches_a_folder_spelled_with_dot_dot() {
        let t = PathTree::new();
        let (a, c) = (t.dir("a"), t.dir("c"));
        t.link(&a, "git");
        t.real(&c, "git");
        let spelled = c.join("..").join("a");
        let got = demote_self_dirs(&join_dirs(&[&spelled, &c]), Some("git"), || t.self_id());
        assert_eq!(
            got,
            Some(join_dirs(&[&c, &spelled])),
            "the entry keeps its spelling"
        );
    }

    #[cfg(unix)]
    #[test]
    fn demote_matches_a_folder_reached_through_a_symlinked_parent() {
        let t = PathTree::new();
        let (a, c) = (t.dir("a"), t.dir("c"));
        t.link(&a, "git");
        t.real(&c, "git");
        let alias = t.root.path().join("alias");
        std::os::unix::fs::symlink(&a, &alias).unwrap();
        let got = demote_self_dirs(&join_dirs(&[&alias, &c]), Some("git"), || t.self_id());
        assert_eq!(got, Some(join_dirs(&[&c, &alias])));
    }

    #[cfg(unix)]
    #[test]
    fn demote_keeps_the_order_of_both_groups() {
        let t = PathTree::new();
        let (s1, n, s2, x, y) = (t.dir("s1"), t.dir("n"), t.dir("s2"), t.dir("x"), t.dir("y"));
        t.link(&s1, "git");
        t.link(&s2, "git");
        t.real(&x, "git");
        t.real(&y, "git");
        let got = demote_self_dirs(&join_dirs(&[&s1, &n, &s2, &x, &y]), Some("git"), || {
            t.self_id()
        });
        assert_eq!(
            got,
            Some(join_dirs(&[&n, &x, &y, &s1, &s2])),
            "both groups keep their order; the scan ends at the first real tool, x"
        );
    }

    #[cfg(unix)]
    #[test]
    fn demote_leaves_a_self_folder_after_the_real_tool_in_place() {
        let t = PathTree::new();
        let (a, c, b) = (t.dir("a"), t.dir("c"), t.dir("b"));
        t.link(&a, "git");
        t.real(&c, "git");
        t.link(&b, "git");
        let got = demote_self_dirs(&join_dirs(&[&a, &c, &b]), Some("git"), || t.self_id());
        assert_eq!(
            got,
            Some(join_dirs(&[&c, &b, &a])),
            "b is after the real tool, so it is not examined and keeps its place"
        );
    }

    #[cfg(unix)]
    #[test]
    fn classify_tool_tells_the_binary_from_another_executable_and_from_nothing() {
        let t = PathTree::new();
        let id = t.self_id().expect("the stand-in binary has an id");
        let (l, r, nx, d) = (t.dir("l"), t.dir("r"), t.dir("nx"), t.dir("d"));
        t.link(&l, "git");
        t.real(&r, "git");
        std::fs::write(nx.join("git"), "not executable").unwrap();
        std::fs::create_dir(d.join("git")).unwrap();
        assert_eq!(classify_tool(&l.join("git"), id), ToolAt::RunningBinary);
        assert_eq!(classify_tool(&r.join("git"), id), ToolAt::OtherExecutable);
        assert_eq!(classify_tool(&nx.join("git"), id), ToolAt::NotRunnable);
        assert_eq!(classify_tool(&d.join("git"), id), ToolAt::NotRunnable);
        assert_eq!(
            classify_tool(&t.root.path().join("missing").join("git"), id),
            ToolAt::NotRunnable
        );
    }

    /// The probe of a folder after the first real tool must never run: a folder on
    /// a stale network mount after the real tool would block every wrapper start.
    #[test]
    fn demote_probes_no_folder_after_the_first_real_tool() {
        let mut probed: Vec<String> = Vec::new();
        let got = demote_until_real_tool(os("/a:/b:/c:/d"), |dir| {
            probed.push(dir.display().to_string());
            match dir.to_str() {
                Some("/a") => ToolAt::RunningBinary,
                Some("/b") => ToolAt::OtherExecutable,
                other => panic!("probed a folder after the real tool: {other:?}"),
            }
        });
        assert_eq!(probed, ["/a", "/b"]);
        assert_eq!(got, Some(os("/b:/c:/d:/a").to_os_string()));
    }

    #[test]
    fn demote_scans_past_folders_that_hold_no_runnable_tool() {
        let mut probed = 0;
        let got = demote_until_real_tool(os("/n:/a:/m:/r:/z"), |dir| {
            probed += 1;
            match dir.to_str() {
                Some("/a") => ToolAt::RunningBinary,
                Some("/r") => ToolAt::OtherExecutable,
                _ => ToolAt::NotRunnable,
            }
        });
        assert_eq!(probed, 4, "n, a, m and r; z comes after the real tool");
        assert_eq!(got, Some(os("/n:/m:/r:/z:/a").to_os_string()));
    }

    #[test]
    fn demote_without_a_real_tool_scans_every_folder_and_moves_the_binary_last() {
        let mut probed = 0;
        let got = demote_until_real_tool(os("/a:/n:/b"), |dir| {
            probed += 1;
            match dir.to_str() {
                Some("/a" | "/b") => ToolAt::RunningBinary,
                _ => ToolAt::NotRunnable,
            }
        });
        assert_eq!(probed, 3);
        assert_eq!(got, Some(os("/n:/a:/b").to_os_string()));
    }

    #[test]
    fn demote_changes_nothing_when_the_real_tool_comes_first() {
        let mut probed = 0;
        let got = demote_until_real_tool(os("/r:/a"), |dir| {
            probed += 1;
            match dir.to_str() {
                Some("/r") => ToolAt::OtherExecutable,
                other => panic!("probed a folder after the real tool: {other:?}"),
            }
        });
        assert_eq!(probed, 1);
        assert_eq!(got, None);
    }

    #[cfg(unix)]
    #[test]
    fn demote_leaves_a_copy_in_place() {
        let t = PathTree::new();
        let a = t.dir("a");
        let c = t.dir("c");
        t.copy(&a, "git");
        t.real(&c, "git");
        let got = demote_self_dirs(&join_dirs(&[&a, &c]), Some("git"), || t.self_id());
        assert_eq!(
            got, None,
            "a copy is another file; the parent marker covers it"
        );
    }

    #[cfg(unix)]
    #[test]
    fn demote_keeps_an_entry_it_cannot_stat_in_place() {
        let t = PathTree::new();
        let (a, c) = (t.dir("a"), t.dir("c"));
        t.link(&a, "git");
        t.real(&c, "git");
        let missing = t.root.path().join("missing");
        let got = demote_self_dirs(&join_dirs(&[&missing, &a, &c]), Some("git"), || t.self_id());
        assert_eq!(got, Some(join_dirs(&[&missing, &c, &a])));
    }

    #[cfg(unix)]
    #[test]
    fn demote_returns_none_when_nothing_would_move() {
        let t = PathTree::new();
        let (a, c) = (t.dir("a"), t.dir("c"));
        t.link(&a, "git");
        t.real(&c, "git");
        assert_eq!(
            demote_self_dirs(&join_dirs(&[&c, &a]), Some("git"), || t.self_id()),
            None,
            "the self folder is already last"
        );
        assert_eq!(
            demote_self_dirs(&join_dirs(&[&c]), Some("git"), || t.self_id()),
            None,
            "no self folder"
        );
    }

    #[cfg(unix)]
    #[test]
    fn demote_returns_none_when_the_running_binary_is_unknown() {
        let t = PathTree::new();
        let a = t.dir("a");
        t.link(&a, "git");
        assert_eq!(
            demote_self_dirs(&join_dirs(&[&a]), Some("git"), || None),
            None
        );
    }

    /// A plain `skim` start does no PATH work: the closure that would read the
    /// running binary must not run.
    #[test]
    fn demote_never_reads_the_running_binary_for_a_plain_skim_start() {
        let got = demote_self_dirs(os("/a:/b"), None, || {
            panic!("self-id lookup ran for a plain skim start")
        });
        assert_eq!(got, None);
    }

    #[test]
    fn plan_does_no_self_lookup_for_a_plain_skim_start() {
        let wrappers = std::path::Path::new("/w/bin");
        let got = plan_wrapper_path(os("/w/bin:/usr/bin"), Some(wrappers), None, || {
            panic!("self-id lookup ran for a plain skim start")
        });
        assert_eq!(
            got,
            Ok(Some(std::ffi::OsString::from("/usr/bin"))),
            "the wrappers folder is still removed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn plan_demotes_a_link_folder_and_reaches_the_real_tool() {
        let t = PathTree::new();
        let (l, r) = (t.dir("links"), t.dir("real"));
        t.link(&l, "git");
        t.real(&r, "git");
        let got = plan_wrapper_path(&join_dirs(&[&l, &r]), None, Some("git"), || t.self_id());
        assert_eq!(got, Ok(Some(join_dirs(&[&r, &l]))));
    }

    #[cfg(unix)]
    #[test]
    fn plan_removes_the_wrappers_folder_and_demotes_in_one_result() {
        let t = PathTree::new();
        let (w, l, r) = (t.dir("wrappers"), t.dir("links"), t.dir("real"));
        t.link(&w, "git");
        t.link(&l, "git");
        t.real(&r, "git");
        let got = plan_wrapper_path(&join_dirs(&[&w, &l, &r]), Some(&w), Some("git"), || {
            t.self_id()
        });
        assert_eq!(got, Ok(Some(join_dirs(&[&r, &l]))));
    }

    #[cfg(unix)]
    #[test]
    fn plan_refuses_when_only_this_binary_is_named_for_the_tool() {
        let t = PathTree::new();
        let (l, other) = (t.dir("links"), t.dir("other"));
        t.link(&l, "git");
        t.real(&other, "zzother");
        for path in [join_dirs(&[&l]), join_dirs(&[&l, &other])] {
            assert_eq!(
                plan_wrapper_path(&path, None, Some("git"), || t.self_id()),
                Err(LoopRefusal::SelfFirstOnPath)
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn plan_refuses_when_a_hard_link_is_the_only_match() {
        let t = PathTree::new();
        let l = t.dir("links");
        t.hard_link(&l, "git");
        assert_eq!(
            plan_wrapper_path(&join_dirs(&[&l]), None, Some("git"), || t.self_id()),
            Err(LoopRefusal::SelfFirstOnPath)
        );
    }

    #[cfg(unix)]
    #[test]
    fn plan_skips_a_file_without_the_exec_bit_like_the_spawn_does() {
        let t = PathTree::new();
        let (l, nx) = (t.dir("links"), t.dir("noexec"));
        t.link(&l, "git");
        std::fs::write(nx.join("git"), "not executable").unwrap();
        assert_eq!(
            plan_wrapper_path(&join_dirs(&[&l, &nx]), None, Some("git"), || t.self_id()),
            Err(LoopRefusal::SelfFirstOnPath),
            "the non-executable git is skipped, so the link is still the first match"
        );
    }

    #[cfg(unix)]
    #[test]
    fn plan_allows_a_copy_in_front_because_it_is_another_file() {
        let t = PathTree::new();
        let (c, r) = (t.dir("copies"), t.dir("real"));
        t.copy(&c, "git");
        t.real(&r, "git");
        assert_eq!(
            plan_wrapper_path(&join_dirs(&[&c, &r]), None, Some("git"), || t.self_id()),
            Ok(None)
        );
    }

    #[cfg(unix)]
    #[test]
    fn plan_keeps_the_path_when_the_running_binary_is_unknown() {
        let t = PathTree::new();
        let l = t.dir("links");
        t.link(&l, "git");
        assert_eq!(
            plan_wrapper_path(&join_dirs(&[&l]), None, Some("git"), || None),
            Ok(None)
        );
    }

    // ========================================================================
    // Non-UTF-8 argument validation and routing (#720)
    // ========================================================================

    #[cfg(unix)]
    fn os_args(parts: &[&[u8]]) -> Vec<std::ffi::OsString> {
        use std::os::unix::ffi::OsStrExt;
        parts
            .iter()
            .map(|bytes| std::ffi::OsStr::from_bytes(bytes).to_os_string())
            .collect()
    }

    #[test]
    fn test_decode_utf8_args_accepts_valid_and_empty() {
        let empty: Vec<std::ffi::OsString> = Vec::new();
        assert_eq!(decode_utf8_args(&empty), Some(Vec::new()));

        let valid: Vec<std::ffi::OsString> = ["search", "--json", "foo"]
            .into_iter()
            .map(std::ffi::OsString::from)
            .collect();
        assert_eq!(
            decode_utf8_args(&valid),
            Some(vec![
                "search".to_string(),
                "--json".to_string(),
                "foo".to_string(),
            ])
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_decode_utf8_args_rejects_invalid_utf8_at_any_position() {
        for case in [
            &[&b"\xff"[..]][..],
            &[b"search", b"bad\xff"],
            &[b"search", b"bad\x80", b"--json"],
        ] {
            assert_eq!(decode_utf8_args(&os_args(case)), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_extract_argv0_stem_handles_non_utf8_os_paths() {
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(
            extract_argv0_stem(std::ffi::OsStr::from_bytes(b"/tmp/\xff/git")).as_deref(),
            Some("git"),
            "non-UTF-8 parent directory must not hide a valid UTF-8 stem"
        );
        assert_eq!(
            extract_argv0_stem(std::ffi::OsStr::from_bytes(b"/tmp/\xff/skim")).as_deref(),
            Some("skim")
        );
        assert_eq!(
            extract_argv0_stem(std::ffi::OsStr::from_bytes(b"/tmp/bad\xff")),
            None,
            "non-UTF-8 stem must yield None without panicking"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_classify_non_utf8_target() {
        type Case<'a> = (Option<&'a str>, &'a [&'a [u8]], NonUtf8Target);
        let bad = &b"bad\xff"[..];
        let cases: &[Case<'_>] = &[
            (None, &[bad], NonUtf8Target::Generic),
            (None, &[b"--json", bad], NonUtf8Target::Generic),
            (None, &[b"--", bad], NonUtf8Target::Generic),
            (
                None,
                &[b"--", b"search", b"--json", bad],
                NonUtf8Target::Generic,
            ),
            (None, &[bad, b"search", b"--json"], NonUtf8Target::Generic),
            (
                None,
                &[b"--mode", bad, b"search", b"--json"],
                NonUtf8Target::Generic,
            ),
            (
                None,
                &[b"git", b"status", b"--json", bad],
                NonUtf8Target::Generic,
            ),
            (
                Some("git"),
                &[b"search", b"--json", bad],
                NonUtf8Target::Generic,
            ),
            (
                None,
                &[b"search", bad],
                NonUtf8Target::Search { json: false },
            ),
            (
                None,
                &[b"search", b"--json", bad],
                NonUtf8Target::Search { json: true },
            ),
            (
                None,
                &[b"search", bad, b"--json"],
                NonUtf8Target::Search { json: true },
            ),
            (
                None,
                &[b"search", b"--json", b"--", bad],
                NonUtf8Target::Search { json: true },
            ),
            (
                None,
                &[b"search", b"--", b"--json", bad],
                NonUtf8Target::Search { json: false },
            ),
            (
                None,
                &[b"--debug", b"search", b"--json", bad],
                NonUtf8Target::Search { json: true },
            ),
            (
                None,
                &[b"graph", b"callers", bad],
                NonUtf8Target::Graph { json: false },
            ),
            (
                None,
                &[b"graph", b"callers", bad, b"--json"],
                NonUtf8Target::Graph { json: true },
            ),
            (
                None,
                &[b"graph", b"--json", b"callers", bad],
                NonUtf8Target::Graph { json: true },
            ),
            (
                None,
                &[b"graph", bad, b"--json"],
                NonUtf8Target::Graph { json: true },
            ),
            (
                None,
                &[b"graph", b"callers", b"--", b"--json", bad],
                NonUtf8Target::Graph { json: false },
            ),
            (
                None,
                &[b"--debug", b"graph", b"--json", bad],
                NonUtf8Target::Graph { json: true },
            ),
        ];

        for &(wrapper, raw, expected) in cases {
            assert_eq!(
                classify_non_utf8_target(wrapper, &os_args(raw)),
                expected,
                "wrapper={wrapper:?}, raw={raw:?}"
            );
        }
    }

    // ========================================================================
    // after_help drift guard
    // ========================================================================

    /// Every META_SUBCOMMAND (except `proxy`, which is cfg-gated and intentionally
    /// excluded from the user-facing help text) must appear in the `--help` after_help
    /// SUBCOMMANDS section.  This test fires whenever a meta subcommand is added to
    /// the registry without also listing it in the `SUBCOMMANDS:` block in `main.rs`.
    #[test]
    fn test_meta_subcommands_in_after_help() {
        let cmd = <Args as clap::CommandFactory>::command();
        let after_help = cmd
            .get_after_help()
            .expect("after_help must be set on Args")
            .to_string();
        for &name in cmd::META_SUBCOMMANDS {
            // `proxy` is #[cfg(feature = "proxy")]-gated and intentionally omitted
            // from the user-facing help text — it is an internal/advanced capability.
            if name == "proxy" {
                continue;
            }
            assert!(
                after_help.contains(name),
                "META_SUBCOMMANDS entry '{name}' is missing from the after_help \
                 SUBCOMMANDS section — add it to the SUBCOMMANDS list in main.rs"
            );
        }
    }
}
