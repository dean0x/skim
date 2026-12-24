//! Core rewrite algorithm — table matching and custom handlers.

use super::handlers::{try_rewrite_cat, try_rewrite_head, try_rewrite_tail};
use super::rules;
use super::types::{AFTER_RUN_ONLY, BEFORE_RUN_ONLY_FLAGS, RewriteResult};
use crate::output::REWRITE_ORIGIN_ENV;
use crate::runner::VIA_NPX_FLAG;

/// Return true if any token in `middle` matches a skip-flag prefix.
///
/// Uses strict matching: `arg == flag` or `arg` starts with `flag=`.
/// Prevents loose `starts_with` from eating flags like `--staged` when
/// matching against `--stat`.  SEE: AD-RW-1.
fn should_skip_by_flag(middle: &[&str], skip_prefixes: &[&str]) -> bool {
    if skip_prefixes.is_empty() {
        return false;
    }
    middle.iter().any(|arg| {
        skip_prefixes.iter().any(|flag| {
            *arg == *flag
                || (arg.starts_with(flag) && arg.as_bytes().get(flag.len()) == Some(&b'='))
        })
    })
}

/// Return `true` when a rewrite to `rewrite_to` sends the command through a tool
/// whose output skim must mask.
///
/// `skim env` and `skim printenv` mask variable values: those two names are
/// exactly [`crate::cmd::redaction_is_mandatory`]. `skim curl` masks the auth
/// headers it prints, and that masking runs only inside `skim curl`, so curl is
/// added here and not to `redaction_is_mandatory`, which also gates the raw-serve
/// paths for `env`.
pub(super) fn rewrites_to_masking_tool(rewrite_to: &[&str]) -> bool {
    matches!(
        rewrite_to,
        ["skim", tool] if crate::cmd::redaction_is_mandatory(tool) || *tool == "curl"
    )
}

/// Attempt to rewrite a tokenized command. Returns `Some(RewriteResult)` on
/// match, `None` if no rewrite applies.
///
/// # Algorithm
///
/// Performs an env-var strip, a cargo-toolchain bail, and a separator split,
/// then walks the rule table once.  When a skip flag fires on a rule, iteration
/// continues (not returns) — but if a LATER rule then matches, the skipped
/// more-specific rule suppresses the rewrite (returns `None`).  This keeps
/// "specific rule said no" authoritative over broader catch-alls.
///
/// A rewrite, from a rule or from a `cat`/`head`/`tail` handler, is returned
/// only when its program resolves (Step 2b, see
/// [`target_program_is_unresolvable`]).
pub(super) fn try_rewrite(tokens: &[&str]) -> Option<RewriteResult> {
    try_rewrite_for(tokens, Purpose::BeforeRun)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    BeforeRun,
    AfterRun,
}

pub(super) fn try_rewrite_for(tokens: &[&str], purpose: Purpose) -> Option<RewriteResult> {
    if tokens.is_empty() {
        return None;
    }

    // Step 1: Strip leading env vars
    let env_split = strip_env_vars(tokens);
    let env_vars = &tokens[..env_split];
    let command_tokens = &tokens[env_split..];

    if command_tokens.is_empty() {
        return None;
    }

    // Step 1b: Honor SKIM_PASSTHROUGH=<truthy> as a command prefix.
    //
    // When an agent runs `SKIM_PASSTHROUGH=1 gh pr list`, the hook rewrites
    // its own env but the child inherits that env var. The env-prefix form
    // lets callers bypass rewriting for a single invocation without setting
    // or unsetting the global env, which is useful in scripts. SEE: AD-RW-14.
    if env_vars_contain_passthrough(env_vars) {
        return None;
    }

    // Step 2: Bail on a rustup toolchain override (`cargo +nightly test`).
    //
    // rustup accepts `+toolchain` only as cargo's first argument, and no rewrite
    // can put it back there: the rule table keys on the subcommand. After the
    // subcommand, `cargo test` treats it as a test filter, not a toolchain.
    // Leave the command as typed.
    if has_cargo_toolchain_override(command_tokens) {
        return None;
    }

    // Step 3: Split at `--` separator
    let sep_pos = split_at_separator(command_tokens);
    let before_sep = &command_tokens[..sep_pos];
    let separator_and_after = &command_tokens[sep_pos..];

    let mut skipped = false;

    for rule in rules::all_rules() {
        // --- Primary match path: strict prefix match (fast path) ---
        let strict_match = before_sep.len() >= rule.prefix.len()
            && before_sep[..rule.prefix.len()] == *rule.prefix;

        // --- Secondary match path: global-flag-aware match ---
        //
        // When a rule has `global_value_flags`, also try matching `prefix[0]`
        // at position 0, then skipping global flags in the remaining tokens to
        // find the subcommand.  This handles `kubectl -n ns get pods` where
        // global flags appear between the binary name and the subcommand.
        //
        // Only attempted when strict_match fails AND global_value_flags is non-empty,
        // so it adds zero overhead to rules that don't use it.
        let global_middle: Option<&[&str]>;
        let matched = if strict_match {
            global_middle = None;
            true
        } else if !rule.global_value_flags.is_empty()
            && !rule.prefix.is_empty()
            && !before_sep.is_empty()
            && before_sep[0] == rule.prefix[0]
        {
            // Skip global value flags starting from position 1 to find the subcommand.
            let skip = find_subcommand_in_tokens(&before_sep[1..], rule.global_value_flags);
            let sub_start = 1 + skip;
            let remaining = &before_sep[sub_start..];
            // Check that the remaining prefix elements (all except prefix[0])
            // match at the subcommand position.
            let suffix_prefix = &rule.prefix[1..];
            if remaining.len() >= suffix_prefix.len()
                && remaining[..suffix_prefix.len()] == *suffix_prefix
            {
                global_middle = Some(&remaining[suffix_prefix.len()..]);
                true
            } else {
                global_middle = None;
                false
            }
        } else {
            global_middle = None;
            false
        };

        if !matched {
            continue;
        }

        // `middle` is the tokens after the prefix match (used for skip checks).
        let middle: &[&str] = if strict_match {
            &before_sep[rule.prefix.len()..]
        } else {
            global_middle.unwrap_or(&[])
        };

        let mut flags = rule
            .skip_if_flag_prefix
            .splitn(2, |flag| *flag == BEFORE_RUN_ONLY_FLAGS);
        let all_surfaces = flags.next().unwrap_or_default();
        let before_run_only = flags.next().unwrap_or_default();
        if purpose == Purpose::BeforeRun
            && (all_surfaces.first() == Some(&AFTER_RUN_ONLY)
                || should_skip_by_flag(middle, before_run_only)
                || !allows_before_run(rule.prefix, middle))
        {
            // A narrower match that refuses the command blocks every fallback.
            return None;
        }
        if should_skip_by_flag(middle, all_surfaces) {
            // Skip this rule but continue iterating so a catch-all rule can
            // still report its pipe_excluded value (AD-RW-2 asymmetry).
            skipped = true;
            continue;
        }

        // Guard: skip when the rule requires no `=`-containing middle tokens
        // but at least one is present.  This prevents `env LANG=C sort` from
        // being rewritten to `skim env LANG=C sort`, which breaks semantics
        // because the `VAR=val` tokens are env-var assignments for the child
        // command, not skim-processable output.
        if rule.skip_if_middle_contains_eq && middle.iter().any(|t| t.contains('=')) {
            skipped = true;
            continue;
        }

        // Guard: `env PROGRAM ARGS` starts a program, so its output is not an
        // env listing (#758).
        if rule.prefix == ["env"] && crate::cmd::env_surely_starts_program(&command_tokens[1..]) {
            skipped = true;
            continue;
        }

        // Fix 4: require_flag guard — at least one of the required flags must
        // be present somewhere after the prefix.  Used to distinguish
        // `psql -c "SQL"` (batch, safe to rewrite) from `psql -h host -d db`
        // (interactive, must not rewrite).
        //
        // Uses `super::arg_matches_flag` so both the exact form (`-c`) and the
        // `--flag=value` equals form (`--command='SELECT 1'`) are recognised.
        // This closes the consistency-5 gap where the wrapper surface accepted
        // `--command='SELECT 1'` via `starts_with` while the rewrite surface
        // only accepted it as exact-token `--command`.
        if !rule.require_flag.is_empty() {
            let all_tokens_after_cmd = if strict_match {
                middle
            } else {
                // For global-flag-aware matches, search in the full set of
                // tokens after prefix[0] so flags before the subcommand are
                // also considered.
                &before_sep[1..]
            };
            let has_required = all_tokens_after_cmd.iter().any(|&tok| {
                rule.require_flag
                    .iter()
                    .any(|&f| super::arg_matches_flag(tok, f))
            });
            if !has_required {
                skipped = true;
                continue;
            }
        }

        if skipped {
            // A more-specific rule was skipped by its flag — no rewrite.
            return None;
        }

        // Step 2b: the rule fires only for a program skim can spawn.
        if target_program_is_unresolvable(command_tokens) {
            return None;
        }

        // Normal match — build rewrite output.
        // For global-flag matches, preserve the original token order so that
        // global flags remain in the output (e.g. `kubectl -n ns get pods`
        // → `skim kubectl -n ns get pods`).
        let npx_tool = rules::npx_local_tool(rule.prefix);
        let output: Vec<String> = if strict_match {
            // An `npx <tool>` rule that starts the project's own copy puts
            // `--via-npx` after every word it rewrites to, so a permission rule
            // on `skim prettier --write` or `skim biome check` keeps matching,
            // and before the user's arguments. Dispatch accepts the flag at
            // exactly this position (`rules::npx_flag_tails`). No npx rule has
            // global value flags, so the other branch never carries the flag.
            env_vars
                .iter()
                .chain(rule.rewrite_to.iter())
                .map(|s| s.to_string())
                .chain(npx_tool.map(|_| VIA_NPX_FLAG.to_string()))
                .chain(
                    middle
                        .iter()
                        .chain(separator_and_after.iter())
                        .map(|s| s.to_string()),
                )
                .collect()
        } else {
            // Global-flag match: emit rewrite_to[0] (the `skim` token) +
            // all original tokens (binary name + global flags + subcommand +
            // subcommand args) so that global flags are preserved in their
            // original positions.
            env_vars
                .iter()
                .map(|s| s.to_string())
                .chain(std::iter::once(rule.rewrite_to[0].to_string()))
                // Emit the full original before_sep: binary name, global flags,
                // subcommand, and any remaining args.
                .chain(before_sep.iter().map(|s| s.to_string()))
                .chain(separator_and_after.iter().map(|s| s.to_string()))
                .collect()
        };

        return Some(RewriteResult {
            tokens: output,
            category: rule.category,
            masks_output: rewrites_to_masking_tool(rule.rewrite_to),
            matched_prefix: Some(rule.prefix),
            npx_tool,
        });
    }

    // No rule matched — fall through to custom handlers for cat/head/tail.
    let rewrite = try_custom_handlers(env_vars, command_tokens)?;

    // Step 2b: a handler rewrite stands only for a program skim can spawn.
    if target_program_is_unresolvable(command_tokens) {
        return None;
    }

    Some(rewrite)
}

/// Rules with a positional condition cannot use the flag skip list.
fn allows_before_run(prefix: &[&str], tail: &[&str]) -> bool {
    match prefix {
        ["aws"] => aws_reads_only(tail),
        ["gh", "api"] => gh_api_reads_only(tail),
        ["curl"] => curl_reads_only(tail),
        ["biome"] | ["npx", "biome"] => tail.first().is_some_and(|subcommand| {
            crate::cmd::lint::biome::PARSED_SUBCOMMANDS.contains(subcommand)
        }),
        ["cargo", "audit"] | ["npm", "audit"] => !tail.contains(&"fix"),
        _ => true,
    }
}

/// Find the AWS operation only after a known set of global options.
/// A `get-` operation with a positional argument writes that local file, as in
/// `s3api get-object --bucket b --key k FILE`.
fn aws_reads_only(tail: &[&str]) -> bool {
    const VALUE_FLAGS: &[&str] = &[
        "--profile",
        "--region",
        "--output",
        "--query",
        "--endpoint-url",
    ];
    const SWITCHES: &[&str] = &["--no-cli-pager", "--no-paginate", "--debug"];

    let mut args = tail.iter().copied();
    for _ in 0..tail.len() {
        let Some(arg) = args.next() else {
            return false;
        };
        if !arg.starts_with('-') {
            let Some(verb) = args.next() else {
                return false;
            };
            return match (arg, verb) {
                ("s3", "ls") => true,
                (_, verb) if verb.starts_with("get-") => {
                    verb.len() > "get-".len() && !has_positional(&tail[tail.len() - args.len()..])
                }
                _ => ["describe-", "list-"]
                    .iter()
                    .any(|read| verb.starts_with(read) && verb.len() > read.len()),
            };
        }
        if let Some((flag, value)) = arg.split_once('=') {
            if !VALUE_FLAGS.contains(&flag) || value.is_empty() {
                return false;
            }
        } else if VALUE_FLAGS.contains(&arg) {
            if args.next().is_none_or(|value| value.starts_with('-')) {
                return false;
            }
        } else if !SWITCHES.contains(&arg) {
            return false;
        }
    }
    false
}

/// Whether a word is neither an option nor the first value of an option.
/// An AWS switch is `--debug` or starts with `--no-`; it takes no value.
fn has_positional(args: &[&str]) -> bool {
    let takes_value = |arg: &str| {
        arg.starts_with('-') && !arg.contains('=') && !arg.starts_with("--no-") && arg != "--debug"
    };
    args.iter().enumerate().any(|(index, arg)| {
        !arg.starts_with('-')
            && !index
                .checked_sub(1)
                .is_some_and(|before| takes_value(args[before]))
    })
}

/// Decline a `curl` command that sends data, selects a method or writes a file.
/// The value of a short option can be in the same word (`-XDELETE`), so any
/// such letter in a short word counts. A long option counts with each suffix
/// (`--data-raw`) and as the short form that curl accepts (`--req`).
/// An error costs only compression.
fn curl_reads_only(tail: &[&str]) -> bool {
    const LONG: &[&str] = &[
        "--alt-svc",
        "--config",
        "--cookie-jar",
        "--data",
        "--dump-header",
        "--etag-save",
        "--form",
        "--hsts",
        "--json",
        "--libcurl",
        "--mail",
        "--output",
        "--postquote",
        "--prequote",
        "--quote",
        "--remote-name",
        "--request",
        "--ssl-sessions",
        "--stderr",
        "--trace",
        "--upload-file",
    ];
    !tail.iter().any(|arg| match arg.strip_prefix("--") {
        Some(_) => LONG
            .iter()
            .any(|flag| arg.starts_with(flag) || flag.starts_with(arg)),
        None => arg.strip_prefix('-').is_some_and(|short| {
            short.contains(['c', 'd', 'D', 'F', 'J', 'K', 'o', 'O', 'Q', 'T', 'X'])
        }),
    })
}

fn gh_api_reads_only(tail: &[&str]) -> bool {
    for (index, arg) in tail.iter().enumerate() {
        // A standalone -X is handled below. Decline a short cluster if it
        // can select a method or supply a field.
        let short_write_flag = arg.strip_prefix('-').is_some_and(|short| {
            !short.starts_with(['-', 'X'])
                && short.bytes().any(|byte| matches!(byte, b'X' | b'f' | b'F'))
        });
        if short_write_flag || should_skip_by_flag(&[arg], &["--field", "--raw-field", "--input"]) {
            return false;
        }
        let method = match *arg {
            "-X" | "--method" => Some(tail.get(index + 1).copied().unwrap_or_default()),
            _ => arg
                .strip_prefix("--method=")
                .or_else(|| arg.strip_prefix("-X")),
        };
        if method.is_some_and(|method| method != "GET") {
            return false;
        }
    }
    true
}

/// Skip global flags in a token slice to find the subcommand index.
///
/// Returns the index (within `tokens`) of the first non-flag token.  Tokens
/// listed in `value_flags` are treated as value-consuming: the flag and the
/// immediately following token are both skipped.  Tokens that start with `--`
/// and contain `=` are treated as self-contained `--flag=value` tokens and
/// skipped without consuming an extra token.  All other flag tokens (start
/// with `-`) are skipped as boolean flags.
///
/// Used for global-flag-aware rewrite matching (Fix 3, rules with
/// `global_value_flags`).
fn find_subcommand_in_tokens(tokens: &[&str], value_flags: &[&str]) -> usize {
    let mut idx = 0;
    while idx < tokens.len() {
        let tok = tokens[idx];
        // Self-contained `--flag=value` form — skip, no extra token.
        if tok.starts_with("--") && tok.contains('=') {
            idx += 1;
            continue;
        }
        // Value-consuming flag — skip flag + following value token.
        if value_flags.contains(&tok) {
            idx += 2;
            continue;
        }
        // Boolean flag — skip without consuming a value.
        if tok.starts_with('-') {
            idx += 1;
            continue;
        }
        // Non-flag token: this is the subcommand position.
        return idx;
    }
    tokens.len()
}

/// Return `true` if any env-var token is `SKIM_PASSTHROUGH` with a truthy value.
///
/// Delegates to [`crate::cmd::check_passthrough_str`] for the truthy check
/// so the definition of "truthy" stays in one place.  SEE: AD-RW-14.
fn env_vars_contain_passthrough(env_vars: &[&str]) -> bool {
    env_vars.iter().any(|token| {
        token
            .strip_prefix("SKIM_PASSTHROUGH=")
            .map(crate::cmd::check_passthrough_str)
            .unwrap_or(false)
    })
}

/// Return the index of the first non-env-var token.
///
/// Env vars match pattern: contains `=` and everything before `=` is
/// `[A-Z0-9_]+` (all uppercase letters, digits, underscores).
/// Callers can slice `tokens[..index]` for env vars and `tokens[index..]`
/// for the command, avoiding a Vec allocation.
pub(super) fn strip_env_vars(tokens: &[&str]) -> usize {
    let mut count = 0;

    for token in tokens {
        if let Some(eq_pos) = token.find('=') {
            let key = &token[..eq_pos];
            if !key.is_empty()
                && key
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            {
                count += 1;
                continue;
            }
        }
        break;
    }

    count
}

/// Step 2b: return `true` when the program `command_tokens` would run cannot be
/// resolved, so the rewrite must be dropped.
///
/// # Why a rewrite needs a resolvable program
///
/// Every rewrite replaces the program the shell would have run with
/// `skim <program> …`, and skim then spawns `<program>` itself through
/// `std::process::Command`.  When nothing on PATH answers to that name the
/// rewritten command cannot run at all, so the rewrite does not degrade the
/// reader's view — it destroys the answer.  Measured on the host that motivated
/// this bail, where Claude Code supplies `rg` as a shell FUNCTION with no `rg`
/// binary anywhere: `rg -n 'fn main' crates/` returns 20711 bytes and exit 0,
/// while the rewrite `skim rg -n 'fn main' crates/` returns 0 bytes and exit 1 —
/// and exit 1 is also ripgrep's own no-matches code, so "your search tool is
/// missing" is indistinguishable from "your pattern matched nothing".  #317
/// requires byte-faithful reconstruction or a bail, so bail: the real command
/// runs untouched, at the cost of compression for this shape — which for a
/// byte-faithful RawPassthrough tool like `rg` is measured at exactly zero
/// (458 B in, 458 B out, identical sha256; ADR-009).  SEE: PF-038.
///
/// # Where it runs
///
/// Global in effect, at the two points where `try_rewrite` has produced a
/// rewrite: after a rule matches, and after a `cat`/`head`/`tail` handler
/// accepts.  It is program-agnostic — it asks nothing about which rule fired,
/// only whether the token the shell would have executed is spawnable — and
/// `RewriteRule` structurally cannot express it: every one of its fields is a
/// compile-time constant (`&'static [&'static str]`, `bool`, or a `Copy` enum),
/// so no rule can carry a runtime probe.
///
/// It runs ONLY after a match, and never on the raw first token of an arbitrary
/// command.  Rule matching compares the first token exactly, so the token probed
/// is always a rule head or a handler name: a bare name searched on `PATH`, or
/// the cwd-relative `./gradlew` / `./mvnw`.  The probe therefore stats
/// `<PATH dir>/<known name>` or a wrapper script in the working directory, and
/// never a path the command text chose; it also leaves the process-wide verdict
/// cache with a closed key set.  A command no rule or handler rewrites is
/// returned as `None` without touching the filesystem.  Callers pass the tokens
/// after the env-var strip, so the probe sees the COMMAND token and not a leading
/// `VAR=value` assignment, which would be unresolvable for every env-prefixed
/// command.
///
/// `command_tokens[0]` is both the program the shell would have executed and the
/// program skim spawns after a rewrite, so it is the only token whose
/// resolvability the decision depends on.  An empty slice is not "unresolvable":
/// [`try_rewrite`] has already returned for that case, and answering "no bail"
/// keeps this predicate total rather than panicking on an index.
fn target_program_is_unresolvable(command_tokens: &[&str]) -> bool {
    command_tokens
        .first()
        .is_some_and(|program| !target_program_resolves(program))
}

/// Resolvability verdict consumed by [`try_rewrite`]'s Step 2b bail.
///
/// See [`crate::runner::program_resolves`] for what this question does and does
/// not answer — in short, "would `Command::new(p)` find it?", never "would the
/// shell run something for `p`?".
#[cfg(not(test))]
fn target_program_resolves(program: &str) -> bool {
    crate::runner::program_resolves(program)
}

/// Unit-test form of [`target_program_resolves`]: honours
/// [`RESOLVER_OVERRIDE`], and assumes the program resolves when none is set.
#[cfg(test)]
fn target_program_resolves(program: &str) -> bool {
    RESOLVER_OVERRIDE.get().is_none_or(|probe| probe(program))
}

/// The Step 2b resolvability probe a test installs into [`RESOLVER_OVERRIDE`].
///
/// Named rather than spelled inline at the `Cell` so the override reads as
/// `Option<ResolverProbe>` — a probe, or the default verdict — and so the
/// nested pointer type stays under `clippy::type_complexity`.
#[cfg(test)]
type ResolverProbe = fn(&str) -> bool;

#[cfg(test)]
thread_local! {
    /// Resolvability verdict override for the Step 2b bail — `None` by default.
    ///
    /// **Why unit-test builds default to "it resolves".**  Step 2b is the one
    /// part of [`try_rewrite`] that is a function of the HOST rather than of the
    /// token stream; every other test of this engine — here, and in `rules.rs`,
    /// `tests.rs` and `compound.rs` — asserts a property of the rule table.
    /// Measured on the development host: 30 of the 64 distinct programs the rule
    /// table names (`aws`, `gradle`, `jest`, `mysql`, `psql`, `rg`, `tsc`, …) do
    /// not resolve as binaries.  Wiring the real probe straight into the test
    /// build would therefore make those table assertions pass or fail according
    /// to what happens to be installed — a test that stops testing without ever
    /// going red (PF-025).  The override keeps them pure, and lets Step 2b
    /// itself be asserted directly, with a positive control on the same tokens.
    ///
    /// A THREAD-LOCAL rather than a global: libtest runs each test on its own
    /// thread, so per-thread state cannot be raced by tests running
    /// concurrently under `RUST_TEST_THREADS`.
    pub(super) static RESOLVER_OVERRIDE: std::cell::Cell<Option<ResolverProbe>> =
        const { std::cell::Cell::new(None) };
}

/// Return `true` when `tokens` carries a rustup toolchain override for cargo
/// (e.g. `cargo +nightly test`).
///
/// Matches only the position rustup itself accepts: `tokens[0] == "cargo"` and
/// `tokens[1]` starting with `+`.  A `+`-prefixed token anywhere later is the
/// user's own argument (`cargo test +nightly` is a libtest name filter), so it
/// is not a toolchain override and must rewrite normally.
pub(super) fn has_cargo_toolchain_override(tokens: &[&str]) -> bool {
    matches!(tokens, [first, second, ..] if *first == "cargo" && second.starts_with('+'))
}

/// Find the index of the first `--` separator.
///
/// Returns the position of `--` if found, or `tokens.len()` if absent.
/// Callers can slice `tokens[..index]` for before and `tokens[index..]`
/// for separator-and-after, avoiding a Vec allocation.
pub(super) fn split_at_separator(tokens: &[&str]) -> usize {
    tokens
        .iter()
        .position(|t| *t == "--")
        .unwrap_or(tokens.len())
}

/// A handler that rewrites the arguments of one program.
type CustomHandler = fn(&[&str]) -> Option<RewriteResult>;

/// The programs that need a look at their arguments, with their handlers.
pub(super) const CUSTOM_HANDLERS: &[(&str, CustomHandler)] = &[
    ("cat", try_rewrite_cat),
    ("head", try_rewrite_head),
    ("tail", try_rewrite_tail),
];

/// Try custom handlers for cat, head, tail.
pub(super) fn try_custom_handlers(
    env_vars: &[&str],
    command_tokens: &[&str],
) -> Option<RewriteResult> {
    if command_tokens.is_empty() {
        return None;
    }

    let (_, handler) = CUSTOM_HANDLERS
        .iter()
        .find(|(program, _)| *program == command_tokens[0])?;

    handler(&command_tokens[1..]).map(|mut r| {
        // Inject origin tag so the execution path can emit a transparency marker.
        // Placed before the skim binary token but after caller env vars, following
        // the session-id out-of-band precedent (ADR-004): order after prepend will
        // be [caller_envs..., SKIM_REWRITTEN_FROM=cat, skim, file, --mode=...].
        let origin_tag = format!("{}={}", REWRITE_ORIGIN_ENV, command_tokens[0]);
        r.tokens.insert(0, origin_tag);

        // Prepend caller env vars (they must stay first in the command string)
        if !env_vars.is_empty() {
            let mut with_env: Vec<String> = env_vars.iter().map(|s| s.to_string()).collect();
            with_env.extend(r.tokens);
            r.tokens = with_env;
        }
        r
    })
}

#[cfg(test)]
mod tests {
    use super::super::types::RewriteCategory;
    use super::*;
    use crate::runner::NpxTool;

    // ========================================================================
    // Prefix rule matches
    // ========================================================================

    #[test]
    fn test_cargo_test() {
        let result = try_rewrite(&["cargo", "test"]).unwrap();
        assert_eq!(result.tokens, vec!["skim", "cargo", "test"]);
    }

    #[test]
    fn test_cargo_test_with_trailing_args() {
        let result = try_rewrite(&["cargo", "test", "--", "--nocapture"]).unwrap();
        assert_eq!(
            result.tokens,
            vec!["skim", "cargo", "test", "--", "--nocapture"]
        );
    }

    #[test]
    fn test_cargo_nextest_run() {
        // "run" must be preserved so the dispatch layer receives "nextest run …" intact (FIX 2).
        let result = try_rewrite(&["cargo", "nextest", "run"]).unwrap();
        assert_eq!(result.tokens, vec!["skim", "cargo", "nextest", "run"]);
    }

    #[test]
    fn test_cargo_clippy() {
        let result = try_rewrite(&["cargo", "clippy"]).unwrap();
        assert_eq!(result.tokens, vec!["skim", "cargo", "clippy"]);
    }

    #[test]
    fn test_cargo_build() {
        let result = try_rewrite(&["cargo", "build"]).unwrap();
        assert_eq!(result.tokens, vec!["skim", "cargo", "build"]);
    }

    #[test]
    fn test_git_status() {
        let result = try_rewrite(&["git", "status"]).unwrap();
        assert_eq!(result.tokens, vec!["skim", "git", "status"]);
    }

    #[test]
    fn test_git_diff() {
        let result = try_rewrite(&["git", "diff"]).unwrap();
        assert_eq!(result.tokens, vec!["skim", "git", "diff"]);
    }

    #[test]
    fn test_no_match_returns_none() {
        assert!(try_rewrite(&["echo", "hello"]).is_none());
    }

    // ========================================================================
    // strip_env_vars
    // ========================================================================

    #[test]
    fn test_strip_env_vars_none() {
        assert_eq!(strip_env_vars(&["cargo", "test"]), 0);
    }

    #[test]
    fn test_strip_env_vars_one() {
        assert_eq!(strip_env_vars(&["RUST_LOG=debug", "cargo", "test"]), 1);
    }

    #[test]
    fn test_strip_env_vars_two() {
        assert_eq!(
            strip_env_vars(&["RUST_LOG=debug", "NO_COLOR=1", "cargo", "test"]),
            2
        );
    }

    #[test]
    fn test_strip_env_vars_lowercase_not_stripped() {
        assert_eq!(strip_env_vars(&["foo=bar", "cargo", "test"]), 0);
    }

    // ========================================================================
    // has_cargo_toolchain_override
    // ========================================================================

    #[test]
    fn test_has_cargo_toolchain_override_detects_every_spelling() {
        for spelling in ["+nightly", "+stable", "+1.98", "+1.98.0"] {
            assert!(
                has_cargo_toolchain_override(&["cargo", spelling, "test"]),
                "{spelling} in cargo's first argument position is a toolchain override"
            );
        }
    }

    #[test]
    fn test_has_cargo_toolchain_override_absent() {
        assert!(!has_cargo_toolchain_override(&["cargo", "test"]));
        assert!(!has_cargo_toolchain_override(&["cargo"]));
        assert!(!has_cargo_toolchain_override(&[]));
    }

    /// A `+`-prefixed token after the subcommand is the user's own libtest name
    /// filter, not a toolchain override — it must keep rewriting normally.
    #[test]
    fn test_has_cargo_toolchain_override_ignores_later_plus_token() {
        assert!(!has_cargo_toolchain_override(&[
            "cargo", "test", "+nightly"
        ]));
        assert!(!has_cargo_toolchain_override(&["rustfmt", "+nightly"]));
    }

    // ========================================================================
    // split_at_separator
    // ========================================================================

    #[test]
    fn test_split_at_separator_found() {
        assert_eq!(
            split_at_separator(&["cargo", "test", "--", "--nocapture"]),
            2
        );
    }

    #[test]
    fn test_split_at_separator_not_found() {
        assert_eq!(split_at_separator(&["cargo", "test"]), 2);
    }

    // ========================================================================
    // Category assignment
    // ========================================================================

    #[test]
    fn test_test_category_for_cargo_test() {
        let result = try_rewrite(&["cargo", "test"]).unwrap();
        assert!(matches!(result.category, RewriteCategory::Test));
    }

    #[test]
    fn test_build_category_for_cargo_build() {
        let result = try_rewrite(&["cargo", "build"]).unwrap();
        assert!(matches!(result.category, RewriteCategory::Build));
    }

    #[test]
    fn test_git_category_for_git_status() {
        let result = try_rewrite(&["git", "status"]).unwrap();
        assert!(matches!(result.category, RewriteCategory::Git));
    }

    #[test]
    fn test_read_category_for_cat() {
        let result = try_rewrite(&["cat", "file.d.ts"]).unwrap();
        assert!(matches!(result.category, RewriteCategory::Read));
    }

    // ========================================================================
    // Cargo toolchain override — #317 bail
    // ========================================================================

    /// Own a token list the way the engine emits one.
    fn owned(tokens: &[&str]) -> Vec<String> {
        tokens.iter().map(|s| s.to_string()).collect()
    }

    /// Return `true` when a `+toolchain` token sits where cargo, libtest, or the
    /// rewritten tool will consume it as an argument instead of rustup honouring
    /// it as a toolchain override.
    ///
    /// rustup honours `+toolchain` only as cargo's first argument.  Elsewhere:
    /// after the subcommand `cargo test` takes it as the `[TESTNAME]` libtest
    /// filter (exit 0, every test filtered out); in a command line carrying no
    /// `cargo` token at all — `skim rustfmt +nightly` — rustfmt reads it as a
    /// file path.  This models the observable hazard rather than token order, so
    /// it stays meaningful against any future emission shape.
    fn toolchain_token_is_consumable(tokens: &[String]) -> bool {
        let Some(plus) = tokens.iter().position(|t| t.starts_with('+')) else {
            return false;
        };
        let Some(cargo) = tokens.iter().position(|t| t == "cargo") else {
            return true;
        };
        if plus < cargo {
            return true;
        }
        let after_cargo = tokens.get(cargo + 1..).unwrap_or_default();
        match after_cargo
            .iter()
            .position(|t| !t.starts_with('-') && !t.starts_with('+'))
        {
            Some(offset) => plus > cargo + 1 + offset,
            None => false,
        }
    }

    /// #317: `cargo +nightly test` must BAIL, not rewrite.
    ///
    /// INVERTED.  This test formerly asserted `["skim", "cargo", "test",
    /// "+nightly"]`, pinning as intended the defect it should have caught: both
    /// reconstruction sites re-appended the stripped toolchain AFTER the
    /// subcommand.  `cargo test +nightly` is not an error — cargo takes
    /// `+nightly` as the `[TESTNAME]` libtest filter, so the run reports
    /// "ok. 0 passed; … 4127 filtered out" and exits 0 on the DEFAULT toolchain:
    /// a silent false green that executed nothing.  #317 allows byte-faithful
    /// reconstruction or a bail, and no rewrite has a position for the token, so
    /// the bail is the fix.  Do not restore the old expectation.
    #[test]
    fn test_cargo_toolchain_nightly_bails() {
        assert!(
            try_rewrite(&["cargo", "+nightly", "test"]).is_none(),
            "a cargo toolchain override must produce no rewrite (#317 bail)"
        );
    }

    /// #317: an env-var prefix must not hide the toolchain from the bail.
    ///
    /// INVERTED.  This test formerly asserted `["RUST_LOG=debug", "skim",
    /// "cargo", "test", "+nightly"]` — the same post-subcommand misplacement
    /// behind an env prefix, with the same silent-green `cargo +nightly test`
    /// consequence.  What it additionally protected is unrelated to the
    /// toolchain: a caller's env assignments must stay FIRST in the emitted
    /// command.  That invariant is re-asserted here on the no-toolchain path so
    /// the inversion does not drop its coverage.
    #[test]
    fn test_cargo_toolchain_with_env_var_bails() {
        assert!(
            try_rewrite(&["RUST_LOG=debug", "cargo", "+nightly", "test"]).is_none(),
            "env-var stripping must still expose the toolchain override to the bail"
        );

        let result = try_rewrite(&["RUST_LOG=debug", "cargo", "test"]).unwrap();
        assert_eq!(
            result.tokens,
            vec!["RUST_LOG=debug", "skim", "cargo", "test"],
            "caller env assignments must stay first in the emitted command"
        );
    }

    /// The silent-green hazard, asserted on the command that actually RUNS.
    ///
    /// For every toolchain spelling and cargo subcommand the rule table covers,
    /// the effective command — the rewrite when one is emitted, the original when
    /// the engine bails — must not place the `+toolchain` token anywhere cargo or
    /// libtest can consume it.  Asserting on the effective command rather than on
    /// `is_none()` keeps this test honest if a future change makes these shapes
    /// rewrite again.
    #[test]
    fn test_cargo_toolchain_never_reaches_libtest_as_a_filter() {
        // Positive controls: the two shapes the engine used to emit MUST trip the
        // predicate, otherwise the sweep below asserts nothing.
        assert!(
            toolchain_token_is_consumable(&owned(&[
                "skim", "cargo", "test", "+nightly", "-p", "rskim", "--bins"
            ])),
            "the pre-fix emission must register as consumable"
        );
        assert!(
            toolchain_token_is_consumable(&owned(&["skim", "rustfmt", "+nightly"])),
            "a toolchain token in a rustfmt command line has no valid position"
        );

        for spelling in ["+nightly", "+stable", "+1.98"] {
            for tail in [
                vec!["test", "-p", "rskim", "--bins"],
                vec!["test", "--", "--nocapture"],
                vec!["nextest", "run", "-p", "rskim"],
                vec!["build"],
                vec!["check", "-p", "rskim"],
                vec!["clippy", "-p", "rskim"],
                vec!["fmt"],
                vec!["fmt", "--check"],
                vec!["fmt", "-p", "rskim", "--", "--check"],
                vec!["audit"],
            ] {
                let mut tokens = vec!["cargo", spelling];
                tokens.extend_from_slice(&tail);
                let effective = try_rewrite(&tokens)
                    .map(|r| r.tokens)
                    .unwrap_or_else(|| owned(&tokens));
                assert!(
                    !toolchain_token_is_consumable(&effective),
                    "{tokens:?} would run as {effective:?}, where {spelling} is \
                     consumed as an argument instead of a toolchain override"
                );
            }
        }
    }

    // ========================================================================
    // cat handler tests (exercising engine → handlers path)
    // ========================================================================

    #[test]
    fn test_cat_declaration_file() {
        assert!(try_rewrite(&["cat", "file.rs"]).is_none());
        let result = try_rewrite(&["cat", "file.d.ts"]).unwrap();
        // Origin tag is injected before the skim binary token (ADR-008 out-of-band channel).
        assert_eq!(
            result.tokens,
            vec![
                "SKIM_REWRITTEN_FROM=cat",
                "skim",
                "file.d.ts",
                "--mode=structure"
            ]
        );
    }

    #[test]
    fn test_head_code_file_includes_origin_tag() {
        let result = try_rewrite(&["head", "-n", "20", "file.py"]).unwrap();
        assert!(
            result
                .tokens
                .contains(&"SKIM_REWRITTEN_FROM=head".to_string()),
            "head rewrite must include origin tag; got: {:?}",
            result.tokens
        );
    }

    #[test]
    fn test_tail_code_file_includes_origin_tag() {
        let result = try_rewrite(&["tail", "file.go"]).unwrap();
        assert!(
            result
                .tokens
                .contains(&"SKIM_REWRITTEN_FROM=tail".to_string()),
            "tail rewrite must include origin tag; got: {:?}",
            result.tokens
        );
    }

    #[test]
    fn test_cat_origin_tag_env_ordering_with_caller_env() {
        // FOO=1 cat f.d.ts → ["FOO=1", "SKIM_REWRITTEN_FROM=cat", "skim", ...]
        let result = try_rewrite(&["FOO=1", "cat", "file.d.ts"]).unwrap();
        let tokens = &result.tokens;
        assert_eq!(tokens[0], "FOO=1", "caller env must stay first");
        assert_eq!(
            tokens[1], "SKIM_REWRITTEN_FROM=cat",
            "origin tag must be second (after caller env)"
        );
        assert_eq!(tokens[2], "skim", "skim binary must follow origin tag");
    }

    #[test]
    fn test_cat_non_code_file() {
        assert!(try_rewrite(&["cat", "file.txt"]).is_none());
    }

    #[test]
    fn test_cat_no_args() {
        assert!(try_rewrite(&["cat"]).is_none());
    }

    // ========================================================================
    // Skip-flag behavior (git rules)
    // ========================================================================

    #[test]
    fn test_git_status_with_porcelain_rewrites() {
        let result = try_rewrite(&["git", "status", "--porcelain"]);
        assert!(
            result.is_some(),
            "Expected rewrite for 'git status --porcelain' — flag is now stripped by handler"
        );
        assert_eq!(
            result.unwrap().tokens,
            vec!["skim", "git", "status", "--porcelain"]
        );
    }

    // ========================================================================
    // Strict flag matching (AD-RW-1 hygiene)
    // ========================================================================

    /// Regression: `--staged` must NOT be eaten by a `--stat` skip prefix.
    ///
    /// With the old loose `starts_with` check, `"--staged".starts_with("--stat")`
    /// returned `true`, silently blocking the AST-aware diff pipeline for staged
    /// changes. The strict-match fix (AD-RW-1) resolves this.
    #[test]
    fn test_staged_not_eaten_by_stat_prefix() {
        // After skip-list trim (AD-RW-4), `--stat` is no longer in the git diff
        // skip list, so `--staged` rewrites regardless. This test also verifies
        // that the strict engine itself would not eat `--staged` even if
        // `--stat` were still in the list.
        let result = try_rewrite(&["git", "diff", "--staged"]);
        assert!(
            result.is_some(),
            "git diff --staged must rewrite after engine strict-match fix"
        );
        let rewritten = result.unwrap().tokens.join(" ");
        assert!(
            rewritten.contains("--staged"),
            "rewritten command must preserve --staged: {rewritten}"
        );
    }

    /// Strict-match sweep: for each skip prefix in all rules, constructs a
    /// longer arg (`{skip}x`) with no `=` at the split point and asserts that
    /// `try_rewrite()` still matches the rule. A looser matcher (old behavior)
    /// would cause the rule to skip, hiding `--staged` and similar collisions.
    ///
    /// This exercises the real engine path rather than a local copy of the
    /// closure, so it will catch regressions in `try_table_match` directly.
    /// `curl` is not in the sweep: `-ox` is its spelling of `-o x`.
    #[test]
    fn test_strict_skip_no_false_prefix_collisions() {
        for rule in super::super::rules::all_rules()
            .filter(|rule| rule.skip_if_flag_prefix.first() != Some(&AFTER_RUN_ONLY))
            .filter(|rule| rule.prefix != ["curl"])
        {
            for &skip in rule
                .skip_if_flag_prefix
                .iter()
                .filter(|&&flag| !matches!(flag, BEFORE_RUN_ONLY_FLAGS | AFTER_RUN_ONLY))
            {
                // Build a command: rule.prefix ++ [extended_arg]
                // where extended_arg = skip + "x" (e.g., "--stat" -> "--statx")
                let extended = format!("{skip}x");
                let mut tokens: Vec<&str> = rule.prefix.to_vec();
                match rule.prefix {
                    ["aws"] => tokens.extend(["s3", "ls"]),
                    ["gofmt"] => tokens.push("-l"),
                    ["biome"] | ["npx", "biome"] => tokens.push("ci"),
                    _ => {}
                }
                tokens.push(&extended);

                let result = try_rewrite(&tokens);
                assert!(
                    result.is_some(),
                    "Rule {:?} with extended arg {:?} must rewrite — \
                     the engine's strict-match must not confuse {:?} with {:?}",
                    rule.prefix,
                    extended,
                    extended,
                    skip
                );
                let out = result.unwrap().tokens.join(" ");
                assert!(
                    out.contains(&extended),
                    "Rewritten output must preserve the extended arg {:?}: {}",
                    extended,
                    out
                );

                // And the exact `--flag=value` form should be skipped (returns None),
                // proving the engine *does* honor `=value` as a valid skip trigger.
                let with_value = format!("{skip}=somevalue");
                let mut tokens_eq: Vec<&str> = rule.prefix.to_vec();
                tokens_eq.push(&with_value);
                let result_eq = try_rewrite(&tokens_eq);
                assert!(
                    result_eq.is_none(),
                    "Rule {:?} with arg {:?} must be skipped by strict `=value` match",
                    rule.prefix,
                    with_value
                );
            }
        }
    }

    // ========================================================================
    // Glued short-flag behavior (regression-1 / AD-RW-1 side effect)
    // ========================================================================

    #[test]
    fn test_strict_match_glued_short_flag_rewrites() {
        let result = try_rewrite(&["gh", "pr", "view", "-qexpression"])
            .expect("a joined flag does not match the exact flag");
        assert!(result.tokens.iter().any(|word| word == "-qexpression"));
        assert!(try_rewrite(&["gh", "pr", "view", "-q", "expression"]).is_none());
    }

    // ========================================================================
    // Env var edge cases
    // ========================================================================

    #[test]
    fn test_lowercase_key_not_env_var() {
        // lowercase=value is not an env var (must be uppercase)
        assert!(try_rewrite(&["foo=bar", "cargo", "test"]).is_none());
    }

    #[test]
    fn test_env_var_with_numbers() {
        let result = try_rewrite(&["VAR_123=abc", "cargo", "test"]).unwrap();
        assert!(result.tokens.contains(&"VAR_123=abc".to_string()));
    }

    // ========================================================================
    // Skipped-specific-rule suppression (preserved through the #317 collapse
    // of try_table_match_full into try_rewrite)
    // ========================================================================

    /// `grep -rn --count` matches the specific `grep -rn` rule, whose skip
    /// flag (`--count`) fires → skipped=true. When the catch-all `grep` rule
    /// is then reached, the skipped more-specific rule SUPPRESSES the rewrite:
    /// "specific rule said no" stays authoritative over broader catch-alls.
    #[test]
    fn test_skipped_specific_rule_suppresses_catch_all() {
        assert!(
            try_rewrite(&["grep", "-rn", "--count"]).is_none(),
            "grep -rn --count must not rewrite (skip flag on specific rule \
             suppresses the later catch-all)"
        );
    }

    /// `grep -rn pattern` has no skip flag → specific rule fires normally.
    #[test]
    fn test_grep_rn_no_skip_flag_rewrites() {
        assert!(
            try_rewrite(&["grep", "-rn", "pattern"]).is_some(),
            "grep -rn pattern must produce a rewrite"
        );
    }

    /// `grep --count` matches only the catch-all `grep` rule (no skip flag on
    /// the catch-all) → a rewrite IS produced.
    #[test]
    fn test_catch_all_grep_count_rewrites() {
        assert!(
            try_rewrite(&["grep", "--count"]).is_some(),
            "catch-all grep --count should produce a rewrite (no skip flag on catch-all)"
        );
    }

    // ========================================================================
    // env_vars_contain_passthrough unit tests (AD-RW-14)
    // ========================================================================

    #[test]
    fn test_env_vars_contain_passthrough_truthy() {
        assert!(
            env_vars_contain_passthrough(&["SKIM_PASSTHROUGH=1"]),
            "SKIM_PASSTHROUGH=1 must be detected as truthy"
        );
    }

    #[test]
    fn test_env_vars_contain_passthrough_falsy() {
        assert!(
            !env_vars_contain_passthrough(&["SKIM_PASSTHROUGH=0"]),
            "SKIM_PASSTHROUGH=0 must NOT be detected as truthy"
        );
    }

    #[test]
    fn test_env_vars_contain_passthrough_absent() {
        assert!(
            !env_vars_contain_passthrough(&["RUST_LOG=debug"]),
            "Absence of SKIM_PASSTHROUGH must return false"
        );
    }

    #[test]
    fn test_env_vars_contain_passthrough_mixed() {
        assert!(
            env_vars_contain_passthrough(&["RUST_LOG=debug", "SKIM_PASSTHROUGH=1"]),
            "SKIM_PASSTHROUGH=1 among other env vars must return true"
        );
    }

    // ========================================================================
    // Step 2b — unresolvable target bails (#317, PF-038)
    // ========================================================================

    /// Install `probe` as the Step 2b resolvability verdict for `body`.
    ///
    /// The verdict is INJECTED rather than measured, so every test below says
    /// nothing at all about which tools happen to be installed on the host
    /// running it.  A panic inside `body` leaves the override set on this
    /// thread; that is harmless because libtest gives each test its own thread
    /// and the test has already failed.
    fn with_resolver<T>(probe: fn(&str) -> bool, body: impl FnOnce() -> T) -> T {
        RESOLVER_OVERRIDE.set(Some(probe));
        let out = body();
        RESOLVER_OVERRIDE.set(None);
        out
    }

    /// A resolver that accepts exactly one name, used to prove WHICH token the
    /// bail probes.
    fn resolves_only_cargo(program: &str) -> bool {
        program == "cargo"
    }

    /// A rule-matching command whose target cannot be resolved must not
    /// rewrite — and the SAME tokens must rewrite when it can.
    ///
    /// The pair is the point.  A bare `is_none()` assertion would pass just as
    /// green if the `rg` rule were deleted, if a skip flag fired, or if the
    /// tokens simply matched nothing — the vacuity class PF-025 exists to catch.
    /// Holding the tokens fixed and moving only the resolvability verdict
    /// isolates Step 2b as the cause of the decline.
    #[test]
    fn test_unresolvable_program_declines_rewrite() {
        let tokens = ["rg", "-n", "pattern", "crates/"];

        // Positive control: with the target resolvable, these tokens DO rewrite.
        let control = with_resolver(|_| true, || try_rewrite(&tokens))
            .expect("control: rg must rewrite while its binary resolves");
        assert_eq!(
            control.tokens,
            vec!["skim", "rg", "-n", "pattern", "crates/"],
            "the control must exercise a real rewrite, or the negative below \
             asserts nothing"
        );

        // Step 2b: same tokens, unresolvable target → no rewrite at all, so the
        // caller emits the command unchanged and the real `rg` runs.
        assert!(
            with_resolver(|_| false, || try_rewrite(&tokens)).is_none(),
            "an unresolvable target must produce no rewrite (#317 bail, PF-038)"
        );
    }

    /// Step 2b is GLOBAL: it consults no rule, so it fires for every tool
    /// family — including the `cat`/`head`/`tail` custom handlers, which are
    /// reached below the rule walk — and it survives an env-var prefix.
    #[test]
    fn test_unresolvable_bail_is_program_agnostic() {
        for tokens in [
            vec!["git", "status"],
            vec!["cargo", "test"],
            vec!["grep", "-rn", "pattern"],
            vec!["cat", "file.d.ts"],
            vec!["head", "-n", "20", "file.py"],
            vec!["RUST_LOG=debug", "cargo", "test"],
        ] {
            assert!(
                with_resolver(|_| true, || try_rewrite(&tokens)).is_some(),
                "control: {tokens:?} must rewrite while its target resolves"
            );
            assert!(
                with_resolver(|_| false, || try_rewrite(&tokens)).is_none(),
                "{tokens:?} must not rewrite when its target cannot be resolved"
            );
        }
    }

    /// The bail probes the COMMAND token, not a leading env assignment.
    ///
    /// A resolver that accepts only `cargo` still lets this rewrite through,
    /// which is only possible if the probed token was `cargo` rather than
    /// `RUST_LOG=debug`.  Probing the assignment would make every env-prefixed
    /// command unresolvable and silently disable rewriting for all of them.
    #[test]
    fn test_unresolvable_bail_probes_the_command_not_the_env_prefix() {
        let result = with_resolver(resolves_only_cargo, || {
            try_rewrite(&["RUST_LOG=debug", "cargo", "test"])
        })
        .expect("cargo resolves, so the env-prefixed command must still rewrite");

        assert_eq!(
            result.tokens,
            vec!["RUST_LOG=debug", "skim", "cargo", "test"],
            "Step 2b must sit after the env strip and probe `cargo`"
        );
    }

    /// `target_program_is_unresolvable` is total: an empty token slice is not
    /// a bail, it is simply not this predicate's business.
    #[test]
    fn test_target_program_is_unresolvable_on_empty_tokens() {
        assert!(
            !with_resolver(|_| false, || target_program_is_unresolvable(&[])),
            "an empty token slice must not be reported as unresolvable"
        );
    }

    // ------------------------------------------------------------------------
    // Which tokens reach the probe
    // ------------------------------------------------------------------------

    thread_local! {
        /// Every program the Step 2b probe was asked about on this thread, in
        /// call order.  A thread-local for the same reason as
        /// [`RESOLVER_OVERRIDE`]: the probe is a plain `fn` pointer and cannot
        /// capture a recorder, and libtest gives each test its own thread.
        static PROBED: std::cell::RefCell<Vec<String>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    /// A resolver that records the program it is asked about and declines it.
    fn records_and_declines(program: &str) -> bool {
        PROBED.with_borrow_mut(|probed| probed.push(program.to_string()));
        false
    }

    /// Run [`try_rewrite`] under [`records_and_declines`]; return its verdict
    /// and every program the probe saw.
    fn rewrite_recording_probes(tokens: &[&str]) -> (Option<RewriteResult>, Vec<String>) {
        PROBED.with_borrow_mut(Vec::clear);
        let result = with_resolver(records_and_declines, || try_rewrite(tokens));
        (result, PROBED.with_borrow_mut(std::mem::take))
    }

    /// A first token no rule or handler can match must never reach the probe.
    ///
    /// The probe stats the token it is given, so a token the command text chose
    /// — an absolute path, a UNC path, a path spelling of a rewritable name —
    /// would be stat'd before any permission decision if it were probed.  Rule
    /// matching compares the first token exactly, so such a token cannot be
    /// rewritten and has no reason to be resolved.
    #[test]
    fn test_unrewritable_first_token_is_never_probed() {
        for tokens in [
            vec!["/net/host/x", "-n", "pattern"],
            vec!["//host/share/x"],
            vec!["\\\\host\\share\\x"],
            vec!["../escape/rg", "pattern"],
            vec!["/usr/bin/rg", "pattern"],
            vec!["echo", "hello"],
            vec!["SOME_VAR=1", "/net/host/x"],
        ] {
            let (result, probed) = rewrite_recording_probes(&tokens);
            assert!(result.is_none(), "{tokens:?} matches no rule or handler");
            assert!(
                probed.is_empty(),
                "{tokens:?} must not reach the resolvability probe, but it probed {probed:?}"
            );
        }
    }

    /// A rule or handler that matches the program but then declines the
    /// command rewrites nothing, so there is nothing to resolve.
    #[test]
    fn test_declined_rewrite_never_probes_its_program() {
        for tokens in [
            // Skip flag fires on the `rg` rule.
            vec!["rg", "-h"],
            // `cat` handler rejects a non-code file.
            vec!["cat", "notes.txt"],
            // `head` handler rejects a byte count.
            vec!["head", "-c", "100", "file.rs"],
        ] {
            let (result, probed) = rewrite_recording_probes(&tokens);
            assert!(result.is_none(), "{tokens:?} must not rewrite");
            assert!(
                probed.is_empty(),
                "{tokens:?} rewrites nothing, so it must not probe; it probed {probed:?}"
            );
        }
    }

    /// A rewritable program that cannot be resolved still declines, and the
    /// probe is asked about exactly that program, once.
    ///
    /// The control (same tokens, resolvable program) keeps the decline from
    /// passing because the tokens matched nothing.
    #[test]
    fn test_rewritable_unresolvable_program_declines_and_is_probed_once() {
        for (tokens, program) in [
            (vec!["rg", "-n", "x", "src/"], "rg"),
            (vec!["git", "status"], "git"),
            (vec!["RUST_LOG=debug", "cargo", "test"], "cargo"),
            (vec!["cat", "file.d.ts"], "cat"),
            (vec!["tail", "-n", "20", "file.py"], "tail"),
            (vec!["./gradlew", "build"], "./gradlew"),
        ] {
            assert!(
                with_resolver(|_| true, || try_rewrite(&tokens)).is_some(),
                "control: {tokens:?} must rewrite while its program resolves"
            );
            let (result, probed) = rewrite_recording_probes(&tokens);
            assert!(
                result.is_none(),
                "{tokens:?} must decline when {program} is unresolvable"
            );
            assert_eq!(
                probed,
                vec![program.to_string()],
                "{tokens:?} must probe its program once and nothing else"
            );
        }
    }

    // ------------------------------------------------------------------------
    // The npx local-bin requirement (skim#587)
    // ------------------------------------------------------------------------

    /// Each `npx <tool>` rule that starts the project's own bin names its tool
    /// in the result, and its text carries `--via-npx` after every word the
    /// rule rewrites to (so a permission rule on `skim prettier --write` or
    /// `skim biome check` keeps matching) and before the user's arguments.
    #[test]
    fn test_npx_local_bin_rules_name_their_tool() {
        for (tokens, tool, text) in [
            (
                vec!["npx", "tsc", "--noEmit"],
                NpxTool::Tsc,
                "skim tsc --via-npx --noEmit",
            ),
            (
                vec!["npx", "eslint", "src/"],
                NpxTool::Eslint,
                "skim eslint --via-npx src/",
            ),
            (
                vec!["npx", "prettier", "--check", "src/"],
                NpxTool::Prettier,
                "skim prettier --check --via-npx src/",
            ),
            (
                vec!["npx", "biome", "check", "."],
                NpxTool::Biome,
                "skim biome check --via-npx .",
            ),
            (
                vec!["npx", "biome", "format", "."],
                NpxTool::Biome,
                "skim biome format --via-npx .",
            ),
            (
                vec!["npx", "biome", "lint", "."],
                NpxTool::Biome,
                "skim biome lint --via-npx .",
            ),
            (
                vec!["npx", "biome", "ci"],
                NpxTool::Biome,
                "skim biome --via-npx ci",
            ),
            (
                vec!["npx", "oxlint", "src/"],
                NpxTool::Oxlint,
                "skim oxlint --via-npx src/",
            ),
        ] {
            let result = try_rewrite(&tokens)
                .unwrap_or_else(|| panic!("{tokens:?} must rewrite while its program resolves"));
            assert_eq!(result.npx_tool, Some(tool), "{tokens:?}");
            assert_eq!(result.tokens.join(" "), text, "{tokens:?}");
        }
    }

    /// A rewrite that does not start a project-local bin through npx carries no
    /// requirement and no flag: bare tool names and the file handlers.
    #[test]
    fn test_other_rewrites_carry_no_npx_tool() {
        for tokens in [
            vec!["tsc", "--noEmit"],
            vec!["eslint", "src/"],
            vec!["cargo", "test"],
            vec!["cat", "file.d.ts"],
            vec!["head", "-n", "5", "file.ts"],
        ] {
            let result = try_rewrite(&tokens).unwrap_or_else(|| panic!("{tokens:?} must rewrite"));
            assert_eq!(result.npx_tool, None, "{tokens:?}");
            assert!(
                !result.tokens.iter().any(|t| t == VIA_NPX_FLAG),
                "{tokens:?} must not carry the npx flag: {:?}",
                result.tokens
            );
        }
    }

    /// The requirement survives an env-var prefix, because the rule match runs
    /// after the env strip, and the flag sits after the `skim` words, not
    /// before the env words.
    #[test]
    fn test_npx_tool_survives_an_env_prefix() {
        let result = try_rewrite(&["CI=1", "npx", "eslint", "."]).expect("must rewrite");
        assert_eq!(result.npx_tool, Some(NpxTool::Eslint));
        assert_eq!(result.tokens.join(" "), "CI=1 skim eslint --via-npx .");

        assert!(try_rewrite(&["CI=1", "npx", "prettier", "--write", "."]).is_none());
    }

    /// The flag goes before the user's arguments and before a `--` separator,
    /// so the tool's own `--` zone stays intact.
    #[test]
    fn test_npx_flag_precedes_user_arguments_and_the_separator() {
        let result = try_rewrite(&["npx", "tsc", "--", "--noEmit"]).expect("must rewrite");
        assert_eq!(result.tokens.join(" "), "skim tsc --via-npx -- --noEmit");
    }

    /// With no arguments at all the flag is the last word.
    #[test]
    fn test_npx_flag_with_no_arguments_is_last() {
        let result = try_rewrite(&["npx", "tsc"]).expect("must rewrite");
        assert_eq!(result.tokens.join(" "), "skim tsc --via-npx");
    }

    /// Every rule head is a bare name or a cwd-relative `./name`.
    ///
    /// The probe is reached only with a token equal to a rule head or a handler
    /// name, so this is what bounds the paths the probe can stat to
    /// `<PATH dir>/<known name>` and `./<known name>`.  A rule with an empty
    /// prefix would match every command and hand the probe whatever token the
    /// command text chose; a head with `..`, `\` or an absolute path would make
    /// the probe stat somewhere other than a `PATH` entry.
    #[test]
    fn test_rule_heads_are_bare_names_or_cwd_relative() {
        for rule in rules::all_rules() {
            let head = rule
                .prefix
                .first()
                .unwrap_or_else(|| panic!("a rule with an empty prefix matches every command"));
            let name = head.strip_prefix("./").unwrap_or(head);
            assert!(
                !name.is_empty() && !name.contains(['/', '\\']) && name != "..",
                "rule head {head:?} must be a bare name or `./name`"
            );
        }
    }
}
