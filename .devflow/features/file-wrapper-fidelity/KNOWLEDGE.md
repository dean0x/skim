---
feature: file-wrapper-fidelity
name: File-Wrapper Output Fidelity (grep/rg/diff/status/log passthrough & budgets)
description: "Use when changing file/git wrappers, byte fidelity, git run_passthrough, strip_git_view_flags, the machine-contract gate, fidelity decide(), the JSON sink or elision markers. Keywords: MACHINE_CONTRACT_FLAGS."
category: component-patterns
directories:
  - crates/rskim/src/cmd/file
  - crates/rskim/src/cmd/git
  - crates/rskim/src/output
  - crates/rskim/src/cmd/execution.rs
  - crates/rskim/src/process.rs
  - crates/rskim/src/cascade.rs
  - crates/rskim/src/runner.rs
created: 2026-07-25
updated: 2026-12-29
---

# File-Wrapper Output Fidelity

## Rules

- **KB-INV-1** `git::run_passthrough` serves a successful run byte-for-byte; the URL user-info scrub touches both streams only on a non-zero exit, through `scrubbed_if_changed` (whole stream, no copy when nothing changes).
- **KB-INV-2** Each `skim git` path returns git's own exit code through `crate::cmd::execution::exit_code_from_status`, so `--quiet`/`--exit-code` callers can tell "differences found" (1) from an error (128); pinned by `gated_runs_forward_gits_error_status_and_not_a_one` (gated runs) and `a_failed_git_view_gives_the_exit_code_of_git` (compressed views) in `cli_git_contract_flags.rs`.
- **KB-INV-3** Blob extraction and stdin passthrough for `skim -` and `skim log` write bytes without text decoding. Do not send them through the text capture layer.
- **KB-INV-4** The explicit wrapper help checks match supported flags only before `--`. `wants_skim_help` matches `--help` and `-h`; file, infra and database dispatchers intercept only `--help`.
- **KB-INV-5** Give each new stderr notice a class before you add it. If the reader can see less than the raw output, or something different, the notice is a marker and always prints. If it prints only when skim serves raw without a loss, use `crate::debug_log!`. The line about a run that is not in `skim stats` (`analytics/unsaved.rs`) is in neither class: it is not about the view, and it comes last.
- **KB-INV-6** Write a marker before the stdout content that it describes. An agent can show only the start of a long output, so a marker at the end is not seen. See "Stderr Notices: Order and Cost".
- **KB-INV-7** A view of an `infra` or `db` tool goes out only if its parser proved that it knows each line or field that the view leaves out (`complete_if`, default `false`; `build-parsers` KB-INV-10). Else the reader gets the text of the tool. Skim adds no argument to these tools, so that text is what the typed command prints.
- **KB-INV-8** The stderr of a passed `infra` or `db` run shows byte for byte on stderr, unless a proven view stands for it (`knows_stderr`) or the body holds it (`build-parsers` KB-INV-14).
- **KB-INV-9** `docker` and `kubectl` have a view for `logs` only (`cmd::infra::run_log`, also `docker compose logs`). Do not add a table, `describe`, `inspect` or `build` view, or a rewrite rule with no view: a field or a line that such a view leaves out can tell the cause. A typed `--timestamps` or `-t` keeps the log as the tool wrote it, and the hook does not rewrite that command.
- **KB-INV-10** The log engine (`rskim-compress/src/log.rs`, lossy path; also `skim log`) merges two lines only if they are equal apart from the time, with the same case. A line with no level merges only with the line before it, and so does a record with a detail after it. The group of the newest line goes last. A JSON line keeps each field but the time. A line without a level keeps its indent, also behind a time: only one space goes away with the time. A stack frame loses its indent. A long stack trace keeps its first 3 and last 3 frames with an exact count. Input above `MAX_INPUT_LINES` gets no view. `docker` and `kubectl` logs keep debug lines; `skim log` hides them with an exact count, but a DEBUG record of more than one line stays. A view that left a time out says so on its first line, and names the way to keep the times. If `skim log` removes or joins lines, the text summary also gives the full-output hint. That hint counts in the view budget.
- **KB-AP-1** Do not collapse the exit code of git to 0/1: a caller loses the code that carries the answer.
- **KB-AP-2** Do not use `shared::scrub_lines` for the passthrough scrub: it rewrites `\r\n` and drops the trailing newline, which a byte-faithful serve must not do.
- **KB-AP-3** `strip_git_view_flags` drops the token after a bare `--mode` only when `rskim_core::Mode::parse` accepts it; any other token is the caller's revision or pathspec and is forwarded. Dropping it makes git answer a different question at exit 0.
- **KB-AP-4** Known gap: the `--mode` strip has no value-aware knowledge of other flags, so `git commit -q -m --mode -a` still drops the `--mode` that is the `-m` message. A fix needs per-flag value tables, not a wider heuristic.

## Overview

This feature area covers the end-to-end fidelity contract for skim's file and git command wrappers: grep, rg, diff, git status, git log, git show, git push, git fetch, and git commit. The #317 invariant — "never show less than raw" — is enforced through four coordinated mechanisms: the `ParseResult::RawPassthrough` variant (byte-faithful zero-clone passthrough), the `skip_ansi_strip` flag (opt-out of the ANSI strip step), the unified fidelity gate in `output/fidelity.rs`, and — git-specific — the **ADR-022 machine-contract passthrough gate** in `cmd/git/mod.rs`, which serves a closed set of contract flags/syntax raw *ahead of and independent of* the ADR-001 net-savings verdict (a byte-count guard cannot see caller *intent*, which is what a machine-contract format is a question about).

The dispatch layer is consolidated: a single `decide()` function in `output/fidelity.rs` replaces two diverging sites. `SKIM_PASSTHROUGH=1` is honored at `cmd/dispatch.rs`. The JSON output path has a single disclosure sink (`emit_json_envelope` in `cmd/execution.rs`) that enforces `Completeness` declarations at compile time. The elision marker is single-sourced in `rskim_core::elision_marker_line`; `process.rs::passthrough_with_truncation` and the cascade path both call it. Standalone `diff` was reclassified as pure passthrough (PF-011) — its hunk-budget parser has been deleted.

ADR-022 (2026-09-28) also extended the same "byte-count guards can't see intent" principle from flags to **syntax**: `git show <rev>:<path>` (blob extraction) now defaults to verbatim bytes instead of the `Mode::Pseudo` transform, superseding `AD-GIT-SHOW-PSEUDO` (see the dedicated subsection below).

## Core Responsibilities

**These wrappers MUST:**
- Emit exactly what the raw tool emits when compression produces no net saving (`fidelity.rs::decide()` → Passthrough)
- Preserve all bytes — including TABs and non-ESC C0 controls — in tools whose output reaches the reader unparsed (`skip_ansi_strip: true`)
- Forward unexpected non-zero exit codes as raw passthrough before any parsing
- Carry exact counts and the `SKIM_PASSTHROUGH=1` remedy in any elision marker (loss-bearing; unconditional; ADR-011 class-1)
- Debug-gate no-loss fallback banners (ADR-011 class-2 distinction: banner vs. marker)
- Feed the guard baseline, raw-fallback emission, and `SKIM_PASSTHROUGH=1` path from the same `raw_override` field — not the injected command's output (PF-024) — **or from an equivalent per-route mechanism** (see the `raw_override` gaps noted below; not every handler that injects a flag has been audited)
- Route every `--json` output through `emit_json_envelope` with an explicit `Completeness` value (ADR-015 / D1)
- Route git `status`/`diff`/`fetch`/`log`/`show`/`commit`/`push` through the ADR-022 machine-contract gate ahead of dispatch, so a contract flag or `<rev>:<path>` syntax is served raw before any handler-specific parsing is attempted

**These wrappers MUST NOT:**
- Clone `CommandOutput::stdout` into a parse-result payload when `RawPassthrough` is the right signal
- Silently render an ambiguous state as "in sync" (PF-008 fail-loud rule)
- Impose a commit cap on git log output (ADR-010: removed entirely)
- Allow the `SKIM_PASSTHROUGH=1` hatch to reach `env` or `printenv` (security control; the layers are under "`SKIM_PASSTHROUGH=1` Convergence Gate")
- Construct a `--json` response without an explicit `Completeness` value — the type has no `Default`
- Attempt any transform on `git show <rev>:<path>`'s default path — blob extraction is verbatim-by-default (ADR-022); a transform is only reachable via an explicit `--mode`

## Standard Patterns

### JSON Disclosure Sink: `emit_json_envelope` and `Completeness`

`cmd/execution.rs::emit_json_envelope(json, completeness, tool, elided, terminate)` is the **single exit** for every `--json` response. Only when `completeness == Completeness::Lossy`, it first writes a class-1 disclosure marker to stderr via `output::lossy_json_view_marker`. Then it writes the envelope to stdout.

`Completeness` has **no `Default` impl** by design. A handler that attempts to build a JSON response without choosing `Complete`, `Reencoded`, or `Lossy` gets a compile error — the type-level enforcement that prevents silent `Complete` mislabelling (ADR-015 / D1). `ViewClass` was deleted when `Completeness` replaced it.

**Since ADR-022, most rows below are conditional, not unconditional.** For every subcommand covered by the ADR-022 gate (`status`/`diff`/`fetch`/`log`/`show`/`commit`/`push`), a machine-contract flag or `<rev>:<path>` on the argv routes to `run_passthrough` *ahead of* the handler in this table — `parse_tier == "passthrough"`, no `Completeness` is ever constructed, and the ADR-001 guard is skipped rather than consulted. The declarations below only apply to the invocations that reach the handler at all.

**Eight explicit handler declarations** and two tier-derived paths:

| Handler | Completeness | Rationale |
|---|---|---|
| `git diff` | `Reencoded` | All hunk content faithfully carried; only framing changes. Reached only absent an ADR-022 contract flag — `diff`'s own former `--stat`/`--name-only`/`--check` gate is now hoisted into the shared one. |
| `git show` (commit view) | `Reencoded` | Structured re-encoding of all commit fields. Also gated ahead of dispatch by ADR-022 and by `show.rs`'s own `PASSTHROUGH_FLAGS`/`ShowMode::MultiRef`; `<rev>:<path>` file-content mode is a separate default (below), not this row. |
| `RawPassthrough` + JSON | `Reencoded` | Envelope embeds `output.stdout` verbatim as JSON string |
| `git status` | `Lossy` | Parser summarises porcelain; elides per-file details. Reached only absent an ADR-022 contract flag (`--porcelain`/`-z`/`--null`/… route to `run_passthrough` first). |
| `git commit`, `git fetch`, `git push` | `Reencoded` | No short view. Text output is git's own (`run_own_text` calls `run_passthrough`; `fetch` and `push` lose URL user-info). The `--json` envelope holds each line of both streams. skim adds no flag to a command that changes a repo. |
| `git log` | `Lossy` | Keeps N entries; truncates to 64 MiB ceiling. Reached only absent a contract flag — `log`'s own former `--format`/`--pretty` gate is hoisted into the shared one; see `log::commit_shape_is_broken_by` below for the one subset that stays armed even under `--json`. |
| Tier-derived sites (`output/mod.rs`, `cmd/log.rs`) | Via `ParseResult::completeness()` | Passthrough → `Reencoded`; Full/Degraded → `Lossy` |

**`LineTermination`** is a required parameter that preserves per-sink byte contracts. The generic path (`render_output`) passes `LineTermination::None` because it used `write_to_stdout` (no trailing newline) before routing through the sink; every other JSON exit uses `LineTermination::Newline`. This is load-bearing — changing it moves stdout bytes.

**`lossy_json_view_marker(tool, elided, remedy)`** formats the class-1 stderr notice. `elided = Some((kept, total, unit))` renders the countable form (`N units omitted (kept of total shown)`); `None` renders `"summarised, not the full tool output"`. The remedy comes from `remedy_for`.

### `remedy_for` and `passthrough_strips_json`

`fidelity::remedy_for(RemedyCtx { tool, output_format, passthrough_reproduces_argv })` returns the narrowest literally-reachable escape hatch:

- Default arm: `"SKIM_PASSTHROUGH=1 for full output"` (the legacy literal; keeps pinned test assertions green)
- `(OutputFormat::Json, false)` arm: `"run '{tool}' directly for the full output"` — used when `--json` is NOT stripped before the passthrough exec (e.g., `psql --json` hands `--json` to real psql and fails)

`dispatch::passthrough_strips_json(subcommand)` returns `true` only for `"git"` — the only tool where `--json` is skim-owned and stripped before the passthrough exec. Callers on the JSON path derive `passthrough_reproduces_argv` from this function. The two functions are colocated in `dispatch.rs` and pinned by a sync-guard test to prevent drift.

### `strip_skim_flags` — Flags That the Real Tool Never Sees

`dispatch::strip_skim_flags(subcommand, args)` strips skim-owned flags before the `SKIM_PASSTHROUGH=1` exec, so the real tool never sees flags it does not understand. Returns `None` (allocation-free) when nothing was stripped; `Some(Vec<String>)` otherwise. Verified byte-identical across 24 test cells.

**All-tools flags (stripped for every subcommand):**
- `--show-stats` (bare boolean)
- `--passthrough` (bare boolean)
- `--line-numbers` (bare boolean; `-n` is NOT stripped — `git log -n N` is a tool flag)
- `--debug` (bare boolean), only if the tool does not own it. `skip_flags_for_tool` decides: `gradle`, `jest`, `docker` and others keep their own `--debug`.
- `--max-lines[=N]` and `--max-lines N` (equals + space form)
- `--tokens[=N]` and `--tokens N` (equals + space form)
- `--last-lines[=N]` and `--last-lines N` (equals + space form)

**Git-only flags (stripped only when `subcommand == "git"`):**
- `--json` (bare token only; `--json=value` and `gh pr list --json title` survive)
- `--mode[=value]` and `--mode value` (equals + space form)

POSIX `--` end-of-options: nothing is stripped after a bare `--`.

**This is a different flag set from `strip_git_view_flags`** (below), which runs only on the ADR-022 gate's own passthrough path and deliberately does NOT strip `--max-lines`/`--tokens`/`--last-lines` — see that subsection for why the two lists diverge.

### Unified Fidelity Gate: `fidelity.rs::decide()`

`output/fidelity.rs::decide(raw, compressed)` is the **single** L2 guard used by both:
- **L2-A** (`output/guardrail.rs`): the file-transform path (`process.rs`)
- **L2-B** (`cmd/execution.rs::savings_decision`): the command-handler path

**Unified rule: Keep IFF compressed is strictly smaller than raw in BOTH bytes AND tokens. Tie (equal) → Passthrough.**

- **No size floor**: the net-savings guard measures all inputs; small inputs are not exempt.
- **Tie semantics unified**: both sites use the same `>=` early-exit.
- **L3 (`rskim-contract`)** is deliberately unchanged.

### Stderr Notices: Order and Cost

**Order (KB-INV-6).** `tests/cli_notice_first.rs` runs skim with stdout and stderr on one file and checks that the notice comes first. Add a case there for a new marker. Two exceptions stay last on purpose:
- `skim graph` writes its notices after the result. With `--json`, the result also has them in `notices`.
- A streamed passthrough knows about a signal, or about the 64 MiB stderr limit, only when the stream ends.

The `git log` marker for the 64 MiB limit is not a stderr notice. It is on stdout, after the last commit.

**Cost on the file-read path.** The marker is a part of what the reader pays, so it can turn the decision to raw. Then the marker does not print. `process.rs` and the after-run hook (`rewrite/post_hook.rs`) give the marker to `decide_with_notice`.
- Charge the difference: the cost of the notice with the view, minus its cost with raw. If the raw branch prints the same notice, pass `None`. The full cost there counts it two times and selects raw too often.
- `decide`, `guardrail::apply` and `apply_to_stderr` charge nothing on purpose. A call site without a checked notice can then not charge the wrong cost.
- The short commit and patch views of `git show` and `git diff` charge the notice. The notice names only omitted parts: the full commit hash, index lines, original hunk headers and similarity lines. Skim checks the exact patch header text and counts each copy. The explicit blob view of `git show --mode` has its own rule.

### Elision Marker: `elision_marker_line` (single-sourced in rskim-core)

`rskim_core::elision_marker_line(language, elided, side, hint)` is the canonical builder for all truncation markers. Shape: `<prefix> ... (N lines truncated/above) — <hint><suffix>`. Markdown is the only language with a non-empty suffix; the hint is placed **inside** the comment (`<!-- ... (N lines truncated) — SKIM_PASSTHROUGH=1 for full output -->`), never leaking outside. When `language` is `None` (unknown extension/stdin), the marker falls back to the `#` prefix.

**`process.rs::passthrough_with_truncation(text, language, max_lines, last_lines)`** calls `elision_marker_line` for both `--max-lines` (head truncation) and `--last-lines` (tail truncation). It fires in two situations:
1. Unknown-language lossless passthrough (ADR-002) — called during `run_transform`
2. **Post-guardrail bound enforcement** — called in `process_file` after `guardrail.rs` elects to serve raw, so the hard line cap holds regardless of whether the guardrail fired

Uses `split_inclusive('\n')` (not `str::lines()`) to preserve CRLF byte-faithfully (#317 / ADR-002).

### cascade.rs: Empty-Output Fallback and Compact Marker

`cascade_for_token_budget` treats empty escalated output the same as `Ok(None)`: an empty string would satisfy any budget and silently suppress the fallback truncation path, violating #317. The cascade tracks `saw_empty_output` separately.

When all modes produced empty output (e.g., a Rust file containing only comments) the cascade recovers the raw source via `Mode::Full` and either:
- Returns `String::new()` if raw is also empty (no marker — nothing to elide)
- Line-truncates the raw source via `fallback_line_truncate` so the reader gets content

**`compact_marker_without_hint(output, hint)`** detects when `truncate_to_token_budget` dropped the remedy hint because the budget was too tight to fit it inline. When `true`, `cascade.rs` emits the hint on stderr instead (ADR-016 channel split; ADR-011 class-1, unconditional):

```
[skim] output truncated to the --tokens budget — SKIM_PASSTHROUGH=1 for full output
```

### `dispatch_for_wrapper` and `dispatch_explicit`

Two public entry points gate access to the shared `dispatch_inner(Surface, …)` core:

- **`dispatch_for_wrapper(name, args, analytics)`** — the wrapper surface (PATH symlinks). A one-line tag: stamps the call as `Surface::Wrapper` and delegates to `dispatch_inner`. The D3/D4/D5 wrapper gates live **inside** `dispatch_inner` behind `if surface == Surface::Wrapper { … }`, making it structurally impossible to call the shared core on the wrapper surface without those gates running.

- **`dispatch_explicit(subcommand, args, analytics)`** — the explicit surface (user typed `skim <tool>`). Tags the call as `Surface::Explicit` and delegates to `dispatch_inner` directly. No D3/D4/D5 gates are applied on the explicit surface — those are wrapper-surface concerns.

`Surface` is a `pub(crate)` enum (`Surface::Explicit`, `Surface::Wrapper`) that makes the dispatch path a compile-time discriminant rather than a runtime flag.

**An argument that is not valid UTF-8** (#720) never gets to these two. `main()` reads the arguments one time, with `args_os`, and gives such a command line to `dispatch_non_utf8`. A tool gets the same bytes with inherited stdio and no view, so no credential mask of a handler (`git`, `curl`) applies, as with `SKIM_PASSTHROUGH=1`. It is a usage error (exit 2) for a command of skim, a file read, `env` and `printenv`, and `skim <tool>` with a flag of skim before or after the tool name (not after `--`). The message shows the value only for a command of skim or a file read, because an argument of a tool can hold a credential. With `rewrite --hook`, skim exits 0 and writes only to `hook.log`. Do not call `std::env::args()`: it panics on such an argument.

**Wrapper gates D3/D4/D5** (all inside `dispatch_inner`, gated on `if surface == Surface::Wrapper`):
- **D3** checks `--help`, `-h`, `--version` and `-V` before `--` for raw tool help or version output. For `env` and `printenv`, only a help flag as the first argument can take this route.
- **`env` with a program**: `env_route` (`cmd/file/env.rs`) sends `env PROGRAM ARGS` to the real `env` on both surfaces, with inherited stdio, and skim reads or strips no flag from the program name on (`program_start`). The rewrite engine leaves this form alone, except when the shell can change a word up to the program (`env "printenv"`, `env -C "a b c" printenv`): that form still goes to skim, which masks an env view and runs any other program.
- **D4** (via `arg_matches_flag` + `skip_flags_for_tool`): tool-owned flags skim must not intercept (e.g., `rg --json`). `redaction_is_mandatory(subcommand)` blocks this gate for `env`/`printenv` — skipping it would serve unredacted credentials.
- **D5** (interactive-tool gate, via `interactive_tool_for` + `require_flags_for_tool`): if `interactive_tool_for(subcommand)` returns true and no required flags are present, exec via `run_inherited_passthrough` with inherited stdio so TTY line-editing works. `interactive_tool_for` asks "would this tool open a readline session?"; `require_flags_for_tool` asks "does the rewrite rule need this flag?" — both D4 and D5 use `arg_matches_flag` for consistent flag parsing.

### Force-Raw Marker: Accepted Limitations

The `{ppid}.{tool}.raw` sidecar marker gives PATH wrappers the hook's exact-byte decision. The hook sets or clears it after it reads the command, before it decides whether to answer.
The Gemini hook can supply this marker without a rewrite. See [The Stdout Destination Gate and Force-Raw Sidecar](../hook-binary-pinning/KNOWLEDGE.md#the-stdout-destination-gate-and-force-raw-sidecar) for the exits that leave the marker unchanged.

**A stale or missing marker can cost bytes.** Measured: 304 bytes delivered vs 6803 raw bytes when skim compressed into `| tee f` after the marker was absent (same-tool clear #514, or no hook). Three accepted limitations:
1. **No hook**: a bare wrapper invocation with no PreToolUse hook gets `fstat`-only behaviour (no marker).
2. **Same-tool clear (#514)**: a concurrent `git status` can clear a live `git log | tee f` marker because both share the `{ppid}.git.raw` key.
3. **PID reuse** (lossless): a recycled PID within the `FORCE_RAW_MAX_AGE` window (300 s) may cause the wrapper to find a stale marker and serve raw instead of compressing — extra raw bytes, none lost.

Limitations 1 and 2 cost bytes; limitation 3 fails toward lossless passthrough.

### `raw_override` — Consistent Baseline and Fallback Source

`Option<String>` field on `ParsedCommandConfig` carrying the user's literal (uninjected) command output. Three consumers:
1. **Guard baseline**: `savings_decision` compares compressed against `raw_override`
2. **Raw-fallback emission**: `emit_raw_passthrough` emits `raw_override` when present
3. **`SKIM_PASSTHROUGH=1` path**: emits `raw_override` verbatim instead of streaming the injected command

Only set for **read-only / idempotent** handlers. 

**The generalization is partial — verify per handler before assuming it applies.** Every `cmd/pkg/*` subcommand has the gap: its guard baseline is the output of the injected command. `git status` needs no override, because it runs only the typed command.

### `gh`: only `run watch` has a view

Into a pipe, `gh` prints compact text and tables. A view from `--json` fields leaves out facts that only the typed output has, such as the file and line of an annotation. So each `gh` command but `run watch` gives the output of the typed command: it has no rewrite rule, and `skim gh` (also the PATH wrapper) streams it through `run_raw_passthrough`. Do not add a `gh` view that adds `--json`. Piped text of `skim gh` or `skim gh api`, `--json` and `--show-stats` go through `run_tool` with `passthrough_parse`.

`run watch` (`cmd/infra/gh/run_watch.rs`) keeps the last screen byte for byte. A line of an earlier screen goes only if it has a known form (banner, run, section title, job, step). A new job or a new job symbol gives one line. Each other block, such as an annotation, comes out at the end if the last screen does not have it, because `gh` can leave an annotation out of a later screen. A count of the replaced screens stands before the last screen. The stream harness (`streaming.rs`) gives the parser no stderr: stderr goes out byte for byte, up to 1 MiB, with a marker above that. With `--exit-status`, the command runs as typed. `tests/cli_views_gh.rs` and `tests/cli_gh_raw_fallback.rs` hold these cases.

### `emit_raw_passthrough_exact` — Byte-Exact Sink for the ADR-001 `Passthrough` Verdict

`emit_raw_passthrough(raw)` guards a trailing newline (appends one if `raw` is non-empty and doesn't already end in one) — load-bearing for `cmd/log.rs` and for the `ensure_newline` mirror in `cmd/file/passthrough_stream.rs` (the streamed/buffered parity test), so the shared guard was left alone rather than flipped. `emit_raw_passthrough_exact(raw)` is a second sink — same shape, guard off — added specifically for the **ADR-001 `Passthrough`-verdict path**: on that verdict the served bytes are the wrapped tool's *own* stdout, and an appended newline the tool never emitted is an undisclosed divergence from raw at exit 0 with nothing on stderr — worse than cosmetic for a NUL-delimited format, which gains one extra empty record.

The test runners use it too (`run_test_runner` in `cmd/test/shared.rs`, and `cmd/test/go.rs`). Two other call sites, one of them measured dead: the generic tool arm in `cmd/execution.rs` (reachable, since the ADR-022 gate is git-only — measured on `skim curl -s file://<27B-body-no-trailing-newline>`: served 28 B instead of 27 B) and the git arm in `cmd/git/mod.rs` (measured **unreachable** today — every git format that is not newline-terminated, e.g. `-z`/`--null`/`--format=`, is now in `MACHINE_CONTRACT_FLAGS`, so ADR-022 routes it to `run_passthrough` before a savings verdict is ever computed; routed through this sink anyway as defense in depth against a future narrowing of that flag set). Pre-fix baseline measurement: `git status -z` served 51 B against 50 B raw — a trailing `0a` after the NUL terminator.

### `SKIM_PASSTHROUGH=1` Convergence Gate

Honored inside `cmd/dispatch.rs::dispatch_inner()`. The gate fires iff: `is_passthrough_mode() && !is_meta_subcommand(..) && !redaction_is_mandatory(..) && !handler_reads_stdin(..)`. So the hatch is not universal.

**Filter role must not fire**: `cat out.log | skim cypress run` pipes into skim for compression. The gate skips exec when `handler_reads_stdin` is true, preventing the piped payload from being discarded.

**The filter role is also assumed without a pipe of real data.** `handler_visible_args` removes the subcommand of `cargo`, `dotnet`, `go` and `swift` first, and the words in `HANDLER_CONSUMED_TOKENS`: the parsed subcommands of `biome`, `run` of `cypress` and `test` of `playwright`. `skim cargo test` then has no arguments, and without a terminal on stdin the gate does not fire. This is the usual case in an agent or CI. Test the hatch for these tools with a stdin that is no terminal.

**The gate itself gives the piped text back for one word of a package tool, `ruff` or `dprint`** (`PIPED_TEXT_WORDS`, for example `npm install`). The view of such a text names `SKIM_PASSTHROUGH=1`, and an install must not start for a reader of that line. The handlers add flags before they read stdin, so these words are not in `HANDLER_CONSUMED_TOKENS`: with an empty stdin the gate starts the typed command. This is only for a typed `skim`. A PATH wrapper always starts the tool, because stdin can belong to a loop of a script.

**Two facts for a run without a pipe of real data.** The build tools (`is_build_tool` in `cmd/dispatch.rs`) never read stdin, so the gate fires for them on every stdin. For a tool of the shared runner (`run_tool_inner` in `cmd/execution.rs`) the handler reads the stdin. If it is empty, the tool starts with the typed arguments, without a flag that skim adds. So the handler must give that runner the typed arguments with the subcommand. `ToolRoute::Query` lets it decide about stdin with other arguments (`route` in `cmd/lint/biome.rs`).

**The test runners follow the same rule.** `run_passthrough` in `cmd/test/shared.rs` answers for vitest, jest, playwright, cypress, dotnet, swift, pytest and go, and the shared runner for `cargo test` and `cargo nextest`. With an empty stdin, the typed command starts in the environment of the user, without `env_overrides`. `stream_passthrough_raw` starts it, so each stream stays on its own descriptor, each byte stays, and stdout has no size limit. `node_command` in `runner.rs` chooses the copy of a node tool (PATH, `./node_modules/.bin`, npx). The dispatcher removes the subcommand of some tools, so `ArgPreparation::passthrough` can put it back, but it must not add a flag. So `skim playwright` starts `playwright test`, and `skim cypress` starts `cypress run`: the hook writes these short forms. Known gap: the gate in `cmd/dispatch.rs` does not put the subcommand back. If it fires (`SKIM_PASSTHROUGH=1 skim playwright a.spec.ts`), the tool starts without `test`.

**`env` and `printenv` keep the mask on every path.** The guards are separate on purpose. Do not merge them, and do not remove one because another exists:
- `redaction_is_mandatory` (`cmd/dispatch.rs`) closes each path that serves raw bytes: the gate above, D3, D4, and the raw branch in `main.rs` for a redirect or a force-raw marker. A new raw path must ask it too.
- `never_passthrough: true` (`cmd/file/env.rs`) closes the hatch and the raw forward of a failed run in `cmd/execution.rs`. A failed run goes through the parser and keeps the exit code of the child.
- `skip_net_savings_guard: true` (same `CONFIG`) keeps the masked view when it is not smaller than raw.

### Lossy-View Marker (Text Mode): `lossy_view_marker`

Fires when the served view differs from raw bytes (byte-comparison, not hook-rewritten-from check). Class-1 marker — unconditional, not gated by `SKIM_DEBUG`. Returns `None` when `differing == 0` (lossless passthrough). Separate from `lossy_json_view_marker` which covers the JSON path.

### ADR-022 — Machine-Contract Passthrough Gate (`cmd/git/mod.rs`)

`has_machine_contract_flag(args)` is checked in `run()`'s match arm **ahead of** dispatch to `status`/`diff`/`fetch`/`log`/`show`/`commit`/`push` — a match routes straight to `run_passthrough`, so the flagged handler (and every `Completeness` row above) never runs at all for that invocation. Unknown subcommands are unaffected — they already stream through `run_raw_passthrough` in the `other` arm.

**Why a flag list, not a measurement.** "This output format is a machine contract" is a question about the caller's *intent*; the ADR-001 byte comparison structurally cannot answer it. Before this gate, a contract format survived only by coincidence of two blunt mechanisms — the net-savings guard (protects a format only while compression happens to lose, and reverses when repo state changes) and "non-zero exit ⇒ forward raw" (protects only failing invocations). Measured at `c2b4378`: `git log --stat -n 3` served 374 B against 32 733 B raw with **zero bytes on stderr** — the flag was swallowed without a trace, and all five of `--stat`/`--shortstat`/`--numstat`/`--name-only`/`--name-status` produced the identical 374 B.

**`MACHINE_CONTRACT_FLAGS`** is a closed set: record formats, stat blocks, exit-code and silence flags, `--graph`, caller formats, and diff markup that the renderer cannot read (`--word-diff`, `--output-indicator-*`). Read the const, not a copy of the list. A new contract flag is one entry there, not a check in a handler. `user_has_flag` matches it, also with `=value`. **`CONTRACT_SHORT_OPTS = &['z']`** matches anywhere inside a single-dash cluster (`git status -sz`) — deliberately cluster-aware, because `status.rs`'s own `CONFLICTING_SHORT_OPTS` scan already was, so an exact-token gate here would have been *weaker* than what already shipped. `-s`/`--short` is deliberately absent — that is a human-facing rendering `status.rs` translates faithfully, not a contract.

**The error modes are asymmetric, and that asymmetry is why the gate over-includes.** A false positive costs nothing that matters: the reader gets byte-faithful raw git, and `run_passthrough` records `parse_tier == "passthrough"` — **guard-neutral**, not graded by ADR-001 at all. A false negative is the whole defect class: a NUL-delimited / tab-framed / exit-code-bearing stream gets reshaped into prose, silently, at exit 0, with no ADR-011 class-1 marker. Two deliberate consequences follow: the gate is **not** separator-aware (a pathspec literally named `--stat` after a bare `--` also serves raw — over-inclusion can only turn a match into a bigger match, never manufacture a false negative), and short-cluster matching scans every character of a single-dash token (`git log -Szebra` — the pickaxe value merely containing a `z` — also serves raw).

**`--json` disarms the gate, conditionally — and this is the one place where `--json` and the over-inclusion asymmetry point in opposite directions.** `json_disarms_the_gate(subcmd, args) = caller_requested_json(args) && !json_envelope_would_misreport(subcmd, args)`. `--json` is itself a flag the caller typed, and what it names is *skim's own* machine contract — the JSON envelope, emitted through `emit_json_envelope` with its mandatory `Completeness` and class-1 marker — so disarming for it is not the false negative the asymmetry warns about, **provided the envelope it produces is true**. `json_envelope_would_misreport` is `subcmd == "log" && log::commit_shape_is_broken_by(args)`: `parse_log` reads exactly one shape (the `%h`-prefixed line `run_log` itself injects), so a flag that **replaces** that shape (`--format`, `--pretty`), **replaces its record separator** (`-z`, `--null`), or **prefixes** it (`--graph`) leaves nothing for `is_commit_line` to match and the JSON count collapses to a **false** `"no commits"` — measured on a 3-commit fixture: `log --graph -n 2 --json` served 69 B claiming `"no commits"` against 369 B raw; `log --stat -n 2 --json` served 266 B correctly claiming `"2 commits"` against 605 B raw, because the stat family only *appends* a block beside the shape rather than breaking it. That split is `log.rs`'s business (`log::commit_shape_is_broken_by`), not the gate's own; every other gated subcommand's `--json` always disarms.

**`--mode` never disarms — it is stripped instead.** `strip_git_view_flags(args)` removes a bare `--json` and `--mode`/`--mode=<val>` from the argv that reaches `run_passthrough`'s child `git` (nothing is dropped at or after a bare `--`, matching `extract_json_flag`/`extract_diff_mode`/`dispatch::strip_skim_flags`). After a bare `--mode` (no `=`), the next token is consumed only when `rskim_core::Mode::parse` accepts it as a mode name (`--numstat --mode structure HEAD~1` forwards `--numstat HEAD~1`); any other token (`--stat --mode HEAD~1`) stays in the forwarded argv, because dropping a real revision or pathspec makes git answer a different question at exit 0 (diff against the index instead of `HEAD~1`). The rule is not value-aware for other flags: `commit -q -m --mode -a` still loses its `--mode` message (a known gap listed in Rules). This is deliberately **narrower** than `dispatch::strip_skim_flags`: `--max-lines`/`--tokens`/`--last-lines` are left alone here, because no git handler implements them — measured, `skim git log -n 2 --max-lines 10` is `fatal: ambiguous argument '10'` with or without a contract flag, so stripping them would turn a hard error into a silently **unbounded** serve (a bound the tool can exceed is not a bound). Any drop is `SKIM_DEBUG`-gated (a no-loss, class-2 notice — the reader gets git's own bytes for a payload that had no skim view to select, a lossless raw fallback, not a loss-bearing one).

**`run_passthrough` is the one sink for the ADR-022 gate, the gates of `show.rs` (`PASSTHROUGH_FLAGS`/`ShowMode::MultiRef`) and the text output of `commit`, `fetch` and `push`.** Filtering inside `run_passthrough` rather than at each call site means a call site cannot reintroduce the leak by forgetting to filter, and narrowing `MACHINE_CONTRACT_FLAGS` cannot bring it back either.

**What `run_passthrough` writes and returns.** On exit 0, both streams go out byte-for-byte and the analytics record carries the buffer unchanged. On any other exit (including signal kill, `exit_code: None`), and for `fetch` and `push` on each exit, `scrubbed_if_changed` applies the shared URL user-info scrub to each *whole* stream; it returns `None` when nothing changes, so the original buffer is written and recorded without a copy. The exit code is `ExitCode::from(crate::cmd::execution::exit_code_from_status(exit_code))`: git's own code, clamped to 1..=255, with a signal kill mapped to 1 (fail-closed). The other git handlers use the same function. `show.rs` keeps its own `PASSTHROUGH_FLAGS` list — `MACHINE_CONTRACT_FLAGS` is now a strict superset reached first, so `show.rs` is unaffected; `--raw` was the last entry `show.rs` carried alone before being hoisted here.

### git status: the view comes from git's own long output

`status.rs` runs the typed command once and parses that text. There is no `--porcelain` run. A view exists only if each line has a known form: `On branch`, one tracking line, the three file lists, the hint lines of `HINTS`, the last lines of `FOOTERS`, and three notes that the view keeps as they are (stash count, sparse checkout, `No commits yet`). Each other line gives git's own text. So a rebase, merge, cherry-pick, revert, bisect or am, an unmerged path, a detached HEAD, a submodule with changes, `-s`, `-v`, `--ignored` and a translated git all give raw output. Stderr always shows. `--json` with no view holds each line of git (`every_line`).

### tree: depth and count limit

`cmd/file/ls.rs::tree_view` leaves out only names: those deeper than `MAX_TREE_DEPTH` and those past `MAX_DISPLAY_ENTRIES`. `elision_marker` is its first line, with the exact count and the `SKIM_PASSTHROUGH=1` hint. A name with a note (`[error opening dir]`) and each other line stay. With nothing to leave out (also `-J`, `-X`, `-H`) the text of `tree` goes out. skim adds no argument, so the raw body is the typed command.

### git log: run_stdout_degrade + Unconditional Elision Marker

Uses `runner.run_stdout_degrade_through()` with a 64 MiB (`MAX_OUTPUT_BYTES`) ceiling. When truncated, an **unconditional elision marker** is appended (ADR-011 class-1). No commit count cap (ADR-010). Gated by ADR-022 ahead of dispatch — `log`'s own former `--format`/`--pretty` gate is hoisted into the shared one; `log::commit_shape_is_broken_by` is the predicate consulted by `json_envelope_would_misreport` (above) to decide which of `log`'s contract flags stay armed under `--json`.

**Hidden parts of commits (#761).** The text view has no commit bodies, notes or parent ids of merges. `with_hidden_parts` (`log_text.rs`) adds three parts to the injected format, each before a NUL: the first two columns of the body, the first two columns of the notes (empty under `--no-notes`), and the fields of git's default text. `LogReader` takes them out of the stream before the 64 MiB limit counts it, so they do not shorten the log. It counts the commits with a body, with notes and with more than one parent. The short log gives one stderr notice before stdout. It names the full hashes, exact dates and email addresses that the view leaves out. It also gives the counts that are not zero. `--abbrev-commit` does not add full hashes to the notice. `--oneline` and `--json` use a format without hidden parts. A line that git adds between two commits (`log.showSignature`) stays in the view. The stderr of git always shows. If the config or a terminal makes git show ref names, `shows_decorations` adds `%d` to the format.

**The raw count is the typed command.** Stats records the default text that skim builds from the hidden fields, not the text of the injected format. Do not start a second `git log` for it: a walk of the history can take seconds. Skim keeps at most 1 MiB of this text. The short view stands in for later commits, so the count is then too low and never too high. The same text gives a budget for the short log and its notice. If they do not fit, or the first commit exceeds the count limit, skim streams the typed command. The 64 MiB view marker still applies if the view itself reaches that limit. With `format.pretty` or `log.abbrevCommit` in the git config, skim streams the typed command without a view. The config check ignores `GIT_CONFIG`, as `git log` does. These streams use the same path as an unknown log option: no URL scrub, stats or analytics row.

**Closed list of options for the short view.** Without `--json`, `run_log` makes the short view only if each option before `--` is in `COMMIT_SELECTION_FLAGS`, or is `-5`, `-n`, `-S` or `-G`. Any other option streams git's own output, so an unknown option never drops content. Add an option only if it selects, orders or shortens commits. Keep out an option that asks for more, such as `-p`, `-L` or `--date`.

### git diff: Raw Budget, Line Numbers and `~` Lines

- **Coverage check.** `diff_coverage` (`diff/parse.rs`) checks each line of the diff, and each hunk against the counts of its header. `Unknown` (a combined diff of a conflict, a `--summary` or `--submodule=log` line, a colored line) gives raw output, also inside the `--json` envelope. `Partial` (mode change, symlink or program as a new file, copy, binary file added or deleted) gives raw text and a `Lossy` envelope. `git show` adds `header_is_known`: a signature check, ref names or a second commit give raw output. Its header line has the commit date. The stderr of git shows byte for byte in `status`, `log`, `diff` and `show`.
- **Raw budget.** The text view is served only if it is smaller than the raw diff in bytes and tokens. Each added byte in the view uses this budget. If the view is too large, the reader gets raw and loses the context lines.
- **One number column, two files.** A `-` number is a line of the old file. A `+` or space number is a line of the new file. The column can repeat or go backward at a `-`/`+` boundary. This is correct.
- **Do not add a second number column.** It does not fit the raw budget. `tests/cli_git_diff_budget.rs` checks this with `TWO_COLUMN_BYTES`. Do not change that constant to make the test pass.
- **`~` marks a declaration line that skim adds from outside the hunk.** It has a prefix of its own because a space would look like a context line from git.
- **No legend in the output.** `print_diff_help` and the README explain the prefixes. Change both when a prefix changes.
- **`write_hunk_boundary` prints no `@@` line for a file with one hunk.** The raw-hunk view keeps it if git names a function or type after `@@`. The patch in `--json` always has `@@`, because a patch without it is not valid.

### git show `<rev>:<path>` — ADR-022 Verbatim Default (supersedes `AD-GIT-SHOW-PSEUDO`)

`run_show_file_content` uses `run_stdout_bytes_degrade` to capture the blob. `select_file_content_view` maps no `--mode` or `--mode=full` to `Verbatim`. For a complete blob, that branch skips language detection and the guardrail. Other modes use `rskim_core::transform_auto` only on valid UTF-8. The blob path selects the grammar, so `.tsx` uses TSX. If the guardrail serves a changed view, skim prints an unconditional notice.

**`Mode::Full` takes the same Verbatim branch rather than routing through the transform** — `Mode::Full` is defined as "no transformation," so serving the blob verbatim honours it exactly without making byte-faithfulness contingent on tree-sitter parsing the blob or the guardrail's tie-rule electing raw, neither of which has any say in what `full` means.

`extract_show_mode_flag` removes skim's `--mode` option before the child `git show` starts. `strip_git_view_flags` serves that purpose on the separate machine-contract path.

**KB-INV-3 — blob bytes.** The raw paths use `write_bytes_to_stdout`, even for binary blobs or blobs without a final LF. A capture above 64 MiB returns the byte prefix with one notice and skips any mode request. A transformed mode on a complete non-UTF-8 blob returns the raw bytes with an explicit notice. A lossy text copy for stats or analytics does not enter stdout.

**Pseudo mode on Rust is token-neutral, so the `Transformed` branch is unreachable at the CLI for that language.** `rskim-core`'s Rust `PseudoRules` has empty `strip_kinds`/`strip_keywords`; the declaration-terminator/array-length `;` removal is its only content-affecting lever, and that removal was measured token-neutral (205 semicolons removed, 1129 → 1129 BPE tokens, 0.0%, because the tokenizer folds `;` into an adjacent token). Since `guardrail::apply_to_stderr` keeps the transformed side only when strictly smaller in *both* bytes and tokens, its `Keep` branch is unreachable for Rust input at any size that has been measured — `skim git show HEAD:foo.rs --mode=pseudo` on a Rust file resolves to the raw blob via the guardrail, and silently (no class-1 marker fires, because `served_transformed` is false). This is a property of the transform, not of `show.rs` specifically — it applies to any caller of `rskim_core::transform(_, Language::Rust, Mode::Pseudo)`, including the plain file-read path in `process.rs`.

## Cloud, network and database views

These handlers build a view as text (`ParseResult<String>`), so each line that stays is byte for byte. They do not add a flag to the typed command.
- **`terraform plan` / `apply`** (`cmd/infra/terraform.rs`): the view leaves out whole progress lines (`Refreshing state...`, `Reading...`, `Still ... elapsed]`) and the legend of the action symbols, behind a line that counts them. From `Outputs:` or `Changes to Outputs:` on, no line goes: an output value can have lines that are not indented. Each other line stays, `-json` output too. Never add `-json`: it skips the approval prompt.
- **`aws`** (`cmd/infra/aws.rs`): skim adds no flag. The view is the same JSON without the whitespace between its tokens (`compact_json` in `cmd/infra/mod.rs`), so no key or `NextToken` goes and no number changes. Raw for `aws s3` (it can print the bytes of an object), for a typed `--output` other than `json`, and for each text that is not one object or array.
- **`curl`** (`cmd/infra/curl.rs`): a body is raw, or the same JSON without whitespace. Before all other work, `mask_output` (an `OutputFilter` of `run_tool_filtered`) writes `***` for the value of `Authorization`, `Proxy-Authorization`, `Cookie`, `Set-Cookie` and the usual key and token headers (`credential_headers!`): in the `> ` and `< ` lines of `-v`, in `* [HTTP/n]` and cookie-store lines, in each header block of `-i`/`-I` (`next_header_block`: more than one address gives more than one block, and a block can start in the middle of a line; a block needs a status line with CRLF, or any line end if the first line of the output is a status line with LF, so a body with CRLF lines that looks like an HTTP answer can show `***`), in each header line on stderr (`-D /dev/stderr`), in stdout that holds the messages of curl (`--stderr -`) and in a cookie jar (`-c -`). It covers each path that captures the output, a failed run too, and writes the count on stderr before the body. Not covered: `SKIM_PASSTHROUGH=1` (it streams curl), the dumps of `--trace`/`--trace-ascii`, `-w` texts such as `%{header_json}`, a wrapper run with a skip flag of the `curl` rule, a header with another name, and a secret in a URL or a body. Keep the masking: it is why the hook rewrites `curl` in auto mode.
- **`wget`** (`cmd/infra/wget.rs`): stdout (the body of `-O-`) is raw. An `OutputFilter` takes whole dot-progress lines out of the stderr of a passed run, behind a count line, only if that is shorter. The bar form stays.
- **`dig`** (`cmd/infra/dns/dig.rs`): a view only if each status is `NOERROR` and each line has a known form. It leaves out the version and option lines, the EDNS lines, `WHEN`, `MSG SIZE` and blank lines.
- **`psql`** (`cmd/db/psql.rs`): a view only for one whole aligned table. The rule under the header gives the place of each value, so a `|` in a value stays. A row count that does not match the footer (two results, a value with a line break) is raw. `DbResult` renders names and rows with TABs, then `(N rows)`.
- **`mysql`, `sqlite3`, `nslookup`** have no parser and no rewrite rule: their text has no padding or noise to leave out. `run_without_view` streams the typed command. With no argument and piped text, the text goes out and no program starts, so a text to read never becomes a command for a database. The names stay registered, so an old wrapper link still works, and `interactive_tool_for` gives their wrappers the terminal.

## Error Handling

Unexpected exit codes forward raw before ANSI stripping. Signal kill (`exit_code: None`) is always `UnexpectedFailure` with an unconditional stderr notice (loss-bearing; class-1). No-loss fallback banners are debug-gated (ADR-011 class-2).

**Exit codes of skim itself** (`main.rs`): `0` success, `1` general error, `2` parse error, `3` unsupported language. A wrapped tool gives the code of its child, so the same number can have two meanings: `skim make` without a makefile gives `2` from make. `build-parsers` has the rules for child codes (KB-INV-11, KB-INV-12).

## Anti-Patterns

**Constructing a `--json` response without an explicit `Completeness` value.** `Completeness` has no `Default`; the compile error is the enforcement. Do not add `#[derive(Default)]` to work around it — that silently labels every new handler as `Complete`.

**Using the deleted `ViewClass` type.** It was replaced by `Completeness`. Searching for `ViewClass` in imports indicates a stale branch.

**Adding a direct `writeln!` into `render.rs` instead of routing through `emit_source_line`.** Two bugs at once: the `EmittedCursor` is not consulted (duplicate line) and the `Marker` is not stamped (added-as-context corruption). `verify_ast_render` catches the marker mismatch — but the fallback to raw hunks means the user loses AST context without warning.

**Assuming the ADR-001 net-savings guard catches content corruption.** The guard measures compressed bytes vs. raw bytes. Wrong breadcrumbs that are shorter than raw pass the guard. Only `verify_ast_render` (content equality) catches this class.

**Returning `Passthrough(output.stdout.clone())` from a pure-passthrough handler.** Use `RawPassthrough` instead.

**Setting `skip_ansi_strip: false` for any wrapper returning `RawPassthrough`.** Even the ESC-scoped scanner removes ESC sequences that may be legitimate content bytes (PF-006, ADR-012).

**Treating `AheadBehind::Absent` as `Counts(0, 0)`.** Absent means the remote ref is gone.

**Adding a commit cap to git log.** ADR-010 forbids this.

**Placing a security control (redaction, sanitization) inside only one branch of the fidelity guard.** The `env` and `printenv` mask has separate guards for this reason; see the convergence gate section.

**Sizing a test fixture until the guard agrees instead of fixing the behavior.** `decide()` grades on output SIZE — fixture size is a free parameter that flips the guard verdict without touching behavior (PF-027).

**Firing `lossy_view_marker` on lossless passthrough paths.** A no-loss raw-fallback notice is ADR-011 class-2 and must be `SKIM_DEBUG`-gated.

**Pinning branch-only SHAs in tests.** Branch refs vanish on squash-merge; CI uses a depth-1 checkout that resolves no history. Pin commit SHAs that are reachable from main, or the Test Suite job will report "unknown revision". (The CI Test Suite job uses fetch-depth 0 — a depth-1 checkout cannot resolve historical SHAs.)

**Widening `MACHINE_CONTRACT_FLAGS` on a hunch, or narrowing it on a hunch.** The set is deliberately over-inclusive (asymmetric error cost, above) — a proposed addition or removal needs a measurement against the live binary, the way every current entry has one in `mod.rs`'s doc comments, not just a plausible argument.

## Gotchas

**`Completeness::Lossy` fires `lossy_json_view_marker` unconditionally.** It is ADR-011 class-1 — not gated by `SKIM_DEBUG`. Handlers that summarise (lose) content must declare `Lossy`, even when the summary is high-quality.

**`LineTermination` is load-bearing, not cosmetic.** `LineTermination::None` preserves the generic path's byte contract. Changing it silently moves a stdout byte on every parsed-command `--json` invocation.

**`passthrough_strips_json` is the single source of truth for the `--json` strip predicate.** It is tested by a sync-guard alongside `strip_skim_flags`. If a new tool gains skim-owned `--json`, update both functions.

**`verify_ast_render` runs for ALL modes, not just Default.** It catches duplicate lines, backward line numbers, and added-as-context rendering for every mode.

**`to_json_envelope()` panics on `RawPassthrough` at runtime.** The `unreachable!()` is intentional — `execution.rs` handles this path before `serialize_output`.

**KB-INV-3 — stdin bytes.** `skim -` and `skim log` use `copy_stdin_raw` in passthrough mode. It streams without a size cap or UTF-8 conversion and flushes stdout. A closed stdout pipe exits 141 on Unix. Wrapped filters are separate: their `handler_reads_stdin` gate can block exec passthrough, and text filters can replace invalid UTF-8.

**File read failures.** A regular file that exceeds the input cap or is not UTF-8 gives the full-output hint. Passthrough streams its bytes before the text checks. Devices, pipes and background re-reads get no hint from the capped reader. Stdin, search and graph have separate readers.

**`compact_marker_without_hint` is a string scan, not a structural check.** It looks for `"lines truncated)"` and absence of the hint literal. Do not change the marker wording without updating this function.

**Post-guardrail truncation fires for any language when ADR-001 serves raw.** The `passthrough_with_truncation` call in `process_file` applies `--max-lines`/`--last-lines` to whatever `final_output` is — including the raw source the guardrail elected to serve.

**Force-raw marker: compression into `| tee f` is possible** when the hook fires before `set_force_raw` (five early returns) or when the same-tool clear (#514) deletes a live marker. "Never byte loss" is an aspirational goal, not a verified invariant.

**The ADR-022 gate is evaluated before dispatch, so it sees the raw argv — including tokens after `--`.** It is deliberately not separator-aware (see the asymmetry argument above); do not "fix" this by routing it through `args_before_separator`, which would only manufacture false negatives.

**The passthrough scrub is failure-only (`KB-INV-1`).** A successful `git log` that prints a URL with user-info is served as git wrote it; only a non-zero exit scrubs. Do not move the scrub ahead of the exit-code check. The failure case is pinned by `failed_gated_push_strips_url_user_info_from_remote_output` in `cli_git_contract_flags.rs`: a rejecting local remote relays the text, while a closed port does not discriminate, because git already strips user-info from its own message.

**A value-less `--mode` is ambiguous to the strip (`KB-AP-3`, `KB-AP-4`).** `Mode::parse` is the only discriminator, so a revision or path that happens to spell a mode name (`structure`, `full`) after a bare `--mode` is still consumed.

**`git show`'s `--mode=pseudo` on a Rust blob is a documented no-op via the guardrail, not a bug to chase.** See the git show subsection above — Rust's pseudo `PseudoRules` are token-neutral, so the transformed view can never win the guardrail's strictly-smaller check.

## Key Files

- `crates/rskim/src/output/fidelity.rs` — `decide()` (unified L2 gate); `Completeness` (replaces deleted `ViewClass`); `FidelityDecision`; `remedy_for`; `RemedyCtx`; `passthrough_strips_json` (colocated in dispatch.rs); `view_differs`
- `crates/rskim/src/output/mod.rs` — `ParseResult` enum; `strip_escape_sequences` (ESC-scoped, preserves TABs, `MAX_SEQ_SCAN=2048`); `lossy_view_marker` (text mode; handles single and multi-file); `lossy_json_view_marker` (JSON mode); `mode_class_label`; `elision_marker`
- `crates/rskim/src/cmd/dispatch.rs` — `dispatch_for_wrapper()` (thin tag → `Surface::Wrapper`); `dispatch_explicit()` (→ `Surface::Explicit`); private `dispatch_inner(surface, …)` (shared core; D3/D4/D5 wrapper gates live here behind `if surface == Surface::Wrapper`); `redaction_is_mandatory()`; `Surface` enum; `strip_skim_flags`; `passthrough_strips_json`; `MULTI_LEVEL_DISPATCHERS`; `HANDLER_CONSUMED_TOKENS`
- `crates/rskim/src/cmd/execution.rs` — `emit_json_envelope(json, completeness, tool, elided, terminate)` (single JSON sink); `LineTermination`; `stream_passthrough_raw`; `emit_raw_passthrough`; `emit_raw_passthrough_exact` (byte-exact sink for the ADR-001 `Passthrough` verdict); `emit_raw_passthrough_split` (stdout/stderr on separate descriptors); `emit_signal_notice_if_due` (the one writer of the signal line); `savings_decision`; `RawPassthrough` fast-path; ANSI strip step; `raw_override` consumers; `never_passthrough` gate
- `crates/rskim/src/process.rs` — `passthrough_with_truncation(text, language, max_lines, last_lines)` (uses `elision_marker_line`; CRLF-safe via `split_inclusive`); `write_result_and_stats`; guardrail integration; `view_differs` computation
- `crates/rskim/src/cascade.rs` — `cascade_for_token_budget`; empty-output guard (`saw_empty_output`); `compact_marker_without_hint`; `fallback_line_truncate`; ADR-016 stderr channel split
- `crates/rskim-core/src/transform/utils.rs` — `elision_marker_line(language, elided, side, hint)` — canonical elision marker builder; language-prefix/suffix; Markdown hint-inside-comment rule
- `crates/rskim-core/src/transform/pseudo.rs` — `PseudoRules` per language; Rust's is empty `strip_kinds`/`strip_keywords` (comment on the file header, and inline at the `;`-guard site) — the basis for "pseudo mode on Rust is guardrail-unreachable" above
- `crates/rskim/src/cmd/file/mod.rs` — `passthrough_parse` shared implementation; `passthrough_config()` factory
- `crates/rskim/src/cmd/file/diff.rs` — pure passthrough (no parser); `CONFIG` with `skip_ansi_strip: true` and `expected_exit_codes: &[1]`
- `crates/rskim/src/cmd/git/mod.rs` — `run()` dispatch; ADR-022 machine-contract gate: `MACHINE_CONTRACT_FLAGS`, `CONTRACT_SHORT_OPTS`, `has_machine_contract_flag`, `args_match_flag_set`, `caller_requested_json`, `json_disarms_the_gate`, `json_envelope_would_misreport`, `strip_git_view_flags`; `run_passthrough` (shared raw sink for the gate plus 5 per-command gates; failure-only URL user-info scrub via `scrubbed_if_changed`; exit code through `execution::exit_code_from_status`)
- `crates/rskim/src/cmd/git/diff/render.rs` — `emit_source_line`; `EmittedCursor`; `verify_ast_render` (4 checks, all modes); `render_raw_hunks`
- `crates/rskim/src/cmd/git/status.rs` — `parse_status`, the known forms of git's long status output
- `crates/rskim/src/cmd/git/log.rs` — `run_stdout_degrade`; unconditional elision on truncation; `Completeness::Lossy`; `commit_shape_is_broken_by` (consumed by `json_envelope_would_misreport` in `mod.rs`)
- `crates/rskim/src/cmd/git/show.rs` — `FileContentView`, `extract_show_mode_flag`, `run_show_file_content`, `blob_cap_marker`; the commit view uses the `Completeness::Reencoded`/`Lossy` split and sets `is_show: true` for `render_diff_file`.
- `crates/rskim/src/cmd/git/diff/mod.rs` — `Completeness::Reencoded`/`Lossy`; its own former `--stat`/`--name-only`/`--check` passthrough gate is now hoisted into the shared ADR-022 gate in `cmd/git/mod.rs`
- `crates/rskim/src/cmd/session_sidecar.rs` — `set_force_raw`/`read_force_raw`; `{ppid}.{tool}.raw` key; wildcard fallback; 300 s reap clock
- `crates/rskim/src/runner.rs` — `CommandRunner`; `MAX_OUTPUT_BYTES` (64 MiB); `run_stdout_bytes_degrade` preserves stdout bytes for blobs; text capture still decodes invalid UTF-8 with replacement.

## Related

- **ADR-001**: Net-savings guard — byte comparison baseline, token fallback; the guard is blind to content-substitution corruption (only `verify_ast_render` catches that); marker bytes can tip it to raw
- **ADR-011**: Elision markers (class-1, unconditional) vs. raw-fallback banners (class-2, `SKIM_DEBUG`-gated); `lossy_json_view_marker` is class-1; `compact_marker_without_hint` triggers a class-1 stderr emission
- **ADR-016**: `--max-lines N` = N total incl. marker, N=1 exception; tight `--tokens` = count on stdout, remedy on stderr (the compact-marker channel split)
- **ADR-022**: Machine-contract passthrough gate for git — a closed flag/syntax set served raw ahead of and independent of the ADR-001 verdict; supersedes `AD-GIT-SHOW-PSEUDO` for `git show <rev>:<path>` blob extraction
- **PF-019**: Mode is a correctness boundary; `verify_ast_render` covers all modes, not just Default
- **PF-024**: Guard baseline and fallback must use the user's literal command output, not the injected-flag output; `raw_override` is the fix, but NOT yet ported to `cmd/pkg/*`
- **PF-025**: Proposed invariants must be tested against known-corrupt inputs
- **PF-027**: Resizing fixtures until the guard agrees is a silent revert; always verify by diffing bytes
- Feature: `hook-binary-pinning` — the B1 `SKIM_PASSTHROUGH` gate and D3/D4/D5 wrapper gates inside `dispatch_inner`, force-raw sidecar architecture, and cross-surface conformance testing are shared between the two feature areas
- Feature: `build-parsers` — the PATH-resolvability check lives in the rewrite engine (`cmd/rewrite/engine.rs`), upstream of the wrapper/explicit surfaces documented here, and runs only after a rule or a `cat`/`head`/`tail` handler has produced a rewrite; `runner::program_resolves` is a sibling of `CommandRunner` in the same file and takes only a program name the caller can already act on
