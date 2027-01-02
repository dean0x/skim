---
feature: build-parsers
name: Build Tool Output Parsers
description: "Use when adding or changing a build parser (cargo, tsc, make, gradle, maven), the rewrite engine, or the npx project-local launcher. Keywords: three-tier, run_parsed_command, ExitDisposition, --via-npx, Launch."
category: component-patterns
directories: [crates/rskim/src/cmd/build/, crates/rskim/src/cmd/]
referencedFiles:
  - crates/rskim/src/cmd/build/mod.rs
  - crates/rskim/src/cmd/build/cargo.rs
  - crates/rskim/src/cmd/build/tsc.rs
  - crates/rskim/src/cmd/build/make.rs
  - crates/rskim/src/cmd/build/gradle.rs
  - crates/rskim/src/cmd/build/maven.rs
  - crates/rskim/src/output/mod.rs
  - crates/rskim/src/output/canonical.rs
  - crates/rskim/src/cmd/mod.rs
  - crates/rskim/src/cmd/execution.rs
  - crates/rskim/src/cmd/dispatch.rs
  - crates/rskim/src/cmd/security.rs
  - crates/rskim/src/cmd/registry.rs
  - crates/rskim/src/cmd/test_utils.rs
  - crates/rskim/src/runner.rs
  - crates/rskim/src/cmd/rewrite/indefinite.rs
  - crates/rskim/src/cmd/test/cargo.rs
  - crates/rskim/src/cmd/test/shared.rs
  - crates/rskim/src/cmd/rewrite/rules.rs
  - crates/rskim/src/cmd/rewrite/compound.rs
  - crates/rskim/src/cmd/rewrite/acknowledge.rs
  - crates/rskim/src/cmd/rewrite/engine.rs
  - crates/rskim/src/cmd/rewrite/hook.rs
  - crates/rskim/src/cmd/rewrite/types.rs
created: 2026-05-14
updated: 2026-12-24
version: 24
---

# Build Tool Output Parsers

## Rules

These rules cover the project-local npx launcher, help dispatch and stdin policy. See Anti-Patterns and Gotchas for other build parser rules.

- **KB-INV-1** `--via-npx` is skim's own flag and exists on the explicit surface only. Only `dispatch_explicit` calls `take_via_npx`. The wrapper surface never reads the flag, so a link named for a tool cannot be sent to npx by an argument. The flag has one valid place: right after one of the tool's flag tails (`rules::npx_flag_tails`). Any other `--via-npx` stays in the tool's arguments.
- **KB-INV-2** Every place that starts a child asks `Launch::resolve` first: `obtain_output` and `stream_passthrough_raw` in `execution.rs`, `run_parsed_command` in `build/mod.rs`, `run_inherited_passthrough` in `dispatch.rs`, and `run_passthrough_streamed` in `file/passthrough_stream.rs`. A new start site must do the same. Otherwise it ignores the npx request.
- **KB-INV-3** When the project-local bin is gone at start time, skim starts nothing: no `npx`, no bare tool. It prints an `error:` line and a `hint:` line and exits 127 (`LocalBinGone::report`).
- **KB-INV-4** A failed npx start (non-zero exit or signal, and empty stdout) is npm's text. Both capture sites forward it raw with the same exit code, before `classify_exit` and before any parser: `obtain_output` and build `run_parsed_command`.
- **KB-INV-5** The npx request is one process-wide `OnceLock` (`NPX_REQUEST` in `runner.rs`). Only `request_npx` sets it, only `dispatch_explicit` calls that, and only `Launch::resolve` reads it. No unit test sets the latch. Tests drive the pure `Launch::plan`.
- **KB-INV-6** `RewriteResult.npx_tool` comes from `rules::npx_local_tool` (a rule in `NPX_LOCAL_BIN_RULES`). In a compound command only the first segment keeps it. A later `npx` segment stays as typed, because an earlier `cd` can move it out of the checked folder.
- **KB-INV-7** `wants_skim_help` checks exact `--help` and `-h` tokens before `--`. The caller owns the empty-argument rule. File, infra and database handlers check only `--help`. A bare `--` as the first cargo argument goes to cargo unchanged.
- **KB-INV-8** `should_read_stdin` decides filter eligibility. It waits only for a socket (Unix): a socket that sends nothing for 300 ms is not a filter input. Then skim prints one notice, and each child gets a null stdin through `stdin_wait::child_stdin()`. Use `child_stdin()` in each new start site. Read-only query routes opt into `StdinRead::IfReady`, which uses the same window for a pipe too. All other filters read a pipe to EOF.
- **KB-AP-2** A rewrite of `npx <tool>` must start the project tool. Put the rule in `NPX_LOCAL_BIN_RULES`. Prove the typed arguments reach the project tool, not a tool on `PATH`. Do not rewrite the `npx` test runners.
- **KB-AP-3** Do not give the file system a tool name taken from command text. The name comes from `NpxTool::bin` only. Do not cache `local_node_bin`, and do not put its answer in the `program_resolves` cache: the answer depends on a folder and the folder can change.
- **KB-AP-4** Do not assume `npx prettier --check` is only an acknowledged command. It is in the rule table (`NPX_LOCAL_BIN_RULES`) and in `ACK_PREFIX_PATTERNS`. The `skim rewrite` CLI checks the acknowledge list first and echoes the typed command. The PreToolUse hook does not read that list and returns `skim prettier --via-npx <rest>`.
- **KB-AP-5** Do not expect `skim rewrite` or `discover` to probe `node_modules/.bin`. Only the PreToolUse hook does (`hook_cwd`, `local_bin_probe`, `hook_rewrite`). A failed probe, or an unknown folder, leaves only the first `npx` segment as typed. The other segments of a compound still rewrite, so a segment that masks output (`env`, `printenv`, `curl`) keeps its rewrite, also in auto mode. A command with nothing else to rewrite gets no response, and nothing goes to stderr. Do not add a match arm that drops a whole compound for a failed probe.
- **KB-AP-6** Do not print the tool's install hint for an npx start. `Launch::install_hint` gives `None` there, and `Launch::spawn_error_line` names `npx`. A global install does not help `npx --no-install`.
- **KB-INV-9** Use `served_view` for Bash savings in `discover`. The after-run hook uses the same function. Measure stored output and charge for the notice. Do not start the command.
- **KB-INV-10** A run gets a view only if the parser proved that it knows each line (or field) that the view leaves out. A failed run also needs a view that shows a failure, and a run that passed must not read as a failed one. The check is `raw_unless_view_is_proven` (`cmd/execution.rs`), which asks `RunView::may_replace_raw`; each `ReportsFailure` summary answers with `reports_failure` and `is_complete`. The shared runner calls it for each view of its parsers, so a new handler gets it without work. The build, test and npm runners call it with their own text. An infrastructure or database result has no failure count, so its proof answers both questions. `FileResult` and the `String` of `npm run` are not checked there: the file handlers return `RawPassthrough` for the text of the tool, `env` must never give way to raw, and `npm run` checks its typed result first. A new parser starts as not complete. Call `complete_if(proof)` only with positive evidence: each line or each field of the report is in the summary or the failure context, or it is known as harmless. A line that the parser knows but does not show is not harmless. A pattern for a harmless line matches its exact form, not its first word, because a test can print the same word. A search for bad words is no proof, and `complete_if(true)` is never right. The JSON report of a tool can hold less than its default text (vitest), so a full read of the report is not always a proof. Without the proof skim prints the tool's own text, which is stdout. Only an empty `[]` or `{}` that skim asked for goes away (`own_failure_text`). A run that passed with a summary that reads as failed (`reads_as_failed_run`) gives the own text too. `tests/cli_failed_run.rs` runs each tool with a fake child that fails: add a new tool there.
- **KB-INV-11** `exit_code_from_status` (`cmd/execution.rs`) is the only way from a child status to skim's exit byte. A signal kill and a negative Windows status give 1. Do not write `clamp(0, 255)`.
- **KB-INV-12** The exit code of the child is the exit code of skim. `ExitSource` (`cmd/execution.rs`) is the one place for this rule. One exception: `FlagEffect` (`ToolRoute::FlagMatters`). `Refused`: the tool does not know the argument that skim added (golangci-lint 2), and one run of the typed command gives the answer. Its proof is a failed exit code, an empty stdout and the words `unknown flag: --out-format` on stderr, because the rest of the text changes between releases (2.2.0). `FailsAPass`: the tool fails only because of that argument (mypy with notes only), and skim exits 0. `FailsAPass` needs an exact proof, never a search for words. The words of the output decide only for piped text, which has no exit code: 1 if they name a failure, else 0.
- **KB-INV-13** The stderr of a failed child always shows, once, on stderr after the body. No parser and no size comparison decides about it. For a failed child, a parser reads stdout only (`parser_input`, `text_to_parse`), so the summary does not repeat that text.
- **KB-INV-14** The stderr of a run that passed is never dropped without a word. In the shared runner (`run_parsed_command_on_route`, used by the infra, db, file, lint and package families) it goes to stderr byte for byte, after the body. Two cases leave it out: a proven view whose parser also proved each stderr line (`ReportsFailure::knows_stderr`, default `false`), and a text of a parser that holds the stderr already. A text that is both streams in one (`combine_output`) is split back, so stdout stays stdout. The build family and the test runners have their own runner. A build parser and the parsers of `run_test_runner` read both streams, so their proof covers stderr too, and the view holds each line that is no known form. pytest and `go test` forward their stderr, so pytest parses stdout only for a run that passed; `go test` leaves out only the lines about downloads.
- **KB-INV-15** `emit_signal_notice_if_due` is the only writer of the line about a signal, and the line is unconditional. `hatch_open` says if `SKIM_PASSTHROUGH=1` is a remedy: false for a handler that refuses the hatch and for a run that is a passthrough already.

## Overview

The build parsers module (`crates/rskim/src/cmd/build/`) compresses output from build tools (cargo, clippy, tsc, make, gradle, maven) into compact summaries for AI context windows. Each tool has a dedicated file (`cargo.rs`, `tsc.rs`, `make.rs`, `gradle.rs`, `maven.rs`) plus a shared `mod.rs` that provides the dispatcher and the `run_parsed_command` infrastructure function used by all five.

The module is invoked via flat dispatch (`skim tsc`) or multi-category dispatch (`skim cargo build`, `skim cargo clippy`). All parsers share the same three-tier degradation model: Full (clean structured parse) → Degraded (partial parse with warning markers) → Passthrough (raw output returned unchanged).

## Design Constraint: Compress, Never Truncate (#317)

**Core invariant**: wrappers may re-encode output (compress, summarize) but must never silently show _less_ than the raw tool would show.

Rules that flow from this constraint:
- A hard safety bound that cannot be avoided must use `output::elision_marker` (exact count of omitted items + `SKIM_PASSTHROUGH=1` hint).
- Unexpected non-zero exits (not in `expected_exit_codes`) forward raw stdout+stderr byte-faithfully instead of compressing.
- Rewrites must reconstruct the command byte-faithfully or bail — never emit a command that errors or changes semantics.
- Failure detail (panic location, assertion messages) must survive compression even on stable toolchains.

## Net-Savings Guard (`savings_decision`, #317 Cluster C)

`cmd/execution.rs` now contains a **net-savings guard** that prevents skim from emitting a compressed result that is larger (in tokens) than the raw output. This guard applies to the build family, the test family (via `run_test_runner` in `test/shared.rs`), and all other command families using `run_parsed_command_with_mode`.

### Core types and functions

```rust
/// Outcome of the net-savings decision.
#[must_use]
pub(crate) enum SavingsDecision {
    Keep,        // compressed is strictly smaller — emit it
    Passthrough, // compressed is equal or larger — emit raw verbatim
}

/// Decide whether to emit `compressed` or fall back to `raw`.
pub(crate) fn savings_decision(raw: &str, compressed: &str) -> SavingsDecision

/// Print raw to stdout (ensures trailing newline) and return the static string "passthrough".
pub(crate) fn emit_raw_passthrough(raw: &str) -> io::Result<&'static str>
```

### Decision rules
- **Conservative**: keep compressed ONLY IF it is strictly smaller than raw in bytes and in tokens. Tie or expansion → `Passthrough`.
- **Tokenizer-unavailable fallback**: byte comparison (`compressed.len() < raw.len()`).
- **Trailing-whitespace normalization**: both sides are trimmed before comparison so a single `\n` from `println!` does not flip the decision.
- **Empty-raw behaviour**: if raw is empty/whitespace-only, compressed can never be strictly smaller → `Passthrough` (silent command stays silent).
- **Size cap (256 KiB)**: above this threshold, falls back to byte comparison for performance (~0.3 s/MB in release for tokenization).
- **Longest-run guard (4 KiB)**: if either string has a non-whitespace run > 4 KiB, falls back to byte comparison (minified JS, base64 blobs). A change of this cap changes which view is served.
- **Already-passthrough exempt**: if the parse tier is `"passthrough"`, compressed IS raw — skip the guard.
- **The lines of skim count**: the exit hint (`compressed_hint_if_due`), the notices of the build family and each part of the `View` of a test runner are a part of the view, so they count on its side.
- **JSON exempt**: callers that use `OutputFormat::Json` must not call this guard (JSON must never be rewritten to non-JSON). Use the `skip_net_savings_guard` field instead.

### Where the guard is applied
- **`run_parsed_command_with_mode`** (non-build families): applied after serialization, before writing to stdout.
- **`build::run_parsed_command`** (build family): applied in `build/mod.rs` to the notices and the body against the text of the command that the user typed. If skim added `--message-format=json`, `BuildParser::plain` (`cargo.rs::plain_output`) makes that text from the JSON. On `SavingsDecision::Passthrough`, `emit_raw_passthrough_split` writes that text, and the analytics tier is `"passthrough"`.
- **`run_test_runner`** (test/shared.rs), pytest and go: `View::is_smaller_than` applies it to the notice, the summary and the failure context against the text of the tool. If the view is not smaller, only that text shows, without an added line end.

### `skip_net_savings_guard` opt-out
Both `ParsedCommandConfig` and `ToolRunConfig` have a `skip_net_savings_guard: bool` field. Set it to `true` for commands whose compressed output is always an improvement and skipping the guard is justified (e.g. structured JSON output paths). It defaults to `false` — the guard is always active by default.

### Reconciliation with `output/guardrail.rs`
`guardrail.rs` applies the same rule (`output/fidelity.rs`, no size floor) on the file-transform path (`process.rs`), `git/show.rs` and `git/diff/mod.rs`. The `savings_decision` guard covers command-handler sinks that `guardrail.rs` does not. There is no conflict: if `guardrail.rs` already emitted raw, `savings_decision` sees `raw == compressed` and the tie rule returns `Passthrough`, which emits raw again — a safe no-op.

## `cargo nextest` Overhaul (#367)

PR #367 fixed two interrelated `cargo nextest` bugs: a rewrite rule that dropped the `run` token, and a fragile `is_nextest` sniff based on arg position.

### `is_nextest` threading (A2 contract)
The old code in `cmd/test/mod.rs` sniffed `runner_args.first() == Some("nextest")` to set `is_nextest`. This misfired when `cargo test nextest` was used as a test-name filter — `runner_args.first()` would also equal `"nextest"` after the `"test"` token was stripped.

**Fix**: `is_nextest` is now threaded explicitly from `dispatch_cargo` in `cmd/dispatch.rs`:
- `"test"` arm: calls `run_cargo_tests(&without_index(args, idx), false, analytics)` — `is_nextest=false` hard-coded.
- `"nextest"` arm: calls `run_cargo_tests(args, true, analytics)` — `is_nextest=true` hard-coded. All tokens including `"nextest"` are kept in `args`.

The `run_cargo_tests` shared tail function calls `test::cargo::run(&filtered, is_nextest, ...)` directly — it never re-derives `is_nextest` from positional args.

### Extracted pure helpers
Two pure functions are now extracted from `run()` in `cmd/test/cargo.rs` for testability without spawning a process:

```rust
/// Build the cargo command arguments for a test run.
/// For nextest: Vec::new() (args already contain "nextest run …").
/// For standard test: prepends "test" to args.
pub(crate) fn build_cargo_args(args: &[String], is_nextest: bool) -> Vec<String>

/// Expected exit codes for cargo test runs.
/// Standard test: &[101] (test failures, compressible).
/// Nextest: &[] (forwards all non-zero exits raw — see rationale below).
pub(crate) fn cargo_expected_exit_codes(is_nextest: bool) -> &'static [i32]
```

### Nextest expected exit codes: `&[]` (forward all non-zero raw)
Nextest writes its entire report — summary included — to **stderr**, leaving stdout empty. If nextest failure (exit 100) were routed into the compress path:
- The net-savings guard baselines against empty stdout → any compressed body looks "bigger than raw" → falls back to the empty stdout → blank output.
- Even if the guard is bypassed, the embedded per-process libtest line counts a single test binary, not the whole run → passes are undercounted.

Solution: declare `expected_exit_codes = &[]`. Every non-zero nextest exit is `UnexpectedFailure` → raw stderr is forwarded verbatim. The full, accurate nextest report reaches the agent, never blanked or mis-counted.

### Rewrite rule fix
The `cargo nextest run` rewrite rule now preserves `"run"` in `rewrite_to`:

```rust
prefix: &["cargo", "nextest", "run"],
rewrite_to: &["skim", "cargo", "nextest", "run"],
```

Without `"run"` in `rewrite_to`, `dispatch_cargo` received bare `"nextest"` and routed to the test arm with `is_nextest=false` — silently executing `cargo test nextest …` instead of `cargo nextest run …`.

## `strip_session_id_flag` — Defense-in-Depth for Old Hooks (#350 / #1.1)

`cmd/dispatch.rs` now exports `strip_session_id_flag(args: &[String]) -> Option<Vec<String>>`. This function is called at the top of `dispatch()` before routing to any handler. It strips `--session-id=VALUE` (equals form) and `--session-id VALUE` (space-separated form) from the argument list.

**Rationale**: The hook (`hook.rs`) no longer injects `--session-id` into the rewritten command (it uses the sidecar file instead via `write_session_id`). But an OLD hook binary talking to a NEW skim binary might still inject it. Without stripping, the stray flag would be forwarded to the underlying tool (`git`, `grep`, etc.) and cause "unrecognised option --session-id" failures.

**Implementation**: allocation-free fast-path when no arg contains `"--session-id"` (returns `None`). Only allocates and returns `Some` when at least one token was removed.

`inject_session_id_into_parts` has been removed from `hook.rs` entirely. Session attribution now flows out-of-band via the sidecar file: `write_session_id` at hook time, `read_session_id` via ancestry walk in the skim child.

## cmd/mod.rs Refactor (PR #267)

`cmd/mod.rs` was refactored to reduce complexity. Functionality previously inline in `mod.rs` is now split across dedicated submodules:

- `cmd/dispatch.rs` — `dispatch()`, `run_raw_passthrough()`, `run_inherited_passthrough()`, per-tool dispatcher helpers (`dispatch_cargo`, `dispatch_go`, `dispatch_swift`, `dispatch_dotnet`, `passthrough_subcmd`, `extract_subcmd`, `prepend_without`), `strip_session_id_flag` (new in #350)
- `cmd/execution.rs` — `OutputFormat`, `RunContext`, `ParsedCommandConfig<'_>`, `ToolRunConfig<'_>`, `run_tool<T>`, `run_parsed_command_with_mode`, `run_parsed_command_with_exit`, `format_analytics_label`, `combine_output`, `obtain_output`, `render_output<T>`, `record_and_report`, `passthrough_raw`, `SavingsDecision`, `savings_decision`, `emit_raw_passthrough`, `longest_nonwhitespace_run` (new in #350)
- `cmd/security.rs` — `sanitize_for_display`, `scrub_db_args`, `scrub_infra_args`
- `cmd/registry.rs` — `KNOWN_SUBCOMMANDS` (sorted, binary-searchable), `is_known_subcommand`, `is_meta_subcommand`, `wrapper_targets`
- `cmd/test_utils.rs` — standalone `pub(crate)` module (compiled under `#[cfg(test)]` gate in `mod.rs`); canonical test helper source for all `cmd` subtree tests

`cmd/mod.rs` remains the coordination point (declares all submodules, re-exports public API) and still houses the inline helpers: `user_has_flag`, `inject_flag_before_separator`, `extract_show_stats`, `extract_json_flag`, `extract_output_format`, `should_read_stdin`, `read_bounded`, `read_stdin_bounded`, `MAX_STDIN_BYTES`, passthrough checks (`is_passthrough_mode`, `check_passthrough_str`, `check_passthrough_value`), `resolve_cache_dir`, and `skim_wrappers_dir`.

When adding a new parser, register the tool in `cmd/registry.rs` (`KNOWN_SUBCOMMANDS` array) and `cmd/dispatch.rs` (`dispatch()` match arm), not in `cmd/mod.rs`.

## Core Responsibilities

Each parser file should:
- Export a single `run()` function (plus `run_clippy()` for cargo)
- Inject tool-specific flags before spawning, when the tool supports structured output
- Delegate spawn + output capture to `run_parsed_command` in `mod.rs`
- Implement a private `parse_*` function that maps `&CommandOutput` to `ParseResult<BuildResult>`

`mod.rs` should:
- Dispatch by tool name and route to the correct handler
- Own `run_parsed_command`, the shared spawn-parse-emit-record loop
- Never contain tool-specific parsing logic

## Three-Tier Degradation Pattern

Every build parser implements the same three-tier cascade. Returning `None` from a tier signals "this tier cannot handle the input — try the next one":

The cascade is always tried in order from most structured to least:

```rust
fn parse_cargo(output: &CommandOutput) -> ParseResult<BuildResult> {
    // Tier 1: highest fidelity — JSON/NDJSON when available
    if let Some(result) = try_tier1_json(&output.stdout) {
        return result;  // Returns Full or Degraded
    }

    // Tier 2: regex fallback on stderr or combined output
    if let Some(result) = try_tier2_regex(&output.stderr) {
        return result;  // Returns Degraded with marker
    }

    // Tier 3: never returns None — always a valid ParseResult
    ParseResult::Passthrough(combined)
}
```

Key invariants:
- Tier 1 returns `ParseResult::Full` on clean parse, never `Degraded`
- Tier 2 returns `ParseResult::Degraded` with a human-readable marker string
- Tier 3 returns `ParseResult::Passthrough` — raw content, no marker
- The `parse_*` function is passed by function pointer to `run_parsed_command`, typed as `fn(&CommandOutput) -> ParseResult<BuildResult>`

## Tool-Specific Tier Strategies

Each tool assigns tiers differently based on what structured output the tool provides:

| Tool | Tier 1 | Tier 2 | Tier 3 |
|------|--------|--------|--------|
| cargo build / check / clippy | NDJSON from `--message-format=json` (stdout). Complete if each line is a known event (`compiler-message`, `compiler-artifact`, `build-script-executed`, `build-finished`) and each error shows its cause (see below) | Regex `error[E\d+]` on stderr | Passthrough combined |
| cargo fmt | `parse_fmt`: empty combined → `Full(success/failure by exit code)` | (n/a — two-tier only) | Non-empty combined → `Passthrough` |
| tsc | Regex `file(line,col): error TSxxxx: msg` on stdout; the position is optional. Complete if each other line is blank. An indented detail line below an error tells the cause, so the text of tsc shows | (n/a — two-tier only) | Passthrough combined |
| make | GCC/Clang diagnostics + Makefile syntax errors + make failure + linker errors + noop detection on combined | Noise stripping (compiler invocations, directory changes, CMake progress, archiver lines, `compilation terminated.` literal) | Passthrough combined |
| gradle / gradlew | Regex on task outcomes (`> Task :name OUTCOME`), Java/Kotlin diagnostics, `BUILD SUCCESSFUL/FAILED` summary | Noise strip (daemon startup, download progress, configure project, UP-TO-DATE/FROM-CACHE task lines) | Passthrough combined |
| mvn / mvnw | Regex on `[ERROR]`/`[WARNING]` lines and `[INFO] BUILD SUCCESS/FAILURE` + total time | Noise strip (`Downloading from`, `Downloaded from`, `[INFO] ---` separator lines, scanning/building markers) | Passthrough combined |

Note that tsc uses regex for its Tier 1 (not JSON) because tsc has no native structured output mode. tsc writes its errors to stdout.

The other tiers never prove that a summary is complete. So a failed `make`, `gradle` or `mvn` run, and a failed cargo run that needs Tier 2, always gives the tool's own text (KB-INV-10).

**The entry of a cargo error** (`label_of_a_one_line_error`, `text_of_rustc` in `cargo.rs`). An error has one line if it is a lint, or if it has one primary place with a label and no `note`. The line has the message and the label. Each other error has the `rendered` text of rustc as its entry: a linker error, a macro that panics, a trait bound. `BuildResult::errors_in_full` counts these entries, and the notice about dropped lines does not count them. If `rendered` is absent, empty or the short form, the summary is not complete. A top-level `note` or `help` goes to the error above it. The own text of cargo is NDJSON that starts with the artifact lines, so prefer `rendered`.

**The rule of a linter** (`rule_tells_the_finding` in `cmd/lint/mod.rs`). For most linters the summary has the rule and the place, not the message. So `group_report` is complete only if each rule has a known form that tells the finding: a form for biome, oxlint and rubocop. golangci-lint and mypy (`SHOWS_MESSAGES`) show the message of each issue, so there an issue needs a file and a message that is not empty. A new linter starts with no known rule. The views of eslint, `ruff check` and swiftlint do not use these rules: see the next paragraph.

**Linters that run as typed: eslint, `ruff check` and swiftlint** (`report_of_findings`, `text_unless_clearly_shorter` in `cmd/lint/mod.rs`). Skim adds no format flag, so the text of the tool is there for the compare. `skim ruff src` still becomes `ruff check src`. The view has the file, the line, the column, the severity, the message and the rule of each finding. If all findings have the same severity, only the count line tells it. The view has two forms, and the shorter one shows: by file, and by message with the places below it. An equal message shows one time for each file, or one time in all. The report is complete only if the parser knows each other line or field, and if each finding has a file and a message. In a passed run of eslint or swiftlint, the view can keep a few unknown lines (`lines_of_view`): only before the first file or violation, and after the totals. A message can have more than one line, and such a line can look like a path or a finding. So the order of the lines is the proof. In eslint text, a blank line, the path and the findings must follow each other, with no other line up to the totals. In ruff text, source lines and `help:` are known only below a place, and the notes about `--fix` only below the total. In all other cases there is no view. The totals must equal the findings. A `:::` line of ruff (a second place) is known only if it is in the same file and the message names its line. If the first mark of a ruff finding is for a second place, `SourceLines` takes the line of the `^` mark, without a column. The line about `--fix` stays in the view as a note. The view shows only if it has at most 3/4 of the characters of the tool text. A run of blanks counts as one character. Else the text of the tool shows. `CLEARLY_SHORTER` names the three tools. Three callers apply this rule: `run_linter_on`, `kept_lint` in `rewrite/post_hook.rs`, and `npm run` with eslint (`cmd/pkg/npm/run.rs`). With `--json` the rule does not apply. For a clean run with `--json`, `clean_report` gives the zero counts: `CLEAN_TEXTS` names the text of a clean run and the options that turn this off. An empty stdout of ruff proves a clean run only with `--quiet`, because the report can be in a file. A text view that hides source lines gives `Omission::KnownLines`, so a passed run gets the hint line too. ruff gives a syntax error without a rule code. The text parser does not know that form, so the text of ruff shows. A JSON report that the user or a config file asks for has a parser too. The tests are in `tests/cli_views_lint.rs`.

**The two text forms of the other linters** (`report_with_list`, `known_report`, `list_issues` in `cmd/lint/mod.rs`). mypy, golangci-lint, biome and oxlint have the summary by rule and a list by file. `run_linter_on` prints the shorter one, and the hint line counts for the form that needs it. The list needs no hint if the parser proves with `whole_list_if` that it has each fact that the plain text gives for each issue. A parse error of biome (`is_parse_error`) has no rule that tells the finding, so the report shows only as the list. `escape_text` makes control characters visible in both forms, because the JSON decoder brings them back. A fact about the run that is no finding goes into both forms with `LintResult::with_note` (`notes` in `--json`): the changed files of biome, the early stop of mypy. `LintResult::without_files` (`no_files` in `--json`) is for an oxlint or biome run that checked no file: it is no clean run. If biome fails and gives the reason on stderr (`REASON_ON_STDERR`), only that text shows, except with `--json`. Piped text has no exit code, so the text of `biome format --write` gets a summary only if biome printed no other line (`read_write_run` in `biome.rs`). The text of `biome check` and `biome lint` gets a summary only if each finding is a warning or a note, the last lines of biome give the same numbers, and the summary tells each other line that is not indented (`try_parse_text_regex`). The changed files and the skipped fixes of `--write` are the same two notes as in the JSON report. With an error or an unknown line, the text shows as it is. `piped_text_failed` in `biome.rs` gives exit code 1 for piped text or JSON of biome with an error. Piped text of the other linters gives 0. The size table is in `tests/cli_plain_parity.rs`.

The `compilation terminated.` check in make's Tier 2 is a literal `starts_with` check, not a regex — it is hardcoded alongside the three `LazyLock<Regex>` noise patterns.

## Flag Injection Pattern

Tools with a structured-output flag (cargo `--message-format=json`) inject it automatically unless the user already supplied it. This prevents overriding user intent. eslint, ruff and swiftlint are exceptions: they run without an added format flag (see "Linters that run as typed").

The helpers live in `crate::cmd` (not inside `cmd/build/`):
- `user_has_flag(&args, &["--message-format"])` — prefix-match check, handles `--flag=value` and `--flag value` styles
- `inject_flag_before_separator(&mut args, "--message-format=json")` — inserts the flag before `--` so it targets the tool, not arguments after the separator
- `extract_show_stats(&args)` — strips `--show-stats` from the arg list and returns `(filtered_args, bool)`. `build/mod.rs` calls this at the top of its `run()` function; the `bool` is threaded through to `run_parsed_command`. This was centralized from per-handler inline logic.

Gradle and Maven do not inject flags — they have no native structured output mode, so their `run()` functions pass `&[]` as `env_vars` and perform no flag mutation.

## Proofs of a Passed Run

A passed run has a short view only if its parser matched each line that the view leaves out against a known form. A search for words such as `error` is no proof.

**Lines without a known form** (`output/kept_lines.rs`, `lines_of_view`): the view keeps them if there are no more than `UNKNOWN_LINES_LIMIT` (10). With more, the text of the tool shows. A line that the parser keeps by its kind (`Line::Shown`) does not count against the bound. A kept line of a failed run (`text_shows_failure` for the test runners, a veto in each other parser) gives the text of the tool.

**Stderr.** The build runner shows no stderr next to the view of a passed run, so a build parser reads both streams. In the shared runner the stderr shows next to the view, unless the parser read it. `cargo test` says so with `ViewOfStderr`, and a linter with `LintResult::with_stderr_read` (black, biome text, swiftlint). Set it only where the parser matched each line of stderr. The eslint and ruff parsers read stdout only. No line counts hidden warnings: a warning shows, or the text of the tool shows. An install or list parser of a package tool reads stdout only, so its stderr always shows. The first line of an install counts the lines with a warning sign of both streams (`RE_WARNING`, `install_view`): it says `warning lines: N`, or `warnings: 0`. The JSON field is `warnings`.

| Tool | A short view needs | Stays in the view | Raw |
|---|---|---|---|
| `cargo build`, `check`, `clippy` (`is_quiet_success`) | JSON events `compiler-artifact`, `build-script-executed`, `build-finished` with success | counts; few other stderr lines | any compiler message, also a warning; `-v`; a typed `--message-format` |
| `gradle` (`passed_run`) | exit 0, `BUILD SUCCESSFUL`, task and progress lines | counts; warnings (counted, also `WARNING:`); each task with `SKIPPED` and each test task with `NO-SOURCE` (`GRADLE_NOT_RUN_RE`), but not a test task with `UP-TO-DATE` or `FROM-CACHE`; other lines, with the heading of their task (`headings_of_text`: only `GRADLE_END` and the version note end a text) | a `FAILED` or error line |
| `mvn` (`passed_run`) | exit 0, `[INFO] BUILD SUCCESS`, `[INFO]` progress lines | counts, time, the total of the tests; warnings (counted); other lines | an `[ERROR]` line, a failed test |
| `make` (`passed_run`) | folder changes, compiler and archiver commands, CMake progress | counts; warnings (counted); few other lines | many other lines; an error or a `***` line that make ignored; `-n`, `-p` (`asks_for_the_text`) |
| `cargo test` (`passed_libtest`) | stdout lines of libtest | each ignored test with its reason; the count of filtered tests; few printed lines | `--nocapture`, `--show-output` |
| `cargo nextest run` (`passed_nextest`) | the header, `PASS` lines and a `Summary` of passed and skipped tests only, all on stderr | counts | `SLOW`, flaky, leaky; `--no-capture` |
| vitest, jest (`vitest::passed_text`) | header, passed and not-run lines, counts, times | counts; each skipped or todo test; each test with `(retry xN)` (`RE_RETRIED`); the file total with a skipped count (`RE_SKIPPED_FILES`); few other lines | a line of a failed test; a total above the sum of its counts (`lacks_a_result`) |
| `npm test`, `npm run` | one command in the script, a tool of this table, the npm header | as for the tool | a second command in the script |
| `pytest` (`passed_lines`) | the session header, progress, passed tests, the summary line | counts; each skip line; few warnings and printed lines | an expected failure |
| `go test` (`passed_lines` in `go.rs`) | `ok` and `?` lines; without a package argument also the text of each event | counts, coverage; each skipped test; a package with `[no tests to run]`; few other lines | many other lines |
| `playwright test` (`passed_run`) | a count line of passed tests, progress of the list, line and dot reporters | counts; each skipped test of the list reporter; few printed lines | flaky, interrupted, not run |
| `swift test` | `RE_NO_CAUSE` lines, no skipped test | counts | a skip, a compiler warning, a printed line |
| `dotnet test` | TRX counts, `text_adds_no_cause`, no compiler warning, no line that names a skipped test. Without a TRX name in the text (piped text): one console summary for each project whose numbers add up (`console_proves_a_pass`) | counts; few console lines | a named skip, a warning, a TRX file that skim cannot read |
| eslint | text or JSON whose totals equal the findings | the message, place and rule of each finding; the line about `--fix`; few other lines | a message with more than one line; a failed run with an unknown line or with warnings only; a view that is not clearly shorter |
| `ruff check` with findings | text (`full` or `concise`) with only known lines, whose total equals the findings; or JSON | the message, place and rule of each finding; the line about `--fix` | an unknown line, a message with more than one line, a syntax error; a view that is not clearly shorter |
| mypy, rubocop (`clean_text`), oxlint, biome check (`clean_text`) | the line that says no finding, for text without an exit code too | few other lines | a finding line that the parser does not group |
| swiftlint | violation and progress lines on stdout (`findings_text`), `Done linting! Found 0 violations` on one of the streams (`clean_text`), or a JSON report with known fields | the message, place and rule of each finding; few other lines of both streams | a message with more than one line; totals that are not equal to the violations (not compared if a failed run has them on stderr, which shows); a failed run with an unknown line; a field or severity that skim does not know; a view that is not clearly shorter |
| `biome format` (`read_write_run`) | one line, `Formatted N files in …` | both counts | each other line |
| black (`clean_run`) | exit 0 and `N files would be left unchanged` | few other lines, also a warning | `would reformat`, an error line |
| `npm install` | on stdout only counts, the funding note and `found 0 vulnerabilities` | counts, with the warning lines of stdout and stderr; stderr | an install script, an audit finding |
| `pip install`, `pnpm install`, `yarn install` (`passed_install`, `pkg/mod.rs`) | exit 0, the end line, progress lines | counts (yarn 1 prints none, so the view says only `yarn install OK`); the names of the added packages, for pip also `Successfully uninstalled`; few other lines, also a pip step that ended with `error`; stderr | a line that starts with `ERR` or `error` |
| `yarn install --json` (`text_of_events`) | only `step`, `info`, `success` and `warning` events, and a success at the end; then the rule of `yarn install` | as for `yarn install` | each other event or field |
| `yarn audit --json` | `auditAdvisory` events whose fields all fit in one line (`finding_line`), and one `auditSummary` with the same counts | counts; each finding with ID, version, title, severity, URL, path and flags; the package counts | an advisory with another field: the usual yarn 1 report has an `overview`, so it stays raw |
| `yarn outdated --json` (`view_of_events`) | `table` and `info` events, with known columns (`COLUMNS`) and text cells | each cell of each package; the text of each `info` event | each other event, field, column or cell; the text form without `--json` |
| `npm ls` (`passed_tree`) | the root line and direct dependencies without a mark | each package; few other lines | a deeper level, a mark such as `extraneous` |
| `pip list --outdated` (`passed_outdated_table`) | the four-column head | each row; few other lines | `pip list` alone, an editable install |

The text of a clean run of `ruff check` or `golangci-lint` has no proof: `All checks passed!` and `0 issues.` are as short as the view.

A passed `biome` or `oxlint` run with warnings only is complete (`of_the_run` in `cmd/lint/mod.rs`): without it the run prints the JSON that skim asked for. A failed run with warnings only stays raw.

A passed `go test` of the local folder shows what the tests print, so the text that skim makes from the events keeps it (`PackageRun::passed`).

`cargo test` proves stderr apart: a stderr line that is no cargo step shows next to the view. Piped text holds both streams, so cargo steps are known lines there.

**After-run hook.** `kept` in `rewrite/post_hook.rs` calls the same `raw_unless_view_is_proven`. The hook gives a parser stdout only, without an exit code, and leaves the stderr of the call as it is. These proofs work from that text: `cargo test`, pytest, the text of eslint, `ruff check` and swiftlint with findings, and the clean text of swiftlint, mypy, rubocop, oxlint and biome check. For eslint, ruff and swiftlint, `kept_lint` also asks for a view that is clearly shorter. A text report with findings of mypy, golangci-lint, rubocop, oxlint or biome has no proof, so the hook leaves it raw: its view has no source lines or hints, and for oxlint and biome no message. A JSON report that the project config sets has a proof. A proof of a build or package parser needs exit 0, or no exit code.

## `cargo check` and `cargo fmt` Handlers

`cargo check` (`run_check`) uses the exact same `run_with_json_format("check", ...)` path as `cargo build` — it injects `--message-format=json` and runs the same three-tier NDJSON parser. The JSON schema for `cargo check` is identical to `cargo build` (both go through the rustc compiler message pipeline).

`cargo fmt` (`run_fmt`) runs on explicit use or through a wrapper link. The hook leaves it as typed. No flag is added, and `parse_fmt` gives both streams as `Passthrough`: a clean run prints nothing, so there is no view to serve. The handler lives in `cmd/build/cargo.rs` because it shares the cargo start and the recording.

Both `run_check` and `run_fmt` are dispatched through `build/mod.rs`: `"check" => cargo::run_check(...)`, `"fmt" => cargo::run_fmt(...)`. The dispatcher in `cmd/dispatch.rs` also routes `"check"` and `"fmt"` via `build::run(&prepend_without(...), analytics)`.

## `cargo test` and `cargo nextest` Dispatch

### Standard `cargo test`
Dispatched from `dispatch_cargo` "test" arm → `run_cargo_tests(args_without_test_token, false, analytics)` → `test::cargo::run(filtered, is_nextest=false, ...)`.

`build_cargo_args(args, false)` prepends `"test"` to args. No format flag is added: libtest writes text to stdout, and with `--message-format=json` a compile error reached the reader as cargo's JSON. Expected exit codes: `&[101]` — libtest failure, compressible (libtest writes results to stdout where the parser operates).

### `cargo nextest run`
Dispatched from `dispatch_cargo` "nextest" arm → `run_cargo_tests(args, true, analytics)` → `test::cargo::run(args, is_nextest=true, ...)`.

`build_cargo_args(args, true)` returns `Vec::new()` — no prefix prepended (args already contain `"nextest run …"`). No `--message-format=json` injection occurs. Expected exit codes: `&[]` — every non-zero exit is `UnexpectedFailure`, raw stderr forwarded verbatim.

The `cargo nextest run` rewrite rule:
```rust
prefix: &["cargo", "nextest", "run"],
rewrite_to: &["skim", "cargo", "nextest", "run"],  // "run" preserved
```

Without `"run"` in `rewrite_to`, the `"nextest"` dispatch arm would not receive the `"run"` token, and `dispatch_cargo` would route bare `"nextest"` through the wrong arm.

## Gradle Parser Details

Gradle (`gradle.rs`) supports both `gradle` and `gradlew` aliases via the `program` parameter passed through from the dispatcher. The `run()` signature is `run(program: &str, args: &[String], ...)` — the program name is forwarded directly to `run_parsed_command`.

Tier 1 recognizes four pattern types on the combined stdout+stderr stream:
- Task outcomes: `> Task :name OUTCOME` via `GRADLE_TASK_RE` — tasks with `FAILED` outcome increment error count
- Java diagnostics: `file.java:line: error|warning|note: message` via `JAVA_DIAG_RE`
- Kotlin diagnostics: `e: file.kt: (line, col): message` or `w:` via `KOTLIN_DIAG_RE`
- Build summary: `BUILD SUCCESSFUL in Xs` via `BUILD_SUCCESS_RE` (duration extracted) and `BUILD FAILED` via `BUILD_FAILED_RE`

`success` in Tier 1 requires all three conditions: `exit_code == Some(0) && errors == 0 && !BUILD_FAILED_RE.is_match(combined)`. If gradle exits 0 and the text says `BUILD FAILED`, the summary reads as failed, so skim prints gradle's own text and exits 0.

A run with exit 0 takes `passed_run` first: each line that is no task, progress or count line stays in the view.

Duration parsing handles the `3.456 secs` format only (extracts the first token and multiplies by 1000). The `1 min 2 secs` format is not parsed — `parse_gradle_duration` returns `None` for multi-word durations.

## Maven Parser Details

Maven (`maven.rs`) supports `mvn`, `mvnw`, and the alias `maven` — all forwarded to `run_parsed_command` via the `program` parameter. No flag injection occurs.

Tier 1 pattern types on the combined stream:
- Error lines: `[ERROR] message` via `MAVEN_ERROR_RE`
- Warning lines: `[WARNING] message` via `MAVEN_WARN_RE`
- Build outcome: `[INFO] BUILD SUCCESS` and `[INFO] BUILD FAILURE` via `MAVEN_SUCCESS_RE` / `MAVEN_FAILURE_RE`
- Total time: `[INFO] Total time:  2.345 s` via `MAVEN_TIME_RE`

A run with exit 0 takes `passed_run` first: each line that is no progress stays in the view.

`success` requires `exit_code == Some(0) && MAVEN_SUCCESS_RE.is_match(combined) && errors == 0`. Unlike gradle, maven requires the `BUILD SUCCESS` marker in the output. A zero exit code without the marker gives `success = false`, so skim prints maven's own text and exits 0.

Duration parsing handles two formats:
- `2.345 s` (seconds with decimal) → milliseconds
- `1:23 min` (minutes:seconds) → milliseconds

Tier 2 noise patterns strip `[INFO] Downloading/Downloaded from`, `[INFO] ---` separator lines, `[INFO] Scanning for projects`, `[INFO] Building`, reactor summary lines, and empty `[INFO]` lines via `MAVEN_INFO_NOISE_RE`.

## `run_parsed_command` — Shared Infrastructure (Build Family)

All five build parsers call `super::run_parsed_command(...)` in `build/mod.rs` instead of spawning processes themselves. This function handles:
1. Command start through `Launch::resolve` (plain start, or `npx --no-install <tool>` for `--via-npx`), then a plain `wait()` with no internal timeout (skim sets no time limit on purpose). A refused start (project-local bin gone) returns exit 127; a failed npx start is forwarded raw before step 2
2. ANSI escape code stripping from both stdout and stderr before parsing
3. Calling the parser function pointer, then `raw_unless_view_is_proven`
4. Emitting degradation markers to stderr (only when `--debug` / `SKIM_DEBUG=1` is active — silent by default)
5. Net-savings guard via `savings_decision` on the plain text of the user's command against notices, body and stderr. The stderr of a failed child is in both sides. If the compressed side is not strictly smaller, `emit_raw_passthrough_split` writes each stream of the child to its own descriptor
6. Printing the summary to stdout (or raw if the guard fired), then the stderr of a failed child to stderr
7. Token stats (if `--show-stats`)
8. Exit code: `exit_code_from_status(output.exit_code)`. `BuildResult.success` does not change it
9. Analytics recording via `format_analytics_label("build", program, &args.join(" "))` (fire-and-forget) with `effective_tier` (may be `"passthrough"` if the net-savings guard fired)

Right after the start, a child that a signal stopped gets the signal line (KB-INV-15).

The full signature is:
```rust
pub(super) fn run_parsed_command(
    program: &str,
    args: &[String],
    env_vars: &[(&str, &str)],
    install_hint: &str,
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,  // constructed once in build::run()
    parser: fn(&CommandOutput) -> ParseResult<BuildResult>,  // fn pointer, not FnOnce
) -> anyhow::Result<ExitCode>
```

Two details worth noting: `rec` is a `RecordingContext` threaded from `build::run()` (which constructs it once from `AnalyticsConfig` with `CommandType::Build`); and `parser` is a plain `fn` pointer, not a closure — build parsers need no captured state. The analytics call annotates the tier via `rec.with_tier(effective_tier)`.

Spawn failures (missing executable) on a plain start use `anyhow::bail!` — a hard error with an install hint. This differs from the non-build path: `obtain_output` in `cmd/execution.rs` returns `anyhow::Result<ControlFlow<ExitCode, (CommandOutput, ExitSource)>>`. `Continue` carries the output to parse and where it comes from. `Break(code)` ends the run: the program was not found (error line, install hint, `ExitCode::FAILURE`), the project-local bin is gone (exit 127), or a failed npx start was forwarded raw. `run_parsed_command_with_mode` returns the `Break` code as it is. Build commands have no stdin-passthrough path, so `ENOENT` on a plain start is always fatal. On an npx start, build `run_parsed_command` prints `Launch::spawn_error_line` itself and returns `ExitCode::FAILURE`, with no install hint and no `bail!`.

**Important**: build parsers use `run_parsed_command` (defined in `build/mod.rs`), not `run_parsed_command_with_mode` or `run_tool<T>` (both defined in `cmd/execution.rs`). The three are intentionally separate:
- Build: no `use_stdin`, no `--json` output mode, `SKIM_PASSTHROUGH=1` handled by the dispatch gate before the handler (`is_build_tool`), no compressed-output hint on failure, a `BuildParser` with plain `fn()` pointers, bail-on-spawn, no internal timeout
- Other families (lint, infra, db, file): use `run_tool<T>` (the generic runner added in #214) which wraps `run_parsed_command_with_mode`. `run_tool<T>` takes `ToolRunConfig<'a>` (program, env_overrides, install_hint, family, skip_ansi_strip, command_type, expected_exit_codes, forward_stderr, skip_net_savings_guard), a `&RunContext`, a `prepare_args` closure, and a one-arg `parse_fn`

`run_tool<T>` in `cmd/execution.rs` explicitly documents this boundary: "build::run_parsed_command is intentionally not replaced: it has a different call shape (no `ctx: &RunContext`, different analytics path)." Switching build parsers to use `run_tool<T>` is not just a refactor — the signatures are incompatible.

The `ParsedCommandConfig` struct (in `cmd/execution.rs`) adds several fields not present in the build path: `family` (for analytics label disambiguation — prevents collision when `cargo` appears in both build and pkg), `skip_ansi_strip` (DB tools emit TSV; stripping would drop tab characters; DNS tools also use this), `output_format` (supports `--json` output mode), `expected_exit_codes`, `forward_stderr`, and `skip_net_savings_guard`. Build does none of these, which is why the two paths are separate rather than consolidated.

## Exit-Disposition Matrix (#317)

`cmd/execution.rs` implements an exit-disposition matrix that applies to all non-build families via `run_parsed_command_with_exit` / `run_parsed_command_with_mode`:

```
ExitDisposition::Success          — exit 0        → compress normally
ExitDisposition::ExpectedFailure  — non-zero in expected_exit_codes → compress
ExitDisposition::UnexpectedFailure — all other non-zero, or signal kill → forward raw
```

`classify_exit(code: Option<i32>, expected: &[i32]) -> ExitDisposition` must be called on the raw `Option<i32>` BEFORE any `unwrap_or(1)` default: a signal kill (`None`) is always `UnexpectedFailure` even if `1` is in `expected_exit_codes`.

**Unexpected failure path**: `passthrough_raw` forwards stdout and stderr byte-faithfully, before ANSI stripping, and records zero savings under the `"raw"` analytics tier. For a non-zero exit, the banner `[skim] {program} exited N; raw output (not compressed).` prints only with `SKIM_DEBUG`. For a signal kill, `obtain_output` prints the unconditional line `[skim] {program} killed by signal; output may be partial — SKIM_PASSTHROUGH=1 for full output`.

**`expected_exit_codes`** — non-zero codes the parser meaningfully compresses:
- `grep`/`rg`: `&[1]` (no matches)
- `diff`: `&[1]` (files differ)
- `cargo test`: `&[101]` (test failures; also compile errors which fall through to Passthrough)
- `cargo nextest`: `&[]` — nextest writes to stderr; all non-zero exits forward raw
- `swiftlint`: `&[2]`
- `terraform`: `&[2]` only for `plan -detailed-exitcode`, else `&[]`
- `lint` family: `&[1]`
- `pkg`: `&[1]`
- `gofmt`/`db`/`file` and the other `infra` tools: `&[]` (expect only exit 0)

**`forward_stderr`** — the stderr of a child that passed shows without it (KB-INV-14). With `true` it also shows next to a view that knows stderr, and next to a text of a parser that holds the stderr. The `file` and `db` handlers set it.

**Notice matrix** — `should_emit_compressed_hint(program, code, tier_name) -> bool` (Fix B, #340):
- Unexpected failure → silent; with `SKIM_DEBUG`, `[skim] {program} exited N; raw output (not compressed).` (stderr)
- Expected failure at `Passthrough` tier → silent (matches raw tool behavior, e.g. grep no-match silence)
- Expected failure at `Full`/`Degraded` tier for `BENIGN_EXIT1_PROGRAMS` (`grep`, `rg`, `diff`) at exit 1 → silent (exit 1 = "no match"/"differs", a normal informational result; exit ≥ 2 for these tools is still a real error and shows the hint)
- Expected failure at `Full`/`Degraded` tier for all other tools → `[skim] compressed output (exit N). SKIM_PASSTHROUGH=1 for full output.` (stderr)
- Passed run with a view → the same line, with `exit 0` (`omission_of_passed_run`), also for piped text: that text is the original in the size comparison. Not if `RunView::discloses_omissions` is true: the view names its own gaps (`tree`, logs, `dig`, `terraform`) or leaves out only whitespace and borders (`aws`, `curl`, `psql`). Not for `--json`: `emit_json_envelope` has its own marker. Not for a linter with JSON that skim added and no finding, and not for a list with each fact (`Omission::Nothing`)
- The line costs about 24 tokens and counts as a part of the view. So a short run of `make`, `npm ls` or `pip list` shows the text of the tool
- A new summary type gets the line by default. Set `discloses_omissions` only if one of the two reasons above is true. `git status` has no line: it hides only the fixed advice of git

`BENIGN_EXIT1_PROGRAMS = &["grep", "rg", "diff"]` is a constant in `cmd/execution.rs`. The decision lives in `should_emit_compressed_hint` so it is unit-tested against the same code path, and call sites do not inline the decision.

**Build family is exempt**: `build::run_parsed_command` does not use this matrix. Its exit code is the child's code (KB-INV-12).

## `run_parsed_command_with_exit` — Parsers That Read Piped Text (#317)

`run_parsed_command_with_mode` is a thin wrapper around `run_parsed_command_with_exit`:

```rust
pub(crate) fn run_parsed_command_with_exit<T>(
    config: ParsedCommandConfig<'_>,
    parse: impl FnOnce(&CommandOutput, ExitSource) -> (ParseResult<T>, bool),
) -> anyhow::Result<ExitCode>
```

The `bool` says if the run failed. The exit code is `ExitSource::code(failed)`: a child gives its own code, and only piped text uses the `bool`. `obtain_output` returns the `ExitSource` with the output.

`run_parsed_command_with_mode` passes `source.failed(|| false)`, because its parsers do not read a failure from piped text.

**`cargo test` uses `run_parsed_command_with_exit` directly** (not via `run_tool<T>`):
```rust
// In cmd/test/cargo.rs run():
run_parsed_command_with_exit(
    ParsedCommandConfig { ..., expected_exit_codes, forward_stderr: false, ... },
    move |output, source| {
        let parsed = parse_impl(output, is_nextest);
        let failed = source.failed(|| piped_text_failed(&parsed, TestKind::Cargo, &output.stdout));
        let shown = raw_unless_view_is_proven(parsed, failed, || output.stdout.clone());
        (shown, failed)
    },
)
```

## `TestResult` — Context Safety Net (#317)

`TestResult` has a `context: Option<String>` field and a `TestResult::with_context` constructor:

```rust
pub(crate) struct TestResult {
    pub(crate) summary: TestSummary,
    pub(crate) entries: Vec<TestEntry>,
    pub(crate) context: Option<String>,  // raw failure-context block
    rendered: String,
    complete: bool,                      // ReportsFailure::is_complete, not in --json
    pub(crate) replaces_reports: bool,   // the summary holds each text of the JSON reports, not in --json
}
```

When present, `context` is appended to the rendered output under a `--- failure context ---` banner. This is a safety net for parsers whose structured tiers cannot attach per-test `detail` — the diagnostic is never dropped even when `parse_failure_details` produces no block entries.

`TestResult::render` appends `context` last:
```
{summary}
 FAIL: test_name
  {detail}
...
--- failure context ---
{context}
```

## Cargo Tier-2: `parse_failure_details` + Context Safety Net (#317)

On stable Rust (`cargo test` without `--format json`), libtest prints each failing test's captured output in blocks:

```
---- module::test_name stdout ----
thread 'module::test_name' panicked at src/lib.rs:5:9:
assertion failed: …

failures:
    module::test_name

test result: FAILED. 0 passed; 1 failed; 0 ignored
```

`parse_failure_details(text: &str) -> HashMap<String, String>` (in `cmd/test/cargo.rs`) is a state machine that parses these blocks and returns a map from test name to failure body. Header pattern: `RE_FAILURE_BLOCK_HEADER = r"^---- (.+?) (?:stdout|stderr) ----$"` (lazy `.+?` to handle doctest names with spaces like `src/lib.rs - module (line 10)`). A block ends at the next header, a bare `failures:` recap line, or a `test result:` summary line. Multiple blocks for the same test name (stdout + stderr) are appended rather than overwritten.

`try_parse_regex` (Tier 2) uses `parse_failure_details` to attach `detail` to each `TestEntry`. If block parsing yields no `detail` for any entry (e.g. very old toolchain format), a `failure_context_body` safety net attaches the raw failure section as `context` so the `panicked at` diagnostic is never dropped.

## `failure_context_body` + `View` (shared.rs, #317)

`failure_context_body(raw_output: &str) -> Option<String>` (in `cmd/test/shared.rs`) extracts the failure-diagnostic section:

- Section starts at the FIRST line containing any `FAILURE_MARKERS` token: `["Coverage failure:", "coverage: platform ", "FAILED", "--- FAIL:", "panicked at", "failures:", "AssertionError", "error[", "✕", "✗"]`
- If no marker found → last 50 lines (legacy tail fallback)
- Section ≤ 350 lines → returned whole (compress, never truncate)
- Section > 350 lines → `head(300)` + `elision_marker(shown, total, "lines")` + `last_n_lines(50)` (recap block)
- Returns `None` when output is empty/whitespace

`View` is all that the reader gets of a run with a summary: a notice, the summary, and the failure context below the banner `--- failure context ---`. `run_test_runner` (vitest, jest, playwright, cypress, dotnet, swift), pytest and go use it.

- **The notice** is the hint `[skim] compressed output (exit N). SKIM_PASSTHROUGH=1 for full output.`, for a failed run and for a run that passed. The proof of a passed run says that no problem is hidden, not that nothing is hidden.
- **`View::write`** writes the notice to stderr BEFORE the body, so a harness that shows only the start of a large output still shows it.
- **`View::is_smaller_than`** compares the whole view with the text of the tool: the notice, the summary and the failure context count together. If the view is not smaller, only the text of the tool shows, one time, without a notice and without an added line end.

A run that passed, and a run with the own text of the tool, have no failure context.

The size comparison has these exceptions:

- **Piped text of a failed run** has no plain command. In `run_test_runner` only the summary counts there. go and pytest do not compare it.
- **pytest**: skim adds only `--tb=short`. Do not add `-q`: the child then prints less than the typed command, and that shorter text becomes the raw size in `skim stats`. The recorded size of a failed run is a little low, because its tracebacks are short.
- **go** does not compare a run that passed if the summary counts a skipped test and has no coverage lines. Plain `go test` does not name that test.

go builds its context from the output that belongs to no failed test (`unexplained`). Go gives a text to the test that printed last, so a panic can be a text of a passed test, and only a failed test explains its text. If a test has more than one result (`-count=2`), the event summary is not complete and the text of go shows.

**The coverage of go (`coverage_lines` in `cmd/test/go.rs`).** For a run that passed, the summary gets one line for each package with a coverage (`TestResult::with_lines`): the package, a tab and the text of go. `RE_COVERAGE` knows the forms of go: the end of an `ok` line, the line of a package without tests, and a line with only the coverage. Without a package argument, go prints that last form after `PASS`, and the `ok` line has the name of the package (`coverage_of_folder`). That form counts only if no `ok` line has a coverage, and only if the command or `GOFLAGS` asks for it (`asks_for_coverage`) or the text is piped. In all other runs a test printed the line. skim does not read a flag that `go env -w` saved. The coverage lines count in the size comparison. For a package with a failed test, the failure context has no coverage line, because that line does not name the package.

`context_shows_the_rest` is a proof for `complete_if`: the failure context shows each line that the parser does not know.

The cargo `run_parsed_command_with_exit` path does NOT use `View` — the context is attached directly to `TestResult.context` and rendered inline.

## JSON Reports of the Test Runners (`json_reports`, `result_of_reports`)

vitest, jest, playwright and cypress can print more than one JSON report, for example one for each workspace project or spec file. `json_reports` reads each report in the text and says if there is other text (`nothing_else`). Only blank lines and the two header lines of npm (`is_npm_header`) are no other text. The parser adds the counts and the failures.

`result_of_reports(summary, entries, reads_all)` sets two flags:
- `complete`: the parser read all, and each counted failure has an entry (`has_each_failure`).
- `replaces_reports`: `complete`, and each failure has a text. Playwright and Cypress clear it if a report holds a text that the summary does not show. For Playwright, a flaky test, a failed test without an error and printed text also make the summary not complete.

**vitest and jest get no added argument** (`cmd/test/vitest.rs`). A JSON report of these tools does not hold what a test printed, and a second run is not allowed: tests run code. So skim reads the text of the typed command. A passed run is short only with `passed_text`: each line is the header, a passed or not-run line, a count line or a time line. In jest, a line of a `describe` group counts only before a deeper test line. A `console.` line or another line gives the text of the tool. A JSON report that the user asked for or piped keeps its parser.

`playwright` and `cypress` get no reporter argument for the same reason. Their short view comes from a JSON report that the user asked for or piped.

The exit code comes from `ExitSource::code` (KB-INV-12). If a runner passes and skim cannot read its report, skim prints the text and exits 0. For a failed child, `raw_output` is stdout only (`text_to_parse`), and its stderr follows on stderr.

The net-savings guard (see above) is also applied in `run_test_runner` before writing to stdout, through `View::is_smaller_than` (see "`failure_context_body` + `View`").

## Loud Elision Markers (`output::elision_marker`, #317)

When a genuine safety bound must truncate output, wrappers use the shared elision helpers in `crates/rskim/src/output/mod.rs`:

```rust
// Returns None when shown >= total (nothing omitted — no marker needed)
pub(crate) fn elision_marker(shown: usize, total: usize, unit: &str) -> Option<String>
// → "[skim] {omitted} {unit} omitted ({shown} of {total} shown) — SKIM_PASSTHROUGH=1 for full output"

// For streaming sites where total is unknowable mid-stream
pub(crate) fn elision_marker_unbounded(shown_desc: &str, unit: &str) -> String
// → "[skim] {unit} elided beyond {shown_desc} — SKIM_PASSTHROUGH=1 for full output"

// Canonical compressed-output hint for stderr after a non-zero expected-failure exit (#317).
// Written BEFORE the body (`emit_compressed_hint`, `View::write`).
pub(crate) fn compressed_output_hint(code: i32) -> String
// → "[skim] compressed output (exit {code}). SKIM_PASSTHROUGH=1 for full output."
```

Always use these functions — never construct elision notices inline. `elision_marker` returns `None` when nothing is omitted, so callers can do `if let Some(m) = elision_marker(...) { ... }` cleanly.

**`compressed_output_hint`** is the single source of truth for the compressed-output hint string. It is used by both `cmd/execution.rs` (`compressed_hint_if_due`, the notice matrix) and the test runners that build a `View` (`cmd/test/shared.rs`, `pytest.rs`, `go.rs`) to keep the hint byte-identical across both paths.

**Preferred `unit` strings for `elision_marker`** — use these consistently across call sites to prevent string drift:

| Context                    | `unit` string     |
|----------------------------|-------------------|
| table / query result rows  | `"rows"`          |
| file body / release notes  | `"body lines"`    |
| release / workflow assets  | `"assets"`        |
| generic line output        | `"lines"`         |

## `CommandRunner` and `ChildGuard` — Execution Layer

`CommandRunner` (in `crates/rskim/src/runner.rs`) is a **stateless unit struct** (`#[derive(Default)]`, `new()` takes no args). It imposes no internal wall-clock timeout. `run_with_env` blocks on a plain `wait()` until the child process exits naturally.

**No child runtime timeout in `CommandRunner`.** The query stdin window limits the wait before a child start, not the child's runtime. To bound the runtime, use an external control:
- CI step timeout (GitHub Actions `timeout-minutes:`)
- The shell `timeout(1)` utility
- Agent tool timeout
- `Ctrl-C`

The 64 MiB memory cap (`MAX_OUTPUT_BYTES`) is unchanged — the removal of the time bound covers TIME only, not the MEMORY bound.

**`ChildGuard` kill-on-drop.** Every spawned child is immediately wrapped in `ChildGuard`, a RAII newtype around `std::process::Child`. Its `Drop` implementation calls `kill()` then `wait()`. On the normal execution path the child has already exited before drop fires, so `kill()` is a harmless `ESRCH` no-op. On any early-return path — the 64 MiB cap error, a pipe-capture failure, a reader-thread panic — the guard kills the still-running child before `run_with_env` returns, preventing zombie/orphan processes.

`RunnerError::Timeout` and `wait_with_timeout` no longer exist. Any code referencing them will not compile.

**Refused-chain latch.** `run_with_env`, `run_stdout_degrade` and `stream_child` call `ensure_chain_open` before a start and `note_finished_child` on the result. A child that exits 126 with the exact refusal line (`find_refusal_line` in `main.rs`) sets the process-wide latch `CHAIN_REFUSAL` and the start returns `RunnerError::ChainRefused`. Every later start fails at once, and `main` prints the line once and exits 126. `run_inherited_passthrough` and the gh streaming start only call `ensure_chain_open`: their stderr is not captured. A unit test never sets the latch; `refusal_line_of` is the pure decision. A new start site that captures stderr must use both calls.

## Project-Local npx Launcher (`--via-npx`, `runner.rs`)

The rewrite of `npx tsc`, `npx eslint`, `npx prettier`, `npx biome` and `npx oxlint` must start the project's own copy of the tool. The rewrite produces `skim <tool> <flag tail> --via-npx <rest>`, and skim then runs `npx --no-install <tool> <rest>`. The pieces:

- **`NpxTool`** (`runner.rs`) is the closed set of tools. `bin()` is the only name that reaches the file system or the `npx` argument list. `NpxTool::from_bin` maps a subcommand word to a tool.
- **`NPX_LOCAL_BIN_RULES`** (`rewrite/rules.rs`) names the `npx` rules that use the launcher, by `prefix`. `npx_local_tool(prefix)` gives the tool. `npx_flag_tails(tool)` gives every word run that can sit between `skim <tool>` and the flag (for example `--write`, `-w`, or nothing for prettier), longest first. Engine and dispatch both derive their position from these rules, so they cannot disagree. Test-only `NPX_RULES_NOT_LOCAL_BIN` lists the test-runner `npx` rules (vitest, jest, playwright, cypress) with a reason, because those start through `run_with_node_fallback`.
- **`engine.rs`** puts `VIA_NPX_FLAG` after the rewritten tool words and before the user's arguments and any `--` separator, and sets `RewriteResult.npx_tool`. Because the flag follows the rewritten words, a permission rule on `skim prettier --write` still matches.
- **`take_via_npx`** (`dispatch.rs`) is pure. It removes one flag at the fixed position and returns the tool and the remaining arguments. `dispatch_explicit` then calls `runner::request_npx(tool)` and dispatches the remaining arguments. Handlers never see the flag.
- **`local_node_bin(start, tool)`** checks for an executable `node_modules/.bin/<tool>` in the canonical start folder and its parents. It stops after a folder with a `.git` entry (file or folder) and after `LOCAL_BIN_WALK_LEVELS` levels. Every stat error means "not found". It is not cached.
- **`Launch`** is the result of `Launch::resolve(program, args)`: `spawn`, `argv`, `label`, `via`. For a plain start it is the caller's program and arguments. For an npx start it is `npx` with `--no-install <tool> <args>`. `resolve` checks the local bin again in the current folder at start time. It does this late on purpose: a path that starts no child (`skim eslint --via-npx` reading stdin) does no file system work. `Launch::plan` is the pure core and the test entry.
- **Failure paths.** A gone bin gives `Err(LocalBinGone)`, which prints `error:` and `hint:` lines and exits 127. A missing `npx` gives `spawn_error_line` (names `npx`) and no install hint (`install_hint` is `None`). A failed npx (`npx_failed`: non-zero or signal, empty stdout) forwards both streams raw with the same exit code, before `classify_exit` at `obtain_output` and before the parser in build `run_parsed_command`. The text is npm's, so no parser can summarise it.

**Hook side.** `hook.rs` builds the check once per hook call with `local_bin_probe(&json)` and passes it to `hook_rewrite`. The check uses `hook_cwd` (the `cwd` field when it is an absolute path that resolves, else the hook process folder; a relative or non-string `cwd` gives `None` and no rewrite) and `local_node_bin`, and it reads the folder only when it is asked. `hook_rewrite` filters the single-command result with it, and passes it to `compound.rs::try_rewrite_compound_with`. There, `npx_tool` is kept for the first segment only, and only when the check says yes. An `npx` segment in any later position, or a first one without its bin, stays as typed. Every other segment still rewrites, so a masking segment keeps its rewrite. When nothing else rewrites, the hook sends no response and writes nothing to stderr, so the command runs as typed. `try_rewrite_compound` (the `skim rewrite` command and `discover`) asks no question and treats the check as always yes. The source of a bare `| cat` pipe is the first segment, so it keeps the requirement.

**`SKIM_PASSTHROUGH=1` and the streaming sink.** On the `run_tool` path the escape hatch streams through `stream_passthrough_raw`, which also goes through `Launch::resolve`, so an npx run still starts the project-local tool. The build `run_parsed_command` has no bypass of its own.

Tests: `crates/rskim/tests/cli_npx_local_bin.rs` runs the built binary with a stub `npx` on a private `PATH` (handler argv, exit 127, raw npm failure, and the hook probe table for every `NPX_LOCAL_BIN_RULES` rule). Unit tests sit next to `take_via_npx`, `local_node_bin`, `Launch::plan`, `local_bin_probe`, `hook_rewrite` and the compound first-segment rule.

## Indefinite-Command Detection (`cmd/rewrite/indefinite.rs`)

`crates/rskim/src/cmd/rewrite/indefinite.rs` (added with the removal of the internal timeout) provides `is_indefinite_command(tokens: &[&str]) -> bool`. It detects daemon processes, watch modes, and live log followers so the dispatcher can pass them through with inherited stdio rather than capturing and compressing their output.

Key design principles:
- **Program-aware, not flag-generic.** Detection is keyed on specific program + flag combinations. Generic patterns like "any `-f` flag" would misfire on `grep -f`, `rm -f`, `git push -f`.
- **Conservative.** A missed daemon degrades to the buffered capture path (64 MiB cap still applies; `SKIM_PASSTHROUGH=1` is an escape hatch). A false-positive only loses compression for that run, never correctness.
- **Help and version tokens make the classifier return finite.** `has_help_or_version_flag` checks the full tail before the program-specific match. It does not decide who owns the flags. The separate dispatch checks decide whether a help flag before `--` requests skim help.
- **Leading env-var assignment tokens are skipped.** `NODE_ENV=dev npm run dev` — the function walks past any leading `KEY=VALUE` tokens (containing `=`) to find the real program name. `program_idx` is the position of the first token without `=`; `program = tokens[program_idx]`; `rest = &tokens[program_idx + 1..]`.

Categories recognized as indefinite:
- `watch <…>` — always
- Log followers: `tail`/`journalctl` + `-f`/`-F`/`--follow`; `docker [compose] logs` + `-f`/`--follow`; `kubectl logs` + `-f`/`--follow`
- Watch-mode build/test runners: `tsc --watch/-w`; `jest --watch/--watchAll`; `webpack --watch/-w`/`webpack serve`; `vite`/`rollup`/`esbuild` + `--watch`; `vitest` bare or `--watch` (finite when `run` subcommand present); `nodemon`/`serve`/`http-server`/`live-server` — always
- Dev servers: `next dev`, `nuxt dev`, `astro dev`, `ng serve`, `vite` bare/`dev`/`serve`/`preview`
- Package-manager scripts: `npm|yarn|pnpm|bun` with script `dev|start|serve|watch`

**`vitest_is_indefinite` implementation**: `!rest.contains(&"run")`. If the `run` token appears anywhere in the remaining args, the invocation is finite. This means `vitest run --reporter verbose` is correctly classified as finite.

**`pm_is_indefinite` implementation**: extracts the script name from the arg list, then checks it against `INDEFINITE_SCRIPTS = ["dev", "start", "serve", "watch"]` and `FINITE_SCRIPTS = ["build", "test", "install", "ci", "lint", "audit", "add", "remove", "update"]`. Script extraction varies by package manager:
- `npm`/`pnpm`: if first positional is `run` or `run-script`, script is second positional; otherwise script is the first positional
- `yarn`/`bun`: walks past `run`/`run-script` to find the script name (supports both `yarn dev` and `yarn run dev` styles)

**Two entry points consume `is_indefinite_command`:**
1. **Hook / rewrite path** — when the rewrite engine detects an indefinite command it returns no-rewrite, leaving the command unchanged.
2. **`dispatch()` in `cmd/dispatch.rs`** — before routing to any handler, calls `is_indefinite_command` and, when true and `!is_passthrough_mode()`, delegates to `run_inherited_passthrough(subcommand, args)`. This spawns the real binary with fully inherited stdio (stdin, stdout, stderr) — no capture, no compression, no analytics. The check fires regardless of whether stdin is a TTY.

**KB-INV-8 — stdin eligibility.** `should_read_stdin(args)` is true for non-terminal stdin if the arguments are empty or equal `["run"]`, except for a silent socket (see below). The `run` exception lets `cat output | skim vitest run` read the pipe. Bare `skim vitest` starts the live tool instead. The build tools never read stdin: `is_build_tool` in `cmd/dispatch.rs` keeps the passthrough gate open for them.

**The 300 ms window (`cmd/stdin_wait.rs`).** On Unix, skim waits up to 300 ms for first data or EOF on a socket stdin. Data or EOF keeps the filter role. If the socket stays silent, `should_read_stdin` is false for all routes, skim prints one stderr notice, and each child gets a null stdin (`child_stdin()`: `run_with_env`, `stream_child`, `gh run watch`). Skim caches the verdict per process. `npm ls`/`list`/`outdated`, `yarn outdated`, `pnpm outdated`, `pip list`, `ls` and `tree` opt into `StdinRead::IfReady`, which uses the same window for a pipe too. All other routes read a pipe to EOF, so an open pipe that sends nothing blocks them. Regular files and `/dev/null` do not use the window. Windows and other non-Unix systems retain the blocking read.

## Rewrite Engine — Fix A through Fix F (PR #340)

PR #340 fixed a class of silent false-negatives in the command-rewrite hook. Six fixes span both the rewrite engine (PreToolUse hook and `skim rewrite` CLI) and the shared tool handlers (both hook and PATH-wrapper surfaces). A later, independent addition — the global PATH-resolvability bail — adds a fourth rewrite-engine-only mechanism alongside Fix A/C/E; see its own section after Fix F below.

### Fix A — Flag-Drop Root Cause + Recurrence Guard

Rules that baked a required flag into `prefix` but not `rewrite_to` silently dropped it. Example: `ruff format --check` → `skim ruff` lost both `format` and `--check`, silently turning a dry-run into a destructive file rewrite.

**Correction**: All flags in `prefix[1..]` must appear in `rewrite_to`, unless the rule is on the `WRAPPER_REINJECTS` allowlist (each entry citing the compensating wrapper function).

**Recurrence guard** (`no_rule_silently_drops_prefix_flags` in `rules.rs`): a compile-time test that fails the build if any rule drops a prefix flag not on `WRAPPER_REINJECTS`. The helper function `check_rule_for_flag_drop` is shared between the guard test and a negative fixture (`synthetic_bad_rule_check`) so the fixture protects the real checker rather than a copy.

The before-run hook leaves `python3 -m pytest`, `python -m pytest`, `python3 -m mypy` and `python -m mypy` as typed.
The after-run hook can supply a view of their output.
The before-run hook also leaves all `cargo fmt` commands as typed.

**No rule for a command without a view.** The parsers of `cypress run` (text), `dprint`, `gofmt`, `pip check` and `pip list` without `--outdated` never prove a view, so a rewrite only adds words. If a wrapper needs the flags of such a tool, the row stays with `AFTER_RUN_ONLY` (`gofmt`, `cypress run`, `git fetch`): `skip_flags_for_tool` and `require_flags_for_tool` read the same table.

**`WRAPPER_REINJECTS` allowlist** — only the `python -m` rows, which give an after-run view. Each other rule keeps its flags in `rewrite_to`, because a formatter handler adds no mode flag.

**Affected rules corrected**:
- `ls -la` → `rewrite_to: ["skim", "ls", "-la"]`
- `ls -R` → `rewrite_to: ["skim", "ls", "-R"]`
- `ruff format --check` → `rewrite_to: ["skim", "ruff", "format", "--check"]`
- `ruff format` → `rewrite_to: ["skim", "ruff", "format"]`

### Fix B — Error Visibility (grep/rg/diff exit 1 hint suppression)

`grep`, `rg`, and `diff` exit 1 when they find no matches or detect a difference — a benign informational result. Previously the `[skim] compressed output (exit 1)` hint was printed, misleadingly implying an error. Exit ≥ 2 for these tools IS a real error and still shows the hint.

**Implementation**: `BENIGN_EXIT1_PROGRAMS = &["grep", "rg", "diff"]` constant in `cmd/execution.rs`. `should_emit_compressed_hint(program, code, tier_name) -> bool` encapsulates the decision and is unit-tested (a hint rule that is only inline at call sites would go untested). Called by `compressed_hint_if_due`; `emit_compressed_hint` writes the hint before the body. The exit code is still propagated faithfully — only the hint is suppressed.

### Fix C — Composed-Command Safety (interior newline detection)

Multi-line `git commit` messages with a heredoc were previously being merged into a single command by `split_whitespace`. The fix distinguishes trailing newlines (benign — agent PreToolUse hooks often add `\n` to the command string) from interior newlines (dangerous — indicate multi-line commands that `split_whitespace` would flatten).

**Implementation**: `command_needs_passthrough(cmd: &str) -> bool` in `cmd/rewrite/compound.rs` trims trailing whitespace before delegating to `rewrite_would_corrupt`. Applied at BOTH engine entry points — the agent hook (`hook.rs`) and the `skim rewrite` CLI path. The `rewrite_would_corrupt` function retains the strict `contains('\n')` check for the CLI path; `command_needs_passthrough` is the hook-layer guard only.

**F12 (2026-09-29) — the bail is no longer silent.** When `command_needs_passthrough` declines a hook-mode rewrite specifically because of an interior newline, `hook.rs::log_declined_multiline` now records a rate-limited line to `hook.log` (never stderr — hook mode's zero-stderr invariant). Before this, the bail produced 0 B stdout, 0 B stderr, exit 0, and an empty cache dir — indistinguishable from "nothing to rewrite." Class 2 disclosure (no loss: the original command still runs unmodified). The message deliberately omits the declined command text (unbounded, may carry credentials); `SKIM_HOOK_AUDIT=1` remains the channel that records the actual command, in `hook-audit.log`. See the `hook-binary-pinning` feature knowledge for the `warn_once_daily` keying details this reuses.

### Fix D — (Not directly in rewrite engine; covers shared handler corrections)

Fix D corrects stderr-error forwarding for grep/rg exit ≥ 2 (already provided by #317's `forward_stderr`; PR #340 made the hint exit-code-aware via Fix B which surfaces it correctly).

### Fix E — Pipe-Source Passthrough (global pipe short-circuit)

Commands appearing as the _source_ side of a pipe (`ls | head`, `git diff | head`, `wc -l f | head`) are NEVER rewritten, with **one exception**: a bare `<cmd> | cat` (exactly two segments, no redirects on the source, consumer is the literal token `cat` with no arguments). This is enforced GLOBALLY in `compound.rs`: `try_rewrite_compound` checks `has_pipe_operator(segments) && !is_bare_cat_pipeline(segments)` and returns `None` when that holds, so every OTHER pipe shape passes through untouched. No per-rule field controls this. `| cat > f`, `| cat | tee f`, and `| cat -n` are not bare and still refuse — `is_bare_cat_pipeline` re-checks `command_needs_exact_bytes` on the rejoined text before conceding the exception. Full mechanism and rationale: `hook-binary-pinning` feature knowledge, "The `| cat` Pipeline Exception."

### Fix F — (Shared handler correctness for additional tools)

Additional lint handler fixes (gofmt, prettier, rustfmt) that affect both the hook/rewrite surface and the PATH-wrapper surface.

### `grep` and `rg` Have No Rewrite Rule

The hook and `skim rewrite` leave each `grep` and `rg` command as typed, also as a segment of a compound command and in front of `| cat`. There are two reasons:

- Claude Code reads exit code 1 of a typed `grep` or `rg` as "no match", but it marks `skim grep` with exit code 1 as an error.
- `skim grep` and `skim rg` forward the bytes of the tool unchanged, so a rewrite saves nothing.

`grep_and_rg_have_no_rule` in `rules.rs` pins this. `skim grep`, `skim rg` and the PATH wrappers exist. On the wrapper surface, `skip_flags_for_tool` reads the flags that belong to a tool from its rewrite rules. So a wrapped tool without a rule needs a row in `SKIP_FLAGS_WITHOUT_RULE` (`cmd/rewrite/mod.rs`). Without the row, skim takes `rg --json` as its own flag. `PATH_COMMANDS` (`cmd/hooks/path_rules.rs`) has no search commands, because the host checks a typed command itself.

## Global PATH-Resolvability Bail (`try_rewrite` Step 2b)

A fourth rewrite-engine-only bail, added independently of PR #340's Fix A–F (landed 2026-09-29, `a2983e9`). `try_rewrite` in `cmd/rewrite/engine.rs` now returns `None` (no rewrite) when the program the rewritten command would spawn cannot be resolved on `PATH` — a check evaluated at the two points where `try_rewrite` has produced a rewrite (after a table rule matches, and after a `cat`/`head`/`tail` handler accepts), so it only ever probes a rule head or handler name and never the raw first token of an arbitrary command.

**The defect this closes**: every rewrite rule replaces the program the shell would have run with `skim <program> …`, and skim spawns `<program>` itself via `std::process::Command`. When nothing on `PATH` answers to that name, the rewrite doesn't degrade the reader's view — it destroys the answer. Measured on the host that motivated this: Claude Code ships `rg` as a shell **function** re-execing the agent binary, with no `rg` binary anywhere on `PATH`. `rg -n 'fn main' crates/` (unrewritten) returns 20711 bytes at exit 0; the rewrite `skim rg -n 'fn main' crates/` returns 0 bytes at exit 1 — and exit 1 is also ripgrep's own no-matches code, so "your search tool is missing" is indistinguishable from "your pattern matched nothing." #317 requires byte-faithful reconstruction or a bail; this bails.

**`runner::program_resolves(program) -> bool`** (in `crates/rskim/src/runner.rs`, alongside `CommandRunner`) is the probe. It answers exactly one question — "would `Command::new(program)` find it?" — never "would the shell run something for `program`?". Two things a `PATH` walk structurally cannot see, both false-`true` risks the function accepts as the safe direction (a missed bail costs a hard failure later; a spurious bail only costs a missed optimization):
1. `main()` calls `strip_skim_wrappers_from_path()` before anything else, so the probe sees `PATH` with `~/.skim/bin` already removed — correct for the eventual spawn, but not the `PATH` the user's shell used to resolve `program` in the first place.
2. A shell function, alias, or builtin is invisible to any `PATH` probe by construction — the exact `rg` case above.

**Resolution rules** (`resolves_in`, unit-testable against a synthetic `PATH`): a `program` containing `/` is stat'd directly as an explicit path (mirrors `CommandRunner::run_with_node_fallback`'s "the caller has a specific binary in mind" rule); an **absent** `PATH` variable reads as unresolvable (declining is the safe default when reachability can't be verified); an **empty** `PATH` element means the current directory, per POSIX/`execvp`. Windows `\`-separated absolute paths are not recognized as explicit paths (only `/` is checked) and fall through to the `PATH` search.

**Global in effect, not per-rule** — for two independent reasons. The predicate is program-agnostic: it asks nothing about which rule would fire, only whether the token the shell would have executed is spawnable. And `RewriteRule` structurally cannot express it: every one of its fields is a compile-time constant (`&'static [&'static str]`, `bool`, or a `Copy` enum), so no rule can carry a runtime probe.

**Cached, process-lifetime, never invalidated** (`cached_verdict`, an `RwLock<HashMap<String, bool>>` behind a `OnceLock`). `compound.rs::try_rewrite_compound` calls `try_rewrite` once per pipeline segment, so an uncached probe would re-walk `PATH` several times for one command. The key set is closed — only rule heads and handler names reach the cache — so it needs no eviction. A poisoned lock degrades to "assume it resolves" (the pre-probe behaviour) rather than panicking — this code runs inside a PreToolUse hook, where a panic is a failed hook.

**Rewrite-engine-only, exactly like Fix A/C/E.** `try_rewrite` (and therefore Step 2b) is called from `compound.rs`, `cmd/rewrite/mod.rs` (the `skim rewrite` CLI), and `hook.rs` — never from `dispatch.rs`'s wrapper-surface dispatch. A PATH-wrapper invocation of an unresolvable tool fails later, at the actual spawn, through the ordinary `SpawnFailed`/`is_spawn_error` path — this bail has no wrapper-surface analogue because wrappers never decide whether to rewrite in the first place.

## Already-Compact Command Acknowledgement (`cmd/rewrite/acknowledge.rs`)

`acknowledge.rs` maintains a list of commands whose output is already near-optimal — rewriting them would add overhead without compression gains. Most of these commands have no skim handler and no rewrite rule. The `prettier --check` and `rustfmt --check` forms are the exception: they ALSO have rewrite rules (see `WRAPPER_REINJECTS`), and `npx prettier --check` is in `NPX_LOCAL_BIN_RULES`. Which of the two lists wins depends on the caller: the `skim rewrite` CLI and `discover`/classify read the acknowledge list first, so they report the command as already compact (the CLI echoes the typed command; in `discover`, `AlreadyCompact` maps to the status `already compact`). The PreToolUse hook calls `try_rewrite` and never reads the acknowledge list, so it rewrites `npx prettier --check src` to `skim prettier --via-npx src` when the project holds `prettier`.

`ACK_PREFIX_PATTERNS: &[&[&str]]` — current entries:
- `["git", "worktree", "list"]` — small table, no meaningful compression
- `["prettier", "--check"]` — near-zero output on a clean codebase; skim header overhead exceeds compression gain (AD-RW-11)
- `["npx", "prettier", "--check"]` — same rationale; also a rewrite rule in the table (`NPX_LOCAL_BIN_RULES`), used by the hook
- `["rustfmt", "--check"]` — empty on clean, short diff headers on failure
- `["cargo", "fmt", "--check"]` — `rustfmt --check`-equivalent wrapper; same empty-on-clean contract
- `["cargo", "fmt", "--", "--check"]` — pass-through variant (`--` is a separator, not an operator)

`is_segment_ack(tokens: &[&str]) -> bool` — returns `true` if the token slice starts with any acknowledged-compact prefix. Used by `classify_command` to return `CommandClassification::AlreadyCompact` instead of `Unhandled`.

**Important**: ALL `prettier --check ...` commands are ACKed (including those with file args), because even with files, the output list is brief enough that compression overhead exceeds the gain for small to medium projects. This is a deliberate design decision (AD-RW-11).

**Interaction with `WRAPPER_REINJECTS`**: the `["prettier", "--check"]`, `["npx", "prettier", "--check"]`, `["rustfmt", "--check"]`, `["cargo", "fmt", "--check"]`, and `["cargo", "fmt", "--", "--check"]` entries appear in BOTH `ACK_PREFIX_PATTERNS` and `WRAPPER_REINJECTS`. The ACK list covers the classification path (the `skim rewrite` CLI and discover/classify), not the hook; `WRAPPER_REINJECTS` covers their corresponding rewrite rules in the rule table. These two allowlists are independent.

**Discover labels and statuses.** A label identifies a program or a two-word prefix from the rewrite table. Other labels include `(compound)`, `(script)`, and `(other)`. The report does not print command text. A logged `skim` command gets `served by skim` before the raw head check. A served row uses a known skim subcommand or a rewrite rule program, with a second word only for a rewrite rule prefix. If a file-read origin tag is present, only `cat`, `head`, and `tail` give a name. Unknown names give `(other)`. For other commands with one segment and one recognized head, `RAW_BY_DESIGN_TOOLS` gives `raw by design` for `df`, `du`, `find`, `grep`, `ls`, `ps`, `rg`, and `wc`. The remaining statuses come from `classify_command`: `rewritable`, `already compact`, `raw by design` (`is_raw_by_design`: `cat` of a code file, `grep` and `rg`), or `unhandled`. A search in a compound command does not hide the other segments: `cargo test && grep x a` is `rewritable`. Except for `raw by design`, status can depend on `PATH` and the working folder of the run.

## `BuildResult` — Output Type

`BuildResult` (in `crates/rskim/src/output/canonical.rs`) carries:
- `success: bool`
- `warnings: usize`
- `errors: usize`
- `duration_ms: Option<u64>` — cargo does not report duration in JSON; gradle and maven do report duration when `BUILD SUCCESSFUL` appears
- `error_messages: Vec<String>` — formatted per-error strings, plus grouped warning codes for clippy

The `rendered` field is pre-computed in `BuildResult::new()`. On success it renders as `OK warnings: N errors: 0`; on failure it appends each `error_messages` entry indented with a space. Error messages are only printed on failure — clippy warning code summaries are appended to `error_messages` but silently carried on a successful clippy run.

`BuildResult::render` is a private `fn` in `canonical.rs`. The other canonical types (`LintResult`, `DbResult`, `GitResult`, `PkgResult`) follow the same pattern. `DbResult::render` writes the names and the rows with TABs, then the row count.

## Regex Compilation

All regex patterns are compiled once via `LazyLock<Regex>` at module scope. This avoids per-call recompilation and is the standard pattern across all build and lint parsers.

```rust
static CARGO_ERROR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"error\[E\d+\]").expect("valid regex"));
```

Use `.expect("valid regex")` not `.unwrap()` — the expect message documents intent and is visible in panics.

## Shared Test Helpers

All build parser tests (and tests across the `cmd` subtree) use the shared helpers from `crate::cmd::test_utils`. This is a **standalone file** (`cmd/test_utils.rs`) compiled under a `#[cfg(test)]` gate in `cmd/mod.rs` — it is NOT an inline `mod test_utils { ... }` block.

The module was renamed from `test_support` to `test_utils` in PR #126. All ~75 references across `crates/rskim/` were updated. Legacy `test_support` imports will not compile.

The three helpers available:
- `make_output(stdout: &str) -> CommandOutput` — success case: stderr empty, exit_code Some(0), duration ZERO
- `make_output_full(stdout, stderr, exit_code: Option<i32>) -> CommandOutput` — full control for non-zero exits, stderr content, signal-kill (None exit code)
- `load_fixture(subdir: &str, name: &str) -> String` — loads from `tests/fixtures/cmd/{subdir}/{name}`; both `subdir` and `name` must be single path components validated by a `Component::Normal` check (rejects `/`, `\`, `..`, absolute paths, and drive-relative paths); panics with a clear message if the file cannot be read

The `load_fixture` traversal guard uses `std::path::Path::new(s).components()` and asserts that the path parses to exactly one `Component::Normal(_)` component. This is more robust than character exclusion — it rejects OS-level traversal sequences that don't contain `/` or `\` directly (e.g., Windows drive-relative paths).

Build parser tests import as `use crate::cmd::test_utils::{make_output_full, load_fixture}`. Fixture files for build parsers live at `tests/fixtures/cmd/build/` (e.g., `cargo_build_fail.json`, `cargo_build_ok.json`, `clippy_fail.json`, `clippy_warnings.json`, `make_errors.txt`, `tsc_errors.txt`).

Cargo test parser fixtures live at `tests/fixtures/cmd/test/` (e.g., `cargo_pass.json`, `cargo_fail.json`, `cargo_panic_char_boundary.txt`).

Do not redeclare local versions — use the canonical source to prevent drift.

## Anti-Patterns

- **Adding tool-specific spawn logic to `run_parsed_command`**: the shared function must remain tool-agnostic. Tool-specific env vars (`CARGO_TERM_COLOR=never`) and flags belong in the per-tool `run()` function.

- **Returning `ParseResult::Degraded` from Tier 1**: Tier 1 must only emit `Full`. If the parse is partial, it is not a Tier 1 parse — fall through to Tier 2. Mixing `Full` and `Degraded` from the same tier breaks the diagnostic signal.

- **Using `try_tier1` signature for regex-only parsers**: tsc's "Tier 1" is a regex on stdout, but it still returns `ParseResult::Full` (not `Degraded`), because stdout is the stream where tsc writes its errors.

- **Omitting the empty-output success check**: gradle, maven, tsc, and make all treat empty stdout+stderr as a successful build when `exit_code == Some(0)`. Skipping this check causes `ParseResult::Passthrough("")` instead of `ParseResult::Full(success)`.

- **Switching build parsers to use `run_tool<T>` or `run_parsed_command_with_mode`**: the build family intentionally diverges. See the Infrastructure section above. The signatures are incompatible: `run_parsed_command` takes a `BuildParser` (plain `fn(&CommandOutput)` pointers); `run_tool<T>` takes `FnOnce(&CommandOutput)` via `run_parsed_command_with_mode` which takes `FnOnce(&CommandOutput, &[String])` (two args). Mixing them will fail to compile.

- **Declaring a new tool in `run()` dispatch without adding it to the help text and error messages**: the unknown-tool error message and `print_help()` list supported tools by name — both must be updated when adding a new parser. Also add the tool name to `KNOWN_SUBCOMMANDS` in `cmd/registry.rs` and the `dispatch()` match arm in `cmd/dispatch.rs`.

- **Adding a build tool as a passthrough dispatcher**: build tools should use the strict dispatcher model (error on unknown subcommand), not the passthrough model used by `swift`/`dotnet`. Build commands have a finite, well-defined subcommand set; passthrough is reserved for tools with wide lifecycle subcommand surfaces that agents invoke routinely.

- **Applying three-tier degradation to `cargo fmt`**: `parse_fmt` is intentionally two-tier (Full or Passthrough). Do not add a Tier 2 regex fallback to `parse_fmt` — `cargo fmt` produces no structured diagnostic output, so Degraded would carry no useful signal. The two-tier model is by design.

- **Declaring local `make_output` or `load_fixture` in build test modules**: use `crate::cmd::test_utils` instead. Local redeclarations drift from the canonical definition (e.g., duration field set to arbitrary millisecond values instead of `Duration::ZERO`).

- **Using `super::super::test_utils` or `test_support` import paths**: the module is now a standalone file `cmd/test_utils.rs`, not an inline block, and was renamed from `test_support` in PR #126. The canonical import path is `crate::cmd::test_utils::{...}` for any module in the `cmd` subtree.

- **Referencing `obtain_output` or `render_output<T>` as being in `cmd/mod.rs`**: both functions were moved to `cmd/execution.rs` during the PR #267 refactor. `cmd/mod.rs` no longer contains these — it is a coordination/re-export point only.

- **Adding `DEFAULT_CMD_TIMEOUT` or any internal timeout to `run_parsed_command`**: that constant has been deleted on purpose. `CommandRunner` is stateless and imposes no time bound. External timeout mechanisms are the caller's responsibility.

- **Using a generic watch-flag check for `is_indefinite_command`**: the function is keyed on specific program + flag pairs. Never add a generic "any command with `-f`" or "any command with `--watch`" branch — that would misfire on `grep -f`, `rm -f`, `git push -f`, etc. Add program-specific branches only.

- **Use the correct help check.** `has_help_or_version_flag` only classifies a run as finite. Use `wants_skim_help` to select skim help in a dispatcher that supports both help flags. That decision must ignore tokens after `--`.

- **Omitting `expected_exit_codes` and `forward_stderr` when constructing `ToolRunConfig` or `ParsedCommandConfig`**: both fields have no defaults — every construction site must supply them explicitly. Missing them will fail to compile. Audit the appropriate values for the tool (see the Exit-Disposition Matrix section above).

- **Silently truncating output without `elision_marker`**: any hard bound that drops output must use `output::elision_marker` (or `elision_marker_unbounded` for streaming). Never emit a cap message inline — it would lack exact counts and the `SKIM_PASSTHROUGH=1` escape hatch.

- **Calling `classify_exit` on `unwrap_or(1)` output**: `classify_exit` must be called on the raw `Option<i32>` so that `None` (signal kill) maps to `UnexpectedFailure` regardless of what value `expected_exit_codes` contains.

- **Adding a new rewrite rule with a flag in `prefix` but not `rewrite_to`**: this drops the flag silently (Fix A). The `no_rule_silently_drops_prefix_flags` test will catch it and fail the build. Either include the flag in `rewrite_to`, or add a `WRAPPER_REINJECTS` entry citing the compensating handler function. The test uses `check_rule_for_flag_drop` — a negative fixture (`synthetic_bad_rule_check`) protects the checker itself.

- **Printing `[skim] compressed output (exit 1)` for grep/rg/diff exit 1**: these are benign informational results (no match / files differ). Only exit ≥ 2 for these tools is a real error. The `BENIGN_EXIT1_PROGRAMS` constant in `cmd/execution.rs` and `should_emit_compressed_hint` govern this — do not inline the hint decision at call sites.

- **Rewriting commands with interior newlines**: `command_needs_passthrough` detects interior newlines and bails. Do not strip or normalize the command string before calling it — trailing newlines are benign but interior newlines indicate multi-line commands that `split_whitespace` would corrupt. Apply `command_needs_passthrough` on the raw hook-input string. Since F12, the hook-mode bail is no longer silent for this specific trigger: it logs a rate-limited signal to `hook.log` (never the declined command text) — see the Fix C section above.

- **Rewriting a command whose target program cannot be resolved on `PATH`**: the Step 2b bail (`target_program_is_unresolvable` / `runner::program_resolves`) exists precisely because a rewrite that cannot spawn its target destroys the answer rather than degrading it. Do not move Step 2b back onto the raw first token (before the rule-matching loop): the probe stats whatever token it is given, so it must run only after a rule or handler has matched. Do not attempt to special-case it per rule — `RewriteRule` cannot carry a runtime probe by construction.

- **Adding new already-compact commands to the rewrite rule table instead of `ACK_PREFIX_PATTERNS`**: commands with near-zero output (e.g. format-check commands on a clean codebase) belong in `acknowledge.rs`. If the skim header overhead exceeds the compression gain, the command should be ACKed, not wrapped.

- **Sniffing `is_nextest` from `runner_args.first()`**: the old positional sniff misfired when `cargo test nextest` was used as a test-name filter. The `is_nextest` flag is now threaded explicitly from `dispatch_cargo` — "test" arm always passes `false`, "nextest" arm always passes `true`. Never re-derive it from positional args.

- **Setting `expected_exit_codes = &[100]` for nextest**: nextest writes its full report to stderr. Routing exit 100 into the compress path blanks the output (net-savings guard sees empty stdout → raw wins → nothing prints). Declare `&[]` instead, so all non-zero nextest exits forward raw stderr verbatim.

- **Omitting `"run"` from the `cargo nextest run` rewrite rule**: without `"run"` in `rewrite_to`, the dispatch layer receives bare `"nextest"` and routes through the wrong arm, executing `cargo test nextest …` instead of `cargo nextest run …`.

- **Injecting `--session-id` into the rewritten command**: `inject_session_id_into_parts` has been removed. Session attribution flows via the sidecar file (`write_session_id` at hook time). Adding `--session-id` back to the rewritten command causes "unrecognised option" failures in underlying tools.

- **Skipping `skip_net_savings_guard` when constructing `ParsedCommandConfig` or `ToolRunConfig` for JSON-output paths**: JSON responses must never be rewritten to non-JSON. Set `skip_net_savings_guard: true` for any path that uses `OutputFormat::Json`; otherwise the guard may emit raw text instead of the JSON the caller expects.

- **Deferring an inconsistency you noticed in a sibling build parser while you add a new one**: fix it in the same change. A parser added beside an unfixed sibling copies the flaw.

## Gotchas

- **Degradation markers and parse notices are silent by default**: `emit_markers` in `ParseResult` only writes to stderr when `SKIM_DEBUG=1` or `--debug` is set. In normal operation, Tier 2 (`Degraded`) and Tier 3 (`Passthrough`) passes are silent — no `[skim:warning]` or `[skim:notice]` lines appear. This means a build that degrades to regex fallback gives no on-screen indication unless debug mode is active. Enable `SKIM_DEBUG=1` when diagnosing unexpected parse behavior.

- **`--message-format` injection must happen before `--`**: `inject_flag_before_separator` places the flag before `--`. If it were appended after `--`, cargo would treat it as an argument to the compiled binary, not to cargo itself.

- **Cargo warning codes are grouped into `error_messages`, not a separate field**: clippy warning codes (`dead_code: 2 occurrence(s)`) are appended to `error_messages` in `BuildResult`. They are not rendered on a successful clippy run.

- **Make combines stdout and stderr**: make sends compiler diagnostics to whichever stream the child compiler uses. Always combine both streams before parsing.

- **`build-finished` is required for Tier 1 in cargo**: `try_tier1_json` returns `None` (falls through to Tier 2) if no `build-finished` NDJSON line appears. This means an incomplete JSON stream — e.g., a killed cargo process — degrades gracefully rather than reporting false success.

- **`note` severity in GCC diagnostics is not counted as an error**: `try_tier1_diagnostics` in make.rs counts `error` and `fatal error` as errors, `warning` as warnings, and skips `note`. Notes are still included in `error_messages` for context.

- **Make noop-after-errors must not discard accumulated diagnostics**: The `MAKE_NOOP_RE` check in `try_tier1_diagnostics` is guarded by `!any_match`. A "Nothing to be done" or "is up to date" line triggers an immediate success return ONLY when no diagnostic lines have been accumulated yet.

- **Signal-killed process (exit code `None`) in empty-output path is failure**: The empty-output early return uses `output.exit_code == Some(0)` for success, not `!= Some(1)`. A signal-killed process has `exit_code: None` — that must map to `success = false`.

- **No internal timeout; long builds block until completion**: `run_parsed_command` blocks until the child process exits naturally. There is no wall-clock cap inside skim, by decision. A `cargo test --all-features` on a large workspace will hold the call for as long as it takes. `ChildGuard` ensures the child is reaped on early return, but it does not impose a time limit.

- **Gradle success requires both zero exit code AND absence of `BUILD FAILED` text**: Tier 1 checks both conditions. If gradle exits 0 but prints `BUILD FAILED`, skim prints gradle's own text and exits 0.

- **Maven success requires `BUILD SUCCESS` text, not just zero exit code**: unlike most tools, maven's Tier 1 explicitly checks that `MAVEN_SUCCESS_RE.is_match(combined)` is true. A clean exit without the success marker sets `success = false`.

- **Gradle duration parsing only handles `X.XXX secs` format**: the `parse_gradle_duration` function splits on whitespace and parses the first token as `f64`. Multi-part durations like `1 min 2 secs` return `None` and `duration_ms` is left as `None` in `BuildResult`.

- **tsc empty-output check is placed after the regex tier**: unlike make.rs (which guards empty output at the top of `parse_make`), tsc.rs checks for empty output only after the regex finds no error.

- **`load_fixture` traversal guard uses `Component::Normal` check, not character exclusion**: the guard changed in PR #126 from `contains(['/', '\\']) || == ".."` to a `Path::new(s).components()` exhaustive check. This is more robust — it also rejects absolute paths (`/foo`) and drive-relative paths (`C:foo`). A single `Component::Normal(_)` with no second component is the only accepted form.

- **`is_indefinite_command` fires regardless of stdin TTY**: in `dispatch()`, the indefinite-command guard does not check `is_terminal()`. CI pipelines and PATH-wrapper sub-agents always have non-TTY stdin; gating on TTY would skip daemon detection for skim's primary consumers. Trade-off: `cat output | skim vitest` runs vitest live rather than parsing piped input (use `skim vitest run` to compress piped output instead).

- **`is_indefinite_command` skips leading env-var tokens**: `NODE_ENV=dev npm run dev` works correctly because the function finds `program_idx` by scanning for the first token without `=`. If you pass `["NODE_ENV=dev", "npm", "run", "dev"]`, `program` is `"npm"`, not `"NODE_ENV=dev"`. This is transparent to callers — tokenize as-is.

- **`vitest_is_indefinite` checks for `run` anywhere in `rest`**: `!rest.contains(&"run")` — if `run` appears at any position (not just first), vitest is classified as finite. This means `vitest --reporter verbose run` is also finite, matching vitest's actual behavior.

- **`pm_is_indefinite` guards against FINITE_SCRIPTS before returning false for unknown scripts**: both `INDEFINITE_SCRIPTS` and `FINITE_SCRIPTS` are checked. An unknown script name (not in either list) returns `false` — treat as finite. This is conservative: a new package-manager script that isn't in either list won't accidentally block compression.

- **`cargo test` Tier-2 on stable toolchain may produce no per-entry `detail` when block parsing fails**: `parse_failure_details` attaches per-test panic output from `---- name stdout/stderr ----` blocks. If no blocks are found (e.g. very old toolchain or unusual output format), the safety net sets `TestResult.context` to `failure_context_body(text)` so the raw failure section is still surfaced in the rendered output.

- **`offset_in` uses pointer arithmetic to slice from the marker line**: `part.as_ptr() as usize - text.as_ptr() as usize`. This is valid because `failure_section` passes a `lines()` element that borrows from the same text. Do not replicate this pattern without confirming the lifetime guarantee.

- **`View::write` uses both streams**: the `[skim] compressed output` hint goes to stderr first; the `--- failure context ---` banner and body, if due, go to stdout after the summary. The stderr of the failed child comes last, on stderr.

- **A parser verdict never changes the exit code of a child**: in `run_parsed_command_with_exit` the `bool` of the closure sets the exit code only for `ExitSource::Stdin`. A child that exits 0 with failure words in its text gives exit 0.

- **`rewrite_would_corrupt` bails on ANY newline, but `command_needs_passthrough` only bails on interior newlines**: the hook layer must call `command_needs_passthrough` (trims trailing whitespace first). Direct callers of `rewrite_would_corrupt` (e.g., CLI path) receive the full strict check including trailing newlines. Never swap the two.

- **`no_rule_silently_drops_prefix_flags` uses `check_rule_for_flag_drop` shared with its negative fixture**: the fixture `synthetic_bad_rule_check` deliberately constructs a bad rule and asserts the helper returns `Some(dropped_flag)`. This means both the guard and the fixture call the SAME code — a bug in `check_rule_for_flag_drop` would cause both to fail together rather than one silently hiding the other's breakage.

- **`is_segment_ack` uses prefix matching, not exact matching**: `["prettier", "--check"]` ACKs ALL `prettier --check ...` invocations, including those with file arguments. The decision to ACK the entire prefix family is deliberate (AD-RW-11) — compression overhead exceeds the gain for these tools regardless of file arguments.

- **The two interception surfaces (hook/rewrite vs. PATH wrappers) do NOT both benefit from Fix A/C/E — and the PATH-resolvability bail is a fourth rewrite-engine-only mechanism, not a third**: Fix A (flag preservation), Fix C (interior newline detection), and the global PATH-resolvability bail (`try_rewrite` Step 2b) are all rewrite-engine properties — they apply to the PreToolUse hook, `compound.rs`'s segment splitting, and the `skim rewrite` CLI, all of which call `try_rewrite`. None of the three apply to PATH wrappers, where `try_rewrite` is never called, flags arrive as ordinary argv, and an unresolvable program simply fails later at the real spawn. Fix B (hint suppression) and Fix F (handler corrections) affect the shared per-tool handlers, so they benefit both surfaces. Tests that drive the `--hook`/rewrite path do not exercise the wrapper path and vice versa.

- **The net-savings guard baselines against the raw text, not only stdout**: for a child that passed, `raw_output` in `run_test_runner` is the combined stdout+stderr after ANSI stripping, and `raw_cow` in the build `run_parsed_command` is the same combined stream. For a failed child, the stderr shows in both views, so it is in neither side (`run_test_runner`) or in both sides (build).

- **nextest stderr-only reporting interacts with the net-savings guard**: nextest writes its entire report to stderr, leaving stdout empty. If nextest failure were routed to the compress path, the guard would baseline against empty stdout → compressed body is always "larger" → guard fires → `emit_raw_passthrough("")` → blank output. This is why `cargo_expected_exit_codes(is_nextest=true) = &[]` — forward raw, never attempt to compress nextest failures.

- **`strip_session_id_flag` is a defense-in-depth guard, not a primary filter**: the hook (`hook.rs`) no longer injects `--session-id`. `strip_session_id_flag` only fires for OLD hook binaries talking to a NEW skim binary. The fast-path (`!args.iter().any(|a| a.contains("--session-id"))`) ensures it is allocation-free on every normal call.

- **KB-INV-4 / KB-INV-3: `npx_failed` looks at stdout only, and the probe runs twice**: a tool that fails with diagnostics on stdout (for example `tsc`) is not an npx failure, so its output still reaches the parser. `npx_failed` is true only when stdout is empty and the exit is non-zero or a signal. The project-local bin is also checked twice: once by the PreToolUse hook and again by `Launch::resolve` at start time, because the folder can change between the two.
- **KB-AP-5: a failed npx probe is invisible by design**: the hook writes no stderr and no permission decision when `local_bin_probe` says no for an `npx` segment, and the segment stays as typed. When that segment is the only one to rewrite, the hook writes no stdout either. Nothing marks the missing rewrite except the audit log (`SKIM_HOOK_AUDIT=1`). Check `node_modules/.bin/<tool>` in the hook folder (and parents to the repository root) first when a rewrite is missing.

## Key Files

- `crates/rskim/src/cmd/build/mod.rs` — dispatcher (`run`), shared `run_parsed_command`, `print_help`; now includes net-savings guard call with `savings_decision(raw_cow, result.content())`; `run_parsed_command` starts through `Launch::resolve` and forwards a failed npx start raw before the parser
- `crates/rskim/src/cmd/build/cargo.rs` — cargo build/check/clippy: `run`/`run_check`/`run_clippy` all delegate to `run_with_json_format` (NDJSON Tier 1, regex Tier 2); `run_fmt` uses a separate two-tier `parse_fmt` (empty → Full, non-empty → Passthrough)
- `crates/rskim/src/cmd/build/tsc.rs` — TypeScript compiler: regex-on-stdout Tier 1 with its completeness proof, empty-output check after it, then passthrough
- `crates/rskim/src/cmd/build/make.rs` — GNU make: GCC diagnostics Tier 1, noise-strip Tier 2, eight `LazyLock<Regex>` patterns plus one literal `starts_with` check
- `crates/rskim/src/cmd/build/gradle.rs` — Gradle/Gradlew: task outcome + Java/Kotlin diagnostic Tier 1 (with duration), noise-strip Tier 2 (six `LazyLock<Regex>` patterns)
- `crates/rskim/src/cmd/build/maven.rs` — Maven/Mvnw: `[ERROR]`/`[WARNING]` + build summary Tier 1 (with duration), noise-strip Tier 2 (two `LazyLock<Regex>` patterns, two duration formats)
- `crates/rskim/src/output/mod.rs` — `ParseResult<T>` enum definition and helpers; `elision_marker`, `elision_marker_unbounded`, `compressed_output_hint` (#317 loud elision + hint helpers)
- `crates/rskim/src/output/canonical.rs` — `ReportsFailure` (`reports_failure`, `reads_as_failed_run`, `is_complete`, `complete_if`); `BuildResult` (pre-rendered output); `TestResult` (with `context: Option<String>` safety net, `with_context` constructor and `replaces_reports`)
- `crates/rskim/src/cmd/mod.rs` — coordination point: declares all submodules, re-exports public API; inline helpers: `user_has_flag`, `inject_flag_before_separator`, `extract_show_stats`, `extract_json_flag`, `extract_output_format`, `should_read_stdin` (stdin-eligible when empty args OR `args == ["run"]`, and stdin is no terminal and no silent socket), passthrough checks, resolvers
- `crates/rskim/src/cmd/stdin_wait.rs` — the 300 ms window: `StdinRead`, `is_silent_socket`, `child_stdin`
- `crates/rskim/src/output/kept_lines.rs` — `lines_of_view`, `UNKNOWN_LINES_LIMIT`, `ViewOfStderr`
- `crates/rskim/src/cmd/dispatch.rs` — `dispatch()`, `run_raw_passthrough()`, `run_inherited_passthrough()`, per-tool dispatcher helpers, `strip_session_id_flag` (#350 defense-in-depth for stray `--session-id`), `run_cargo_tests` (shared tail for test/nextest arms with explicit `is_nextest` threading); `dispatch_explicit` and `take_via_npx` (the only reader of `--via-npx`); `run_inherited_passthrough` starts through `Launch`
- `crates/rskim/src/cmd/execution.rs` — `OutputFormat`, `RunContext`, `ParsedCommandConfig<'_>` (with `expected_exit_codes`, `forward_stderr`, `skip_net_savings_guard`), `ToolRunConfig<'_>`, `run_tool<T>`, `run_parsed_command_with_mode`, `run_parsed_command_with_exit` (#317), `ExitDisposition`, `classify_exit`, `BENIGN_EXIT1_PROGRAMS`, `should_emit_compressed_hint`, `emit_compressed_hint`, `SavingsDecision` (#350), `savings_decision` (#350), `emit_raw_passthrough` (#350), `longest_nonwhitespace_run` (#350), `format_analytics_label`, `combine_output`, `obtain_output`, `render_output<T>`, `record_and_report`, `passthrough_raw`; `obtain_output` returns `ControlFlow<ExitCode, (CommandOutput, ExitSource)>`; `ExitSource`, `exit_code_from_status`, `raw_unless_view_is_proven`, `own_failure_text`, `parser_input`, `emit_signal_notice_if_due`; `stream_passthrough_raw`
- `crates/rskim/src/cmd/security.rs` — `sanitize_for_display`, `scrub_db_args`, `scrub_infra_args`
- `crates/rskim/src/cmd/registry.rs` — `KNOWN_SUBCOMMANDS` (sorted, binary-searchable via `binary_search`), `is_known_subcommand`, `is_meta_subcommand`, `wrapper_targets`
- `crates/rskim/src/cmd/test_utils.rs` — standalone test helper module (compiled under `#[cfg(test)]` gate): `make_output`, `make_output_full`, `make_output_stderr`, `load_fixture` (with `Component::Normal` traversal guard); import as `crate::cmd::test_utils`; renamed from `test_support` in PR #126
- `crates/rskim/src/runner.rs` — `CommandRunner` (stateless unit struct, `#[derive(Default)]`), `CommandOutput`, `ChildGuard` (kill-on-drop RAII), `is_spawn_error`, `MAX_OUTPUT_BYTES` (64 MiB); no timeout, no `RunnerError::Timeout`; `program_resolves` (PATH-resolvability probe), `cached_verdict`/`PROGRAM_RESOLVES_CACHE` (process-lifetime memoisation), `resolves_in` (testable core); npx launcher: `NpxTool`, `VIA_NPX_FLAG`, `local_node_bin`, `Launch` (`resolve`/`plan`/`spawn_error_line`/`install_hint`/`npx_failed`), `LocalBinGone`, the one `NPX_REQUEST` latch and `request_npx`
- `crates/rskim/src/cmd/rewrite/indefinite.rs` — `is_indefinite_command(tokens: &[&str]) -> bool`; program-aware daemon/streaming detection with env-var prefix stripping; consumed by the rewrite hook path and by `dispatch()`'s `run_inherited_passthrough` gate
- `crates/rskim/src/cmd/rewrite/rules.rs` — declarative rewrite rules; `all_rules()` iterator; structural guard `no_rule_silently_drops_prefix_flags` with `WRAPPER_REINJECTS` allowlist (#340, Fix A); `check_rule_for_flag_drop` helper; `cargo nextest run` rewrite preserves `"run"` token (#367); `NPX_LOCAL_BIN_RULES`, `npx_local_tool`, `npx_flag_tails`, test-only `NPX_RULES_NOT_LOCAL_BIN`
- `crates/rskim/src/cmd/rewrite/compound.rs` — `command_needs_passthrough` (hook-layer guard); `rewrite_would_corrupt` (strict check); `split_compound`, `try_rewrite_compound`, `has_pipe_operator` (global pipe passthrough — Fix E); `try_rewrite_compound` keeps `npx_tool` from the first segment only
- `crates/rskim/src/cmd/rewrite/acknowledge.rs` — `ACK_PREFIX_PATTERNS` (already-compact command list, AD-RW-11); `is_segment_ack(tokens: &[&str]) -> bool` (prefix match)
- `crates/rskim/src/cmd/rewrite/engine.rs` — `try_rewrite` (Step 2b: `target_program_is_unresolvable` / `target_program_resolves` — global PATH-resolvability bail, `#[cfg(test)]`-overridable via `RESOLVER_OVERRIDE`), `try_custom_handlers`, `strip_env_vars`, `strip_cargo_toolchain`, `split_at_separator`; `npx_tool` on the rewrite result and `--via-npx` insertion for the `NPX_LOCAL_BIN_RULES` rules
- `crates/rskim/src/cmd/rewrite/hook.rs` — `run_hook_mode`, `parse_agent_flag`, `audit_hook`; `inject_session_id_into_parts` removed (#350); session attribution via `write_session_id` sidecar only; `hook_cwd`, `local_bin_probe` and `hook_rewrite` (the npx probe, applied to the rewrite before the auto-mode withhold arm in the response `match`)
- `crates/rskim/src/cmd/test/cargo.rs` — `run(args, is_nextest, show_stats, rec)` for `skim cargo test` and `skim cargo nextest run`; `build_cargo_args(args, is_nextest)` and `cargo_expected_exit_codes(is_nextest)` as pure extracted helpers (#367); `parse_failure_details` state machine for stable-toolchain `---- name stdout/stderr ----` blocks (#317)
- `crates/rskim/src/cmd/test/shared.rs` — `run_test_runner`, `scrape_failures`, `failure_context_body` (#317), `View`, `context_shows_the_rest`, `json_reports`, `result_of_reports`, `piped_text_failed`, `text_to_parse`, `try_read_stdin`, `run_passthrough`, `TestKind`, `ArgPreparation`, `TestRunnerConfig`; net-savings guard applied in `run_test_runner` (#350)
- `crates/rskim/tests/fixtures/cmd/build/` — fixture files: `cargo_build_fail.json`, `cargo_build_ok.json`, `clippy_fail.json`, `clippy_warnings.json`, `make_errors.txt`, `make_nothing.txt`, `make_recursive.txt`, `make_success.txt`, `make_warnings_only.txt`, `tsc_errors.txt`
- `crates/rskim/tests/fixtures/cmd/test/` — fixture files: `cargo_pass.json`, `cargo_fail.json`, `cargo_panic_char_boundary.txt` (regression for Addendum 2 char-boundary panic)

## Related

- `crates/rskim/src/output/mod.rs` — owns `ParseResult<T>`, the type returned by all three-tier parsers across the whole codebase (lint, test, infra, build); `emit_markers` debug gate; `elision_marker`/`elision_marker_unbounded` (#317)
- `crates/rskim/src/output/canonical.rs` — owns `BuildResult`, `TestResult` (with `context` safety net), `GitResult`, `LintResult`, `ShowCommitResult`
- `crates/rskim/src/runner.rs` — `CommandRunner` (stateless, no time limit), `CommandOutput`, `ChildGuard` (kill-on-drop), `is_spawn_error`; no internal timeout, no `RunnerError::Timeout`; `program_resolves` — consumed by the rewrite engine's Step 2b bail, not by any build-parser handler directly
- `crates/rskim/src/cmd/rewrite/indefinite.rs` — `is_indefinite_command`; guards daemon/streaming commands from being captured; consumed by `dispatch()` and the rewrite hook path
- `crates/rskim/src/cmd/lint/` — sibling module using the same three-tier pattern with `LintResult` instead of `BuildResult`; lint parsers use `run_tool<T>` (via `run_parsed_command_with_mode` in `execution.rs`) rather than `run_parsed_command`
- `crates/rskim/src/cmd/test/` — sibling module using the same three-tier pattern with `TestResult`; cargo.rs uses `run_parsed_command_with_exit` directly; nextest uses `is_nextest=true` explicitly threaded from `dispatch_cargo`
- `.devflow/features/hook-binary-pinning/KNOWLEDGE.md` — the hook and wrapper surfaces: `--via-npx` is explicit-surface only, the PreToolUse probe, the wrapper-surface `PATH` order and the `SKIM_DEPTH` start-count limit (exit 126), and the `| cat` pipeline exception
