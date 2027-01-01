//! Command rewrite engine (#43, #44, #132)
//!
//! Rewrites common developer commands into skim equivalents using a two-layer
//! rule system:
//!
//! **Layer 1 — Declarative prefix-swap table**: Ordered longest-prefix-first.
//! Each rule maps a command prefix (e.g. `["cargo", "test"]`) to a skim
//! equivalent (e.g. `["skim", "test", "cargo"]`), with optional skip-flags
//! that suppress the rewrite when present.
//!
//! **Layer 2 — Custom handlers**: For commands requiring argument inspection
//! (cat, head, tail) where simple prefix matching is insufficient.
//!
//! **Hook mode** (`--hook`): Runs as an agent PreToolUse hook via `HookProtocol`.
//! Reads JSON from stdin and extracts the command. Only a Claude Code Bash
//! call can get a reply with a changed command.
//! Claude Code's PostToolUse event goes to `post_hook` instead.
//!
//! **Tri-state classification** (`classify_command`, AD-RW-2): Exposes a richer
//! API used by `discover` to distinguish between commands that are genuinely
//! rewritten, commands whose output is already compact (acknowledged), and
//! commands that are true compression gaps.

mod acknowledge;
mod compound;
mod engine;
mod handlers;
mod hook;
pub(crate) mod indefinite;
mod post_hook;
mod rules;
mod suggest;
mod types;

use std::io::{self, BufRead, IsTerminal, Read};
use std::process::ExitCode;

use acknowledge::is_segment_ack;
use compound::{
    command_needs_passthrough, has_pipe_operator, is_bare_cat_pipeline, rewrite_would_corrupt,
    splice_redirects_back, split_compound, try_rewrite_compound,
};
use engine::try_rewrite;
use handlers::is_raw_by_design;
use hook::{parse_agent_flag, run_hook_mode};
use suggest::{print_help, print_suggest};
use types::{CommandSegment, CompoundOp, CompoundSplitResult, RewriteCategory, RewriteResult};

pub(crate) use compound::{command_head_shape, command_heads};
#[cfg(test)]
pub(super) use post_hook::served_view_with_tokenizer;
pub(crate) use post_hook::{ServedView, ViewDecline, served_view};
pub(crate) use rules::npx_flag_tails;
pub(super) use suggest::command;

// ============================================================================
// Public API for other modules
// ============================================================================

/// Check a program name against the rule table without a PATH check or rewrite.
#[must_use]
pub(crate) fn is_rule_program(program: &str) -> bool {
    rules::all_rules().any(|rule| rule.prefix.starts_with(&[program]))
}

/// Check a label pair against the rule table without a PATH check or rewrite.
#[must_use]
pub(crate) fn rule_starts_with(program: &str, word: &str) -> bool {
    rules::all_rules().any(|rule| rule.prefix.starts_with(&[program, word]))
}

/// Tri-state classification of a shell command (AD-RW-2).
///
/// Used by `discover` and the `rewrite` CLI to distinguish genuine compression
/// gaps from already-optimal commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CommandClassification {
    /// Command matches a rewrite rule and should be replaced with this string.
    Rewritten(String),
    /// Command is intentionally left alone — its output is already near-optimal.
    AlreadyCompact,
    /// The reader gets the exact bytes on purpose: `cat` of a code file (#757), `grep`, `rg`.
    RawByDesign,
    /// No rule matched and no acknowledgement exists — this is a compression gap.
    Unhandled,
}

/// Classify a shell command as `Rewritten`, `AlreadyCompact`, or `Unhandled`.
///
/// Handles both simple and compound commands (via `&&`, `||`, `;`, `|`).
/// Returns `Unhandled` for empty input, already-skim commands, and bail
/// cases (heredocs, subshells, backticks).
///
/// # AD-RW-3 CLI behavior
/// The `rewrite` CLI maps:
/// - `Rewritten(s)` → print `s`, exit 0
/// - `AlreadyCompact` → print original command, exit 0
/// - `Unhandled` → print nothing, exit 1
pub(crate) fn classify_command(command: &str) -> CommandClassification {
    let command = command.trim();
    if command.is_empty() || command.starts_with("skim ") {
        return CommandClassification::Unhandled;
    }

    // Round-trip safety (#317): syntax the pipeline cannot reconstruct
    // byte-faithfully (newlines, heredocs, substitutions, unmatched quotes,
    // lossy whitespace) is never rewritten.
    if rewrite_would_corrupt(command) {
        return CommandClassification::Unhandled;
    }

    // Fast path: no compound operators — classify single segment directly.
    if !has_compound_operators(command) {
        let tokens: Vec<&str> = command.split_whitespace().collect();
        return classify_segment(&tokens);
    }

    // Compound: split and classify.
    match split_compound(command) {
        CompoundSplitResult::Bail => CommandClassification::Unhandled,
        CompoundSplitResult::Simple(tokens) => {
            let refs: Vec<&str> = tokens.iter().map(|s| s.as_str()).collect();
            classify_segment(&refs)
        }
        CompoundSplitResult::Compound(segments) => classify_compound(&segments),
    }
}

/// Match a CLI argument against a flag pattern, accepting both the exact
/// space-separated form and the `--flag=value` equals-separated form.
///
/// # Semantics
///
/// - `arg == flag` — exact token match (covers all short flags and bare long flags).
/// - `arg.strip_prefix(flag).starts_with('=')` — equals form, restricted to long
///   flags that start with `--` to avoid false matches on short-option clusters
///   (`-c=val` is not a standard POSIX short-option form).
///
/// # Why this predicate exists
///
/// The wrapper D5 gate and the rewrite engine's `require_flag` check historically
/// used inline copies of this logic — the wrapper used `=`-form extension while the
/// engine used exact-only matching (consistency-5).  Extracting the shared predicate
/// here ensures both surfaces use identical semantics, so `psql --command='SELECT 1'`
/// is treated identically on the rewrite surface and the wrapper surface.
///
/// # Usage
///
/// Call from D4, D5, and the rewrite engine's `require_flag` check. The engine's
/// `skip_if_flag_prefix` check also accepts `flag=value` for a short flag.
pub(crate) fn arg_matches_flag(arg: &str, flag: &str) -> bool {
    arg == flag
        || (flag.starts_with("--")
            && arg
                .strip_prefix(flag)
                .is_some_and(|rest| rest.starts_with('=')))
}

/// Return the slice of args before the first POSIX `--` end-of-options separator.
///
/// When `--` is absent, the full slice is returned.  The returned slice stops at
/// but does not include the `--` token itself.
///
/// Used by D3, D4, and D5 to avoid misclassifying user data after `--` as a flag:
/// `grep -- --version file` should NOT trip D3 (the `--version` is a pattern,
/// not a help-request flag).  `rg -- --json` should NOT trip D4.
/// (consistency-8 fix: all gate scanners use this function consistently rather than
/// scanning the whole arg list with `args.iter().any(…)`.)
pub(crate) fn args_before_separator(args: &[String]) -> &[String] {
    match args.iter().position(|a| a == "--") {
        Some(pos) => &args[..pos],
        None => args,
    }
}

/// Return `true` when `tool_name` can open an interactive session when invoked
/// without its required flag(s) through the PATH-wrapper surface.
///
/// This is the explicit predicate D5 uses to decide between
/// `run_inherited_passthrough` (interactive session — stdio must be fully
/// transparent) and the compressing handler (batch invocation).
///
/// # Why separate from `require_flags_for_tool`
///
/// `require_flags_for_tool` answers "does the rewrite rule require this flag to
/// fire?" — a rewrite-surface concept.  `interactive_tool_for` answers "would this
/// tool open an interactive TTY session on the wrapper surface without certain
/// flags?" — a wrapper-surface concept.  Keeping them separate prevents the two
/// notions from drifting: mysql, sqlite3 and nslookup have no rewrite rule, but
/// they are interactive on the wrapper surface when stdin is a terminal.
///
/// # Covered tools
///
/// - **psql** — opens readline prompt when `-c`/`--command` is absent.
/// - **mysql** — opens readline prompt when `-e`/`--execute` is absent. It has
///   no view, so each run of its wrapper keeps the terminal.
/// - **sqlite3** — opens readline prompt when invoked without a SQL positional
///   argument and stdin is a TTY (the wrapper surface, unlike the hook, may have
///   a TTY stdin).
/// - **nslookup** — opens its own prompt when it gets no name.
///
/// D5 in `dispatch_inner` consults `require_flags_for_tool` to determine whether
/// the required flag is present.  When `interactive_tool_for` returns `true` and
/// none of the required flags are present (or `require_flags_for_tool` returns
/// `None`), D5 calls `run_inherited_passthrough` so TTY features work.
pub(crate) fn interactive_tool_for(tool_name: &str) -> bool {
    matches!(tool_name, "psql" | "mysql" | "sqlite3" | "nslookup")
}

/// The tool-owned flags of the wrapped tools that have no rewrite rule.
const SKIP_FLAGS_WITHOUT_RULE: &[(&str, &[&str])] = &[
    ("grep", &["-c", "--count", "-l"]),
    ("rg", &["--json", "-c", "--count", "-l", "--files"]),
];

/// Return the `skip_if_flag_prefix` entries for a tool from its rewrite rules, or its
/// [`SKIP_FLAGS_WITHOUT_RULE`].
///
/// Used by `dispatch_for_wrapper` (D4) to enforce tool-specific passthrough flags
/// on the wrapper surface — mirroring `skip_if_flag_prefix` on the rewrite surface.
/// For example, `rg --json` and `tree --json` set these tools' own JSON output mode
/// and must not be intercepted by skim's `--json` output-format handler.
///
/// Returns an owned `Vec` so the caller does not need to hold a borrow on the rules
/// iterator. The `--help`, `-h`, `--version`, and `-V` flags are excluded because
/// `dispatch_for_wrapper` handles them separately (D3) before this is consulted.
pub(crate) fn skip_flags_for_tool(tool_name: &str) -> Vec<&'static str> {
    rules::all_rules()
        .filter(|r| r.prefix.first().copied() == Some(tool_name))
        .flat_map(|r| {
            r.skip_if_flag_prefix
                .iter()
                .copied()
                .take_while(|&flag| flag != types::BEFORE_RUN_ONLY_FLAGS)
        })
        .filter(|&f| {
            !matches!(
                f,
                types::AFTER_RUN_ONLY | "--help" | "-h" | "--version" | "-V"
            )
        })
        .chain(
            SKIP_FLAGS_WITHOUT_RULE
                .iter()
                .filter(|(tool, _)| *tool == tool_name)
                .flat_map(|(_, flags)| flags.iter().copied()),
        )
        .collect()
}

/// Return the `require_flag` entries for a tool from its rewrite rules.
///
/// Used by `dispatch_for_wrapper` (D5) to enforce the require-flag passthrough
/// on the wrapper surface — mirroring `require_flag` in the rewrite engine.
/// For example, `psql` requires `-c`/`--command`; without that flag the tool
/// opens an interactive session that must not be intercepted by skim.
///
/// Returns `None` when no rules for `tool_name` declare any required flags (the
/// tool does not gate on a required flag and the D5 check is a no-op). Returns
/// `Some(flags)` when at least one rule does; the D5 gate falls back to raw
/// passthrough when NONE of those flags appears in the argument list.
///
/// Reads the same [`rules::all_rules`] table as [`skip_flags_for_tool`] so the
/// two surfaces cannot drift independently.
#[must_use]
pub(crate) fn require_flags_for_tool(tool_name: &str) -> Option<Vec<&'static str>> {
    let flags: Vec<&'static str> = rules::all_rules()
        .filter(|r| r.prefix.first().copied() == Some(tool_name))
        .flat_map(|r| r.require_flag.iter().copied())
        .collect();
    if flags.is_empty() { None } else { Some(flags) }
}

// ============================================================================
// classify_command internals
// ============================================================================

/// Return `true` when `s` contains a shell compound operator (`&&`, `||`, `;`, `|`).
///
/// Used as a fast-path gate before invoking the full compound-split state machine.
/// Single-pass byte scan: stops at the first compound-operator byte rather than
/// doing four independent `contains` calls across the full string.
pub(super) fn has_compound_operators(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'|' | b';' => return true,
            b'&' if bytes.get(i + 1) == Some(&b'&') => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// Classification result for a single command segment (not a full command string).
#[derive(Debug, Clone)]
pub(super) enum SegmentClassification {
    /// Segment matches a rewrite rule — store the rewritten tokens.
    Rewritten(Vec<String>),
    /// Segment is acknowledged compact — store original tokens for passthrough.
    AlreadyCompact(Vec<String>),
    /// Raw output on purpose — store original tokens for passthrough.
    RawByDesign(Vec<String>),
    /// No rule matched. Carries no payload: callers that reach this branch
    /// return `Unhandled` immediately without inspecting the tokens.
    NoMatch,
}

/// Classify a tokenized single (non-compound) command segment.
fn classify_segment(tokens: &[&str]) -> CommandClassification {
    if is_segment_ack(tokens) {
        return CommandClassification::AlreadyCompact;
    }
    match try_rewrite(tokens) {
        Some(r) => CommandClassification::Rewritten(r.tokens.join(" ")),
        None if is_raw_by_design(tokens) => CommandClassification::RawByDesign,
        None => CommandClassification::Unhandled,
    }
}

/// Classify a tokenized segment, returning the fine-grained `SegmentClassification`.
///
/// The `owned: Vec<String>` clone is deferred to the branches that actually need
/// it (`AlreadyCompact`). On the hot `Rewritten` path the engine already returns
/// its own token vector, so no additional clone is required. `NoMatch` carries no
/// payload because all call sites return `Unhandled` immediately on that branch.
fn classify_segment_fine(tokens: &[&str]) -> SegmentClassification {
    if is_segment_ack(tokens) {
        return SegmentClassification::AlreadyCompact(
            tokens.iter().map(|s| s.to_string()).collect(),
        );
    }
    match try_rewrite(tokens) {
        Some(r) => SegmentClassification::Rewritten(r.tokens),
        None if is_raw_by_design(tokens) => {
            SegmentClassification::RawByDesign(tokens.iter().map(|s| s.to_string()).collect())
        }
        None => SegmentClassification::NoMatch,
    }
}

/// Per-segment classification tuple used in `classify_compound`.
///
/// Carries the segment classification, the trailing operator, and a reference
/// to the stripped redirects so they can be spliced back in Pass 3.
type ClassifiedSegment<'a> = (SegmentClassification, Option<CompoundOp>, &'a [String]);

/// Classify a compound command (segments connected by `&&`, `||`, `;`, `|`).
///
/// Rules (per AD-RW-2):
/// - Any `NoMatch` segment → `Unhandled` (a compression gap exists).
/// - Any `Rewritten` segment → `Rewritten(reconstructed)`.
/// - Else any `RawByDesign` segment → `RawByDesign`.
/// - All `AlreadyCompact` → `AlreadyCompact`.
///
/// Pipe policy (mirrors `try_rewrite_compound_pipe`): only the first segment
/// of a pipe expression is classified for rewriting. Subsequent pipe stages
/// are left unchanged. This prevents wrapping `git diff | less` into
/// `skim git diff | skim less`.
///
/// Implementation uses a three-pass approach to eliminate mutable flags:
/// 1. Classify every segment into a `Vec<SegmentClassification>`.
/// 2. Early-return `Unhandled` if any segment is `NoMatch`.
/// 3. Reconstruct the compound string from all classified segments.
fn classify_compound(segments: &[CommandSegment]) -> CommandClassification {
    if segments.is_empty() {
        return CommandClassification::Unhandled;
    }

    if has_pipe_operator(segments) {
        return classify_compound_pipe(segments);
    }

    // Pass 1: classify all segments.
    // The tuple carries `stripped_redirects` so Pass 3 can splice them back
    // into the reconstructed command string (Issue #2 / AD-RW-2).
    let classified: Vec<ClassifiedSegment<'_>> = segments
        .iter()
        .map(|seg| {
            let token_refs: Vec<&str> = seg.tokens.iter().map(|s| s.as_str()).collect();
            (
                classify_segment_fine(&token_refs),
                seg.trailing_operator,
                seg.stripped_redirects.as_slice(),
            )
        })
        .collect();

    // Pass 2: early-exit on any NoMatch.
    if classified
        .iter()
        .any(|(c, _, _)| matches!(c, SegmentClassification::NoMatch))
    {
        return CommandClassification::Unhandled;
    }

    // Pass 3: reconstruct compound string; track whether any segment rewrote.
    let any_rewritten = classified
        .iter()
        .any(|(c, _, _)| matches!(c, SegmentClassification::Rewritten(_)));

    if !any_rewritten {
        let any_raw = classified
            .iter()
            .any(|(c, _, _)| matches!(c, SegmentClassification::RawByDesign(_)));
        return if any_raw {
            CommandClassification::RawByDesign
        } else {
            CommandClassification::AlreadyCompact
        };
    }

    let mut parts: Vec<String> = Vec::new();
    for (classification, op, redirects) in classified {
        let segment_text = match classification {
            SegmentClassification::Rewritten(mut tokens)
            | SegmentClassification::AlreadyCompact(mut tokens)
            | SegmentClassification::RawByDesign(mut tokens) => {
                // Splice stripped redirects back so they are not silently lost.
                // Mirrors the pattern in `try_rewrite_compound` / compound.rs.
                // SEE: AD-RW-2 (Issue #2).
                splice_redirects_back(&mut tokens, redirects);
                tokens.join(" ")
            }
            // NoMatch is unreachable here: Pass 2 already returned Unhandled if
            // any segment was NoMatch. Kept for exhaustiveness.
            SegmentClassification::NoMatch => unreachable!("NoMatch filtered in Pass 2"),
        };
        parts.push(segment_text);
        if let Some(op) = op {
            parts.push(op.as_str().to_string());
        }
    }

    CommandClassification::Rewritten(parts.join(" "))
}

/// Classify a pipe expression.
///
/// Most pipe shapes are left unclassified (`Unhandled`) because compressing the
/// producer silently changes what downstream consumers (`grep`, `wc`, `head`) see
/// (#317, user-approved). The sole exception is the bare `| cat` shape (AD-RW-2):
/// exactly two segments with bare `cat` as the consumer and no redirects anywhere.
/// That shape is classified the same way `try_rewrite_compound` handles it — by
/// reusing [`is_bare_cat_pipeline`] — so the two surfaces cannot drift.
///
/// For all other pipes the first segment is inspected only to distinguish
/// "already optimal" (`AlreadyCompact`) from a genuine compression gap
/// (`Unhandled`).
fn classify_compound_pipe(segments: &[CommandSegment]) -> CommandClassification {
    let Some(first) = segments.first() else {
        return CommandClassification::Unhandled;
    };

    // AD-RW-2: bare `| cat` is the one pipeline shape the rewrite engine handles.
    // Delegate to `is_bare_cat_pipeline` (the same predicate `try_rewrite_compound`
    // uses) so classify_command and the hook surface cannot drift independently.
    if is_bare_cat_pipeline(segments) {
        let token_refs: Vec<&str> = first.tokens.iter().map(|s| s.as_str()).collect();
        return match classify_segment_fine(&token_refs) {
            SegmentClassification::Rewritten(tokens) => {
                // Reconstruct the full pipeline: <rewritten_source> | cat
                CommandClassification::Rewritten(format!("{} | cat", tokens.join(" ")))
            }
            SegmentClassification::AlreadyCompact(_) => CommandClassification::AlreadyCompact,
            SegmentClassification::RawByDesign(_) => CommandClassification::RawByDesign,
            SegmentClassification::NoMatch => CommandClassification::Unhandled,
        };
    }

    let token_refs: Vec<&str> = first.tokens.iter().map(|s| s.as_str()).collect();
    if is_segment_ack(&token_refs) {
        CommandClassification::AlreadyCompact
    } else {
        CommandClassification::Unhandled
    }
}

// ============================================================================
// Entry point
// ============================================================================

/// Run the `rewrite` subcommand. Returns the process exit code.
///
/// Exit code semantics (AD-RW-3):
/// - 0: rewrite found (printed to stdout), or AlreadyCompact (original printed to stdout)
/// - 1: no rewrite match (Unhandled) or invalid input
///
/// Control flow shape:
/// 1. `--help` / `--hook` are handled before touching tokens.
/// 2. `collect_input_tokens` reads from positional args or stdin.
/// 3. `run_classify_and_emit` classifies once and dispatches on the tri-state.
pub(crate) fn run(
    args: &[String],
    analytics: &crate::analytics::AnalyticsConfig,
) -> anyhow::Result<ExitCode> {
    // Handle --help / -h
    //
    // `-h` is only treated as a help request when it appears before any
    // positional (non-flag) token.  Once a positional token is seen the
    // remaining tokens belong to the command being rewritten — e.g.
    // `skim rewrite --suggest psql -h localhost` must NOT print help.
    {
        let mut saw_positional = false;
        let mut want_help = false;
        for a in args {
            match a.as_str() {
                "--help" => {
                    want_help = true;
                    break;
                }
                "-h" if !saw_positional => {
                    want_help = true;
                    break;
                }
                // Known rewrite own-flags that take no value — skip them.
                "--suggest" | "--hook" => {}
                // Any other non-flag token is a positional (the start of the
                // command being rewritten).
                s if !s.starts_with('-') => {
                    saw_positional = true;
                }
                _ => {}
            }
        }
        if want_help {
            print_help();
            return Ok(ExitCode::SUCCESS);
        }
    }

    // Hook mode: run as agent PreToolUse hook (#44)
    if args.iter().any(|a| a == "--hook") {
        let Some(agent) = parse_agent_flag(args) else {
            crate::cmd::hook_log::log_hook_warning("hook call declined: invalid --agent value");
            return Ok(ExitCode::SUCCESS);
        };
        return Ok(run_hook_mode(agent, analytics.enabled));
    }

    let suggest_mode = args.first().is_some_and(|a| a == "--suggest");
    let positional_start = if suggest_mode { 1 } else { 0 };
    let positional_args: Vec<&str> = args[positional_start..]
        .iter()
        .map(|s| s.as_str())
        .collect();

    // Round-trip safety (#317, Fix C — CLI path): check the raw command string
    // BEFORE `collect_input_tokens` flattens it via `split_whitespace`.
    //
    // `collect_input_tokens` uses `flat_map(|s| s.split_whitespace())`, which
    // treats an interior `\n` as ordinary whitespace and merges two shell
    // statements into one token list. By the time `run_classify_and_emit` runs
    // `tokens.join(" ")`, the newline is already gone — so the existing
    // `rewrite_would_corrupt` guard never sees it and happily rewrites the
    // corrupt merged command.
    //
    // Fix: join `positional_args` first (preserving the raw newline), run
    // `command_needs_passthrough` (which trims trailing whitespace so a lone
    // trailing `\n` does NOT bail), and bail before tokenization when the raw
    // command contains an interior newline or other corruption trigger.
    //
    // `positional_args.join(" ")` is correct for both shell invocation shapes:
    //   `skim rewrite 'git log\nprintf done'`  → one arg with interior `\n` → bail ✓
    //   `skim rewrite ls -la dir`              → multiple args, no `\n` → proceeds ✓
    if !positional_args.is_empty() {
        let raw = positional_args.join(" ");
        if command_needs_passthrough(&raw) {
            return emit_result(suggest_mode, &raw, None, false);
        }
    }

    let tokens = match collect_input_tokens(&positional_args)? {
        Some(t) => t,
        None => return emit_result(suggest_mode, "", None, false),
    };

    run_classify_and_emit(suggest_mode, &tokens)
}

/// Collect command tokens from positional args or a single stdin line.
///
/// Returns `Ok(None)` when there is nothing to classify (empty input or
/// interactive stdin), and `Ok(Some(tokens))` otherwise.
///
/// # Design decision (2026-04-11, AD-RW-13)
/// Positional args are flattened via `split_whitespace` so that both shell
/// invocation shapes produce the same token sequence:
///
/// - `skim rewrite prettier --check src/`       → 3 args → 3 tokens
/// - `skim rewrite 'prettier --check src/'`     → 1 arg  → 3 tokens
///
/// Without the flatten, the second form would classify as a single-token
/// command `"prettier --check src/"` which matches no rule and no ACK prefix,
/// silently returning `Unhandled` (observed as empty stdout with exit 1 in
/// user-facing scenarios). The flatten is safe because shell-level argument
/// splitting removes whitespace at token boundaries — any whitespace inside
/// a single arg is present either because the user quoted a whole command
/// string (the intended case) or because the user quoted a value containing
/// whitespace (e.g., `--format='%H %s'`). The second case is rare in
/// rewrite-triggering commands and the passthrough path still handles it
/// downstream.
pub(super) fn collect_input_tokens(
    positional_args: &[&str],
) -> anyhow::Result<Option<Vec<String>>> {
    if positional_args.is_empty() {
        // Try reading from stdin if it's piped
        if io::stdin().is_terminal() {
            return Ok(None);
        }
        // read_line + take(4096) reads at most 4096 bytes — one line, or the
        // first 4096 bytes if no newline appears.  Rewrite commands are short
        // shell strings, so this limit is generous.
        let mut line = String::new();
        io::BufReader::new(io::stdin().lock().take(4096)).read_line(&mut line)?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        return Ok(Some(trimmed.split_whitespace().map(String::from).collect()));
    }
    let tokens: Vec<String> = positional_args
        .iter()
        .flat_map(|s| s.split_whitespace())
        .map(String::from)
        .collect();
    if tokens.is_empty() {
        return Ok(None);
    }
    Ok(Some(tokens))
}

/// Classify `tokens` and emit the result.
///
/// This is the single dispatch point after input collection. It handles the
/// three branches (simple / compound-bail / compound-match) uniformly via
/// `emit_result` / `emit_rewrite_result`.
///
/// For compound commands (`&&`, `||`, `;`, `|`), the CLI uses
/// `try_rewrite_compound` semantics (any-match wins, leaving unmatched
/// segments as-is), which is distinct from `classify_command` used by
/// `discover` for per-segment gap detection.
///
/// # DESIGN NOTE — intentional CLI / discover split
///
/// The CLI (`rewrite` subcommand) deliberately uses `try_rewrite_compound`
/// (binary match/no-match) for compound commands rather than the tri-state
/// `classify_command`. Reasons:
///
/// 1. **User-visible output contract**: the CLI prints either a rewritten
///    command or exits 1. A third "AlreadyCompact" state would change the
///    contract for users who rely on exit codes in shell scripts.
/// 2. **`classify_command` is discover-only**: it was introduced to give
///    `discover` fine-grained gap detection (AD-RW-2). Its `AlreadyCompact`
///    variant has no meaningful mapping to CLI exit codes.
///
/// If the CLI contract is ever extended (e.g. exit code 2 for AlreadyCompact),
/// this function can be migrated to `classify_command` and the simple-command
/// fast-path below already uses it implicitly via `is_segment_ack`.
fn run_classify_and_emit(suggest_mode: bool, tokens: &[String]) -> anyhow::Result<ExitCode> {
    let original = tokens.join(" ");

    // Round-trip safety (#317): never emit a rewrite for syntax the pipeline
    // cannot reconstruct byte-faithfully. Interior newlines are already filtered
    // upstream by `command_needs_passthrough`; this guard catches heredocs, command
    // substitutions, unmatched quotes, and redirect hazards that survive tokenization.
    if rewrite_would_corrupt(&original) {
        return emit_result(suggest_mode, &original, None, false);
    }

    // Fast path: if no compound operator chars are present, use classify_command
    // which also handles the AlreadyCompact case (AD-RW-3).
    if !has_compound_operators(&original) {
        let token_refs: Vec<&str> = tokens.iter().map(|s| s.as_str()).collect();

        // Check AlreadyCompact first (acknowledged-compact commands, AD-RW-2/AD-RW-3).
        if is_segment_ack(&token_refs) {
            if suggest_mode {
                // AlreadyCompact is not a rewrite match — report as no-match in suggest.
                print_suggest(&original, None, false);
                return Ok(ExitCode::SUCCESS);
            }
            // AD-RW-3: print original command unchanged, exit 0.
            println!("{original}");
            return Ok(ExitCode::SUCCESS);
        }

        // Normal rewrite path — uses the real RewriteResult (with correct category).
        let result = try_rewrite(&token_refs);
        return emit_rewrite_result(suggest_mode, &original, result.as_ref(), false);
    }

    // Compound commands: use original try_rewrite_compound semantics (any match wins).
    // AlreadyCompact detection for compound commands is provided by classify_command
    // for discover purposes, not for the CLI rewrite subcommand.
    match split_compound(&original) {
        CompoundSplitResult::Bail => emit_result(suggest_mode, &original, None, false),
        CompoundSplitResult::Simple(simple_tokens) => {
            let token_refs: Vec<&str> = simple_tokens.iter().map(|s| s.as_str()).collect();
            let result = try_rewrite(&token_refs);
            emit_rewrite_result(suggest_mode, &original, result.as_ref(), false)
        }
        CompoundSplitResult::Compound(segments) => {
            let result = try_rewrite_compound(&segments);
            emit_rewrite_result(suggest_mode, &original, result.as_ref(), true)
        }
    }
}

/// Emit the final result of a rewrite attempt.
///
/// In suggest mode, always prints JSON and returns SUCCESS.
/// In normal mode, prints the rewritten command on match (SUCCESS) or
/// returns FAILURE silently on no match.
fn emit_result(
    suggest_mode: bool,
    original: &str,
    result: Option<(&str, RewriteCategory)>,
    compound: bool,
) -> anyhow::Result<ExitCode> {
    if suggest_mode {
        print_suggest(original, result, compound);
        return Ok(ExitCode::SUCCESS);
    }
    match result {
        Some((rewritten, _)) => {
            println!("{rewritten}");
            Ok(ExitCode::SUCCESS)
        }
        None => Ok(ExitCode::FAILURE),
    }
}

/// Convert a `RewriteResult` into the final output via `emit_result`.
fn emit_rewrite_result(
    suggest_mode: bool,
    original: &str,
    result: Option<&RewriteResult>,
    compound: bool,
) -> anyhow::Result<ExitCode> {
    let rewritten = result.map(|r| r.tokens.join(" "));
    let match_info = result
        .zip(rewritten.as_ref())
        .map(|(r, s)| (s.as_str(), r.category));
    emit_result(suggest_mode, original, match_info, compound)
}

#[cfg(test)]
mod tests;
