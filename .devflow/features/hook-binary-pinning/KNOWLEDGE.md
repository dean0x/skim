---
feature: hook-binary-pinning
name: Agent Hook Install, Binary Pinning & Handshake (+ Permissions Seeding)
description: "Use when changing hook install, pinning, rewrite dispatch, force-raw, doctor, agent guidance files, guidance-only agents or safe_fs writes. Keywords: hook, PostToolUse, wrapper_flag_zone, guidance, display_path."
category: domain-knowledge
directories: [crates/rskim/src/cmd/hooks, crates/rskim/src/cmd/init, crates/rskim/src/cmd/doctor, crates/rskim/src/cmd/rewrite, crates/rskim/src/cmd/permissions, crates/rskim/src/cmd/session, crates/rskim/src/cmd/safe_fs.rs, crates/rskim/src/cmd/security.rs, crates/rskim/src/main.rs, crates/rskim/src/runner.rs]
created: 2026-07-04
updated: 2026-12-29
---

# Agent Hook Install, Binary Pinning & Handshake (+ Permissions Seeding)

## Three Interception Surfaces

Skim intercepts a shell command in three ways. They share the per-tool handlers, but not the front end. Only the first one changes a command. Name the surface before you state what a change does or what a test covers.

| | 1. Rewrite engine | 2. PATH wrappers | 3. After-run hook |
|---|---|---|---|
| Entry | `skim rewrite --hook` on `PreToolUse`, and the `skim rewrite` CLI | A link `<wrappers folder>/<tool>` to skim; `wrapper_tool_from_argv0()` in `main.rs` | The same script and argv as 1, with `hook_event_name` = `PostToolUse`; `run_post_hook` |
| Input | The command text, before the run | The tool's own argv, and the real fd 1 | The captured `tool_response`, after the run |
| Core call | `try_rewrite()` | `dispatch_for_wrapper()`; never `try_rewrite()` | `served_view()`; no spawn, no file read |
| Can | See the shape of a pipeline; leave a command as typed | See where fd 1 goes; run the real tool with inherited stdio | Replace `stdout` and add one `[skim]` line to `stderr` |
| Can not | See the real fd 1, a shell function or an alias | See the far end of a pipe; read a skim flag from argv | Run or change a command; write a file, except its analytics row; give a permission decision |
| Active for | Claude Code. In auto permission mode only commands whose output skim masks (`env`, `printenv`, `curl`) | Each shell with the wrappers folder first on `PATH`, also without a hook | Claude Code in auto permission mode only |
| Tests | `cli_rewrite.rs`, `cli_e2e_rewrite.rs`, `cli_user_rules.rs`, `cli_hook_decline_signal.rs`, `cli_npx_local_bin.rs` | `cli_wrapper_argv0.rs`, `cli_wrapper_flag_zone.rs`, `cli_wrapper_path_loop.rs` | `cli_e2e_post_hook.rs`, `cli_analytics_after_run.rs` |

Tests that drive surfaces 1 and 2: `cli_cross_surface_conformance.rs`, `cli_stdout_destination.rs` and `cli_rule_table.rs`. No test of surface 1 or 2 covers surface 3.

A typed `skim <tool>` (`dispatch_explicit`) is not an interception surface. A test that runs `skim grep …` covers the handler and the explicit dispatch only.

**What holds on which surface**
- Flag preservation, the corruption bail, the bare `| cat` exception and the PATH check are properties of the text change. They exist on surface 1 only.
- On surface 2 the flags arrive as argv, so there is no rewrite step that can lose them.
- Surfaces 1 and 2 both protect exact bytes on stdout, by different means. Surface 1 scans the text. Surface 2 reads fd 1 and the force-raw marker. See "The Stdout Destination Gate and Force-Raw Sidecar".
- Surface 3 shares `command_gates` and the rule table (`Purpose::AfterRun`) with surface 1.
- Surface 3 serves only the commands in `POST_COMPRESS_RULES`, and `cat` of exactly one declaration file.
- Surface 3 leaves these raw: a compound, a pipe, a redirect (also `2>&1`), a background run, an env prefix, and output that Claude Code moved to a file.
- Surface 3 can not serve a failed run: `PostToolUseFailure` has no slot for a replacement.
- The net-savings guard on surface 3 counts the `[skim]` line. A view that does not save more than that line is not served.

**When you change a rule or a gate**
- One rule row serves all surfaces, so `skip_if_flag_prefix` in `rules.rs` has two marker entries. `AFTER_RUN_ONLY` in the first slot keeps the row out of before-run rewrites.
- Flags after `BEFORE_RUN_ONLY_FLAGS` stop only the before-run rewrite. The wrappers and the after-run view ignore them. Put a flag that writes files there.
- The wrapper gates and the `require_flag` check use `arg_matches_flag`. The engine's `skip_if_flag_prefix` check is separate and also accepts `=` after a short flag.
- Both sides stop the flag search at `--`.
- Do not move the fd 1 gate above `wrapper_tool_from_argv0()`. `skim git log > out.txt` must save skim's view, because the user typed `skim`.

## Rules

- **KB-INV-14** The three interception surfaces have separate front ends. A guarantee or a test of one surface says nothing about another. State the surface in each claim, and test each surface where the behaviour can differ. See "Three Interception Surfaces".
- **KB-INV-15** `DetectionEnv::project_is_global` is the one test for "the project scope is the global scope" (the home folder, or a link to the global folder). It compares the settings file of both scopes after links, also before the file exists. If it is true for an agent, `project_install_is_global` (install.rs) decides about an install with `--project`: it stops for the whole run before the first write if the agent gets a hook, or if its project instruction file is a global one. So Copilot and Crush install in the home folder when the user names them. With the same test true, an uninstall with `--project` removes only the project instructions (not a link to a global file) and keeps the hook, and the dual-scope warning is off. The clean-up of KB-INV-13 still runs. `skim doctor` uses `project_install_is_global` too, and then gives the uninstall command as the remedy for a project file (`FileScope::ProjectOfGlobalSetup`). A new step that changes a hook in project scope must go after this test. Tests: `cli_init_home_folder.rs`.
- **KB-INV-1** `wrapper_flag_zone` in `main.rs` is empty: on the PATH-wrapper surface every argument belongs to the wrapped tool, and `SKIM_PASSTHROUGH=1` / `SKIM_DEBUG=1` are the only wrapper-surface controls. `--via-npx` is explicit-surface only: `dispatch_explicit` alone reads it, at one fixed position after the rewritten tool words, and the wrapper surface never does. `SKIM_DEPTH` is a counter that skim sets on every surface, not a control. Pinned by `test_wrapper_zone_is_empty`, `cli_wrapper_flag_zone.rs` and `test_wrapper_surface_never_reads_the_flag`.
- **KB-AP-1** Do not give `wrapper_flag_zone` a prefix rule (leading flags, or up to the first positional): a separate-token value of a tool flag also starts with `-` (`grep -e --passthrough f`), so deleting it makes the tool read its pattern from stdin and answer wrongly at exit 0.
- **KB-INV-2** The rewrite engine's PATH-resolvability check (`target_program_is_unresolvable`) runs only after a rule or a `cat`/`head`/`tail` handler has produced a rewrite; a command nothing rewrites returns `None` without touching the filesystem.
- **KB-AP-2** Do not call `runner::program_resolves` with text taken from a command line: it stats paths and its verdict cache has one entry per distinct string, so only rule heads and handler names are safe arguments.
- **KB-AP-3** Do not test the wrapper surface without a private `PATH` and a bounded run (`common::run_bounded`). On the wrapper surface every `PATH` folder whose `<tool>` is the running skim, ahead of the first other executable `<tool>`, moves to the end of `PATH`, and skim exits 126 when the first `<tool>` is still skim, when a wrapper of the same tool started it (`SKIM_WRAPPER_PARENT`), or when the chain passes the `SKIM_DEPTH` limit of 32; a copy that is not the running binary is caught only by the last two, so a test that skips the bound can still fork many processes. The depth limit bounds the chain length. The refused-chain latch in `runner.rs` (`chain_refusal`) bounds the number of starts: after a child exits 126 with the exact refusal line, the process makes no other start and `main` prints the line once and exits 126.
- **KB-INV-3** `scan_foreign_post_hooks` never counts skim's own entry (skipped under every event key), scans a directory named twice once, and reports a settings file it cannot read in `unreadable`; doctor prints the findings as notes only, never a drift or exit-code change, and only when the skim hook is installed.
- **KB-AP-4** Do not print another tool's hook command raw: init and doctor go through `ForeignPostHook::describe` (`sanitize_for_display`: 64-character cut, non-ASCII to `?`), or a settings file can write control bytes to the terminal.
- **KB-AP-5** Do not measure the after-run size gate in bytes (`len()`): `MAX_STDOUT_CHARS` is a character limit (`chars().count()`), pinned by `the_char_limit_counts_characters_not_bytes`; and do not turn analytics off in the post-hook E2E harness, or its empty-cache-dir check cannot see `analytics.db`.
- **KB-INV-4** Guidance path policy (`guidance_path.rs`): a global path must be absolute and a relative config-folder variable is refused by name (a stop, before init or uninstall writes anything); in project scope the file and its folders stay inside the project root, a `..` step is refused, and a link at the file name is followed only when it ends inside the root at a regular file. Any other refusal is one `Note:` line, exit code unchanged.
- **KB-INV-9** `project_hook_targets` in `hook_scope.rs` lists the project paths for hook setup, permission updates and cleanup. Each existing hook folder must resolve inside the project. If skim writes a file it owns, it replaces a link at that path. A user config must be a regular file or one link to a regular file inside the project. Hook edits and permission removals use the checked config path. This includes old Cursor settings, Copilot hook settings and the Copilot permission file. A refused path stops work on the project files that need that check. The old entry cleanup reports the refusal and continues with other scopes. Skim checks folders before it opens a file, not at the open.
- **KB-INV-5** One predicate, `block_status` in `guidance_block.rs`, decides whether a guidance block is current: the install gate (`is_guidance_current`), the writer, the remover and doctor all call it. Current means byte-equal to what this binary writes for that file; the version in the `<!-- skim-start vX.Y.Z -->` marker is compared as a whole string.
- **KB-INV-6** Every guidance file (agent file or guidance-only target) is written by `inject_into`, removed by `remove_from` and read by `read_instruction_text`; do not add a second writer, remover or reader.
- **KB-INV-7** Files skim does not own are read and written through `cmd/safe_fs.rs`: reads open with `O_NOFOLLOW` and `O_NONBLOCK`, check the open handle (regular file, size bound) and decode strict UTF-8; `write_atomic` uses a random exclusive temp name in the target folder, sets the mode on the open handle, syncs, then renames, and a new file is mode 0600. Settings writes use it with mode 0600. Config backups use a synced temp file and a rename. Pinned by the `write_atomic_*` and `read_regular_bounded_*` tests in `safe_fs.rs` and the backup tests in `helpers.rs`.
- **KB-AP-6** Do not print a guidance path raw: every guidance path that init, uninstall or doctor prints goes through `display_path` in `cmd/security.rs` (each `/` part filtered to printable ASCII and cut at the `sanitize_for_display` limit, so a long path keeps its file name), or a file name can write control bytes to the terminal.
- **KB-AP-7** Do not remove a guidance block that another set-up agent still reads (Codex and Crush share the project `AGENTS.md`; a project `CLAUDE.md` link to `AGENTS.md` is the same file). The check is on the resolved path and fails toward keeping; the hookless uninstall path obeys it too.
- **KB-AP-8** Do not add a guidance-only agent row (`targets.rs`) for a file the agent can read before its other instruction files (`AGENTS.md`, `global_rules.md`), unless the row lists the other names in `other_guides`. Do not create the agent's `root` folder: skim writes only for an installed agent.
- **KB-AP-9** Do not write or back up a config or guidance file with a fixed temp name, `fs::copy`, or a chmod after the write; use `safe_fs::write_atomic` or `backup_config_file`, so no earlier link or file at a known name is followed and no partial file is published.
- **KB-INV-8** The doctor Guidance section is notes only: it never changes the drift verdict or the exit code, it lists a file only when it holds a skim block or cannot be checked, and it covers agents with no hook (Codex) and the guidance-only agents.
- **KB-INV-10** A PATH winner at a different path is advisory only if its bytes, version and known commit match the running binary. If skim cannot prove the match, the winner is drift. One other winner is healthy: the npm script that starts the running binary, with the same version and commit (see "Global npm install"). This check is separate from the advisory hook path pin.
- **KB-INV-11** `discover` uses `safe_fs` for session transcript files. It checks the parent folder against the provider root, then checks the open file for its type and size. It reads only regular files within the byte limit. It counts files it skips. The Cursor database uses the read-only SQLite helper.
- **KB-INV-12** The user's own rules (`user_rules.rs`, `claude_rules.rs`, `path_rules.rs`): the PreToolUse hook checks the typed command, never the changed one. The match can be wider than the host's match, never narrower, and unread or unknown rules count as a match. A match gives no response; only a masking tool gets `format_decision`. `PATH_COMMANDS` is closed, and each new rule-table row needs a decision in `every_changed_command_has_a_path_decision`. Tests set `SKIM_TEST_MANAGED_DIR`, or the rules of the machine decide the result.
- **KB-INV-13** `old_entries.rs` removes old Codex, Cursor, Copilot, Crush and inactive Gemini hook entries for the named agent, or for all when no agent is named. It checks the current project and global scopes, even if it finds no agent. Init cleans old entries without a question. It removes old Codex and inactive Gemini hook scripts when no hook names them. Uninstall lists old hook files, removable scripts and their records, and recorded allow entries before it asks once. An empty answer cancels the run. Doctor uses the same hook file check in dry-run mode. It reports drift only for files that cleanup would change. Cleanup keeps user entries and files it cannot read. An uninstall whose cleanup is not complete runs its other steps, never says "Nothing to uninstall", and ends with exit code 1. A dry run gives the same code for the checks that only read; it cannot foresee a failed write or delete. Not complete (`Cleanup::incomplete`): a script that does not match its record without `--force`, a failed write or delete, a refused or unreadable file that can still hold an old entry, or a script that stays because skim could not read each hook file. A script that a user hook names, user entries, and a file that does not name the script are not failures. Init gives the note and keeps its exit code. An uninstall is also not complete if the wrappers, the seeded allow entries or the hook record stay, or if a settings file that can hold the hook entry cannot be read (then that agent keeps its hook). An old Gemini policy file that the user changed is not a failure. The script and its record are two steps with one line each, and the next run removes a record that stayed alone. For Crush, a hook entry with its own `command` stays. Uninstall also removes unused skim scripts. For Cursor and Copilot, init removes them only with `--project`, and only in the project: a hook of another project can start a global script, and skim cannot see that hook. A project script whose real path is a global script (home folder, link) also stays. The script stays for a day after a hook file of that agent changed (`hooks_changed_recently`): a session that was open when the entry went can still start it. At init, a script that stays gets no note, and `--force` does not apply to it. A script whose "Generated by" line names another agent never goes, because a hooks folder can be a link. The scripts of Crush go only at uninstall: Crush reads more configuration files than skim checks. Copilot cleanup removes only recorded allow entries and keeps the record if the config update fails. It checks the active folder and the default folders (`retired_folders`). Codex cleanup at a global init or uninstall removes `rules/skim.rules` from a folder that Codex does not use now (`unused_folders`), only if the file matches its record. A global uninstall does the same for the old Gemini policy file, and removes the skim guide block of Codex, Copilot, Gemini, Kiro and Cline from the default folder when a variable moved the agent. A block in a file that an agent reads now stays. Init leaves those guide blocks alone. Gemini policy cleanup removes only a file whose hash matches its record.

## Overview

`skim init` installs the before-run and after-run hooks for Claude Code. It also installs the Gemini CLI `BeforeTool` hook for the exact-byte marker. See [the hook table](../../../crates/rskim/src/cmd/hooks/mod.rs) for the config files and events.

A hook script pins the absolute path and short commit ID of the binary that wrote it. This lets it select the correct clone even when two clones have the same version. `skim doctor` checks the script against its separate SHA-256 record.

If the pinned binary cannot start, the script tries `skim` on `PATH`. If neither can start, the script exits quietly and the command can run. This does not cover a missing script or a binary that stops after it starts.

Beside the hook, `skim init` writes a guidance block (a marked section of an instruction file) for each agent, and a guidance-only file for the agents that have no hook skim can install (Kiro, Roo Code, Cline, Augment, Windsurf, Devin CLI, Grok Build). See "Agent Guidance Files" below.

**Hook answers.** The before-run hook answers only a Claude Code Bash call that passes `is_own_call`. It checks the call after it sets the wrapper and session data. `run_before_hook` returns success with no answer on a panic or error.

**Post-run surface (Claude Code only).** The same script and argv serve `PostToolUse`. `route_stdin` sends that event to `run_post_hook`. Claude Code `PostToolUseFailure` and `Stop` give no answer. The post path starts no process, opens no file and writes no log or marker. The one exception: after a view is sent, `record_after_run` (`analytics/after_run.rs`) writes one `after-run` row to an analytics database that exists. It never creates a file for a write that fails, waits at most 50 ms for a lock, and prints nothing. The post path replaces `tool_response.stdout` for a supported, successful Bash call in auto mode. A view goes out only if the parser proved it (`raw_unless_view_is_proven`, `build-parsers` KB-INV-10); a line that the parser does not know stays in the view, or the call gets no view. The stderr of the call stays as it is, with the marker after it. It gives no permission decision. If the installed `PostToolUse` entry is absent, init adds it and doctor prints a note.

**After-run size gate.** `output/mod.rs` owns `MAX_STDOUT_CHARS` (29,000) and `within_output_limit`. `post_hook.rs` passes `stdout.chars().count()` to that predicate. It accepts only counts strictly below the limit. The unit is Unicode scalar values, not bytes. Multi-byte text below the character limit can still compress above the byte limit. `the_char_limit_counts_characters_not_bytes` and the boundary test beside it pin this.

**Other tools' PostToolUse hooks.** Claude Code gives the model one `PostToolUse` result per Bash call, so another hook that can select Bash may cancel skim's view. `scan_foreign_post_hooks` in `init/state.rs` finds such hooks and returns `ForeignPostHooks { found, unreadable }`; `detect_state` stores it as `existing_post_hooks`, and `HookFacts.foreign_post_hooks` carries it to doctor. The scan reads, for the install scope and then the other scope, the agent's settings file and `settings.local.json`. A directory that both scopes resolve to is scanned once (the scan keys on the canonical file path). Skim's own entry is skipped under every event key by `protocol.is_skim_entry`. A file that exists but cannot be read as JSON goes to `unreadable`, so an empty `found` never reads as "checked and clean". Plugin hooks come from a plugin's own hooks file and are NOT scanned. An agent without a `PostToolUse` event key gets an empty result. Matcher test: an absent, empty or `*` matcher selects Bash; any other matcher is an unanchored regex, and an invalid regex counts as a match.

**Where the findings print.** `skim init` prints one warning with each hook's command and file when `found` is not empty (it does not print `unreadable`). `skim doctor` prints `foreign_post_hook_notes` as indented `note:` lines under the agent's hook line, and only when the skim hook is installed. These notes never set the drift verdict or the exit code, as with the missing-entry note and the binary-pin mismatch. Both commands print another tool's command text through `ForeignPostHook::describe`, which calls `sanitize_for_display` (cut at 64 characters; each non-printable or non-ASCII character becomes `?`), so control bytes in a settings file cannot reach the terminal.

## Business Context

**The wrong-clone hazard in practice**: parallel skim clones at the same version. Without the binary pin + SHA check, the hook would exec the wrong binary silently. `skim doctor` uses the manifest sidecar — not the hook text — to derive tamper verdicts.

**Standing decisions that shape this area, in words.** The hook install pins the installing binary's absolute path and build commit. The binary-path pin is advisory: doctor reports a mismatch, and it never blocks install or sets exit 1. Provenance drift is logged and diagnosed on demand, never injected into the agent's hook response. Hook responses never self-approve a rewritten call. In Claude auto permission mode the Pre hook rewrites only commands whose output skim must mask; compression for other commands happens after the run through the PostToolUse hook, never by rewriting the command. A rewrite is not the same command to a host permission matcher (it forms a parallel command namespace), so the force-raw signal uses a sidecar file and not an env-var prefix. An integrity check must not return an empty finding set when it fails to run. Guidance text never promises output correctness. It states the default single-input character bound and names `SKIM_PASSTHROUGH=1` as the raw file or stdin remedy. The `proxy` subcommand is compiled out of default builds, which never link async, TLS or HTTP code. Tests that shell out to init, uninstall, doctor or the hook must sandbox `$HOME` and every agent config-dir override.

**Constraints**: Hard zero-stderr invariant in hook mode (#361 Bug 3). Hooks must never fail. Script must be shell-safe for paths with spaces and single quotes. Reinstall idempotence. Install asks no questions. Only `--permissions` with a terminal on stdin can add allow entries.

## Core Business Rules

### `WRAPPER_TARGETS` — Derived, Not Hand-Maintained

```rust
// crates/rskim/src/cmd/registry.rs
static WRAPPER_TARGETS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    KNOWN_SUBCOMMANDS
        .iter()
        .copied()
        .filter(|&s| !is_meta_subcommand(s))
        .collect()
});
```

`WRAPPER_TARGETS` is computed from `KNOWN_SUBCOMMANDS` minus `META_SUBCOMMANDS` at first use — no separate hand-maintained list. This prevents silent drift: when the list was hand-maintained, `golangci` was included but the real binary is `golangci-lint`. The only routing key is `golangci-lint`; the bare `golangci` alias is absent from `dispatch_inner`. Four tests guard the derivation: `test_wrapper_targets_contains_no_meta_subcommands`, `test_wrapper_targets_count_equals_known_minus_meta`, `test_meta_subcommands_are_sorted`, and `test_known_subcommands_are_sorted` (binary-search invariant on both lists).

### `dispatch_for_wrapper()` — Canonical Wrapper Entry Point

**Critical Invariant 4 (reintroducing this is a known bug):** `dispatch_for_wrapper()` must be the wrapper-surface entry point; `dispatch_inner()` must never be called directly on the wrapper surface. The D3/D4/D5 gates live **inside** `dispatch_inner` behind `if surface == Surface::Wrapper { … }`, making them structural rather than social: any future call site that writes `dispatch_inner(Surface::Wrapper, …)` directly still runs all three gates.

`dispatch_for_wrapper` is a **one-line tag** — stamps the surface as `Surface::Wrapper` and delegates to `dispatch_inner`. The gates, in order inside `dispatch_inner`:
- **D3** uses `args_before_separator`. It passes `--help`, `-h`, `--version` and `-V` before `--` to the real tool. For `env` or `printenv`, only help in the first argument can take this path. `-h` means `host` for `psql` and `mysql`, so that flag also passes through.
- **D4** (via `arg_matches_flag` + `skip_flags_for_tool`): Tool-owned skip flags — e.g., `rg --json` enables rg's own JSON output. The flags come from the rewrite rules of the tool. `grep` and `rg` have no rule, so their flags are in `SKIP_FLAGS_WITHOUT_RULE` (`cmd/rewrite/mod.rs`). `redaction_is_mandatory(subcommand)` blocks this gate for `env`/`printenv` so credential redaction always runs.
- **D5** (interactive-tool gate, via `interactive_tool_for` + `require_flags_for_tool`): If `interactive_tool_for(subcommand)` returns true and no required flags are present, exec via `run_inherited_passthrough` with inherited stdio so TTY line-editing works. `interactive_tool_for` asks "would this tool open a readline session?"; `require_flags_for_tool` asks "does the rewrite rule need this flag?". D4 and D5 use `arg_matches_flag` so `psql --command=…` is accepted on both surfaces. `mysql`, `sqlite3` and `nslookup` have no rule, so each run of their wrapper keeps the terminal. `require_flags_for_tool` reads the same `rules::all_rules()` table as `skip_flags_for_tool` — adding a required flag in rules.rs propagates to both D4 and D5 automatically.

### `wrapper_flag_zone` — Empty by Design

`main()` reads skim's own `--debug` and `--passthrough` flags only from a **zone** of the argv. Two zone functions exist, one per surface. `skim_flag_zone` (skim-typed lines) is the args before the first positional when that positional is a subcommand token, and the whole pre-`--` argv otherwise. `wrapper_flag_zone` (PATH-wrapper surface) returns the empty slice: under a `<wrappers-dir>/<tool>` link `argv[0]` is the tool, so skim reads no flag of its own from the line.

No prefix rule is safe, because skim cannot tell its own flag from a token the tool owns. After a positional the zone would widen to the whole line (`docker run img cmd --passthrough` would flip skim to passthrough and `strip_skim_flags` would delete the token from docker's argv). Inside a leading run of flags, `grep -e --passthrough f` would lose the pattern of `-e`. The effect of the empty zone: `--passthrough` / `--debug` typed as a wrapped-tool argument are no longer skim controls; use the env vars.

`crates/rskim/tests/cli_wrapper_flag_zone.rs` proves `main()` takes the wrapper branch by running the built binary through a real link named for the tool, with a recording stub of the same name and a private `PATH` (wrappers dir, then stub dir). It asserts the stub sees the argv unchanged and skim prints no startup line. Every run is bounded (20 s) and kills the child's whole process group on expiry; every link sits inside the one directory `SKIM_WRAPPERS_DIR` names. `cli_wrapper_path_loop.rs` covers links and copies outside that directory, with the same private `PATH` and bound (see `KB-AP-3`).

### `dispatch_explicit()` — Canonical Explicit-Surface Entry Point

`dispatch_explicit(subcommand, args, analytics)` is the public entry point for `main.rs`'s `Invocation::Subcommand` arm (the `skim <tool>` path). It tags the call as `Surface::Explicit` and delegates to `dispatch_inner`. No D3/D4/D5 gates are applied on the explicit surface — those are wrapper-surface concerns.

### `Surface` Enum and `dispatch_inner`

The `Surface` enum (`Explicit` | `Wrapper`) is compile-time enforced: `dispatch_inner(surface, …)` is a private function that requires it. This makes it impossible to call the shared core without explicitly declaring which surface the call is on. `passthrough_strips_json(subcommand)` is the single predicate that determines whether a bare `--json` token survives `strip_skim_flags` for a given tool (true for `git` only).

### `command_needs_exact_bytes` — Single Extension Point for Byte-Exact Destinations

**Critical Invariant 3:** `command_needs_exact_bytes` in `cmd/rewrite/compound.rs` is the **single extension point** for byte-exact destination shapes. `BYTE_EXACT_PIPE_CONSUMERS` is a **denylist by deliberate choice** (not an allowlist).

**Why a denylist:** pipes are ambiguous at the fd level — skim cannot tell `| cat` (compress is correct) from `| tee out.txt` (compress is data loss). The denylist names the specific consumers that require exact bytes. Unknown consumers default to compression (the tool's core value).

Three predicates, in evaluation order:
- **`is_capture_shape`**: command substitution `$(…)`, backticks, process substitution `<(…)` / `>(…)` → exact bytes required (also signals "tokenisation untrusted here")
- **`stdout_redirected_to_file`**: any stdout redirect (`>`, `>>`, `1>`, `&>`) → exact bytes required
- **`pipe_consumer_needs_exact_bytes`**: downstream stage is in `BYTE_EXACT_PIPE_CONSUMERS`; also returns `true` for Bail splits that contain `|` (untrusted token stream + pipe → conservative)

**`BYTE_EXACT_PIPE_CONSUMERS` has three categories, not two.** (1) PERSIST the stream verbatim to a destination of their own — `tee`, `dd`, `sponge`, `split`, `csplit`, `nc`, `socat`. (2) ARCHIVE/RE-ENCODE it — `gzip`, `bzip2`, `xz`, `zstd`, `base64`, `tar`, `openssl`, `base32`, `basenc`, `uuencode`, `lz4`, `lzma`, `lzop`, `compress`, `pigz`, `pbzip2`, `brotli`, `7z`, `zip`, plus the digests `cksum`, `md5sum`, `sha1sum`, `sha256sum`, `sha512sum`, `shasum`, `b2sum`, `crc32`. (3) **MEASURE, COMPARE, OR RENDER the exact bytes** — "the reader's question is about the bytes themselves, so a substituted stream answers a different question than the one asked": `wc`, `cmp`, `diff`, `od`, `xxd`, `hexdump`, `sum`, `md5`. `md5` is listed separately from the pre-existing `md5sum` because it is the BSD/macOS spelling — the only one macOS ships.

Every category-3 entry has a measured defect behind it (producer `git log -n 40`, raw 115052 B / 2192 lines → skim 4119 B / 40 lines, exit 0, zero stderr, no marker): `wc -l` reported `40` instead of `2192`, `wc -c` reported `4118` instead of `115052`, `wc -w` reported `603` instead of `15893`; `cmp` and `diff` **exit 1 → exit 0** on genuinely-different inputs — a silent false "identical"; `sum` reported `14618 5` instead of `59617 113`; `xxd` at offset 0 read skim's `"0fb1"` instead of git's `"commit "`.

**`nl` is deliberately EXCLUDED — the discriminator is falsifiability, not "reads bytes".** `nl` prints its line number beside the content it counted, so a reader handed a substituted stream can see the numbering doesn't match what it claims to number — the claim is falsifiable, which puts `nl` with `cat -n`/`head`/`grep -n` as a renderer. `wc` emits only the number with no accompanying view, so a wrong count is unfalsifiable. Pinned by `test_needs_exact_bytes_nl_renders_and_still_compresses`; a future reader "completing the set" by adding `nl` is the regression this pin exists to stop.

**STRUCTURAL LIMIT, now documented on the constant's own rustdoc:** membership is keyed on the consumer's command head name alone (`segment_head`), so a flag-discriminated consumer is unrepresentable. `head -c 100` measures exact bytes and `cat -n` renders them, but neither can be listed without also denying bare `| head` and `| cat` — the two pipelines skim exists to compress. Those shapes stay compressed knowingly; closing them needs a per-flag key, not a new name in this list.

**Surface reach — the denylist arms only the PATH-wrapper surface, and this is the most consequential fact about it.** `force_raw_requested` is consulted **only** inside the `wrapper_tool_from_argv0()` branch in `main.rs`, whose own comment states the `Subcommand` and `FileOperation` branches are intentionally NOT guarded. So `BYTE_EXACT_PIPE_CONSUMERS` — and every predicate in `command_needs_exact_bytes` — has no effect on the hook surface (which already refuses every pipeline via `is_bare_cat_pipeline`'s literal 2-segment destructuring) and no effect on the explicit surface (`skim git log -n 40 | wc -l` still returns `40` by design — typing `skim` yourself is the opt-in to the compressed view). The category-3 defects above are latent on a machine without `~/.skim/bin` and go live on `skim init --wrappers`; `wc` and `diff` are both in `wrapper_targets()`.

### The `| cat` Pipeline Exception

`is_bare_cat_pipeline(segments)` returns `true` for **exactly one pipeline shape**: two segments joined by a single `|`, the source carrying no redirects, the consumer being the single token `cat` with no arguments and no trailing operator. `try_rewrite_compound` bails on pipes when `has_pipe_operator && !is_bare_cat_pipeline` — the bare-`cat` exception passes through.

The safety gate is `command_needs_exact_bytes(&rejoin_segments(segments))`: if the rejoined text triggers `stdout_redirected_to_file` (`| cat > f`), `pipe_consumer_needs_exact_bytes` (`| cat | tee f`), or `is_capture_shape`, `is_bare_cat_pipeline` returns false and the pipeline still refuses. This is what keeps `| cat > f`, `| cat | tee f`, and `| cat -n` (no longer bare `cat`) out of scope.

The hook's `set_force_raw` verdict for `<source> | cat` is `false` by design — the explicit-subcommand path the rewrite emits compresses into the FIFO intentionally, and that is skim's entire purpose. An agent defeating a pager is the consumer, not a byte-persisting stage.

Remaining pipe-refusal shapes: `| tee f`, `| cat > f`, `| cat -n`, `| cat file`, three stages, mixed `&&`/`|`, any redirect on the source. Measured: `&&` and `;` compounds ARE rewritten segment by segment; pipes/redirects/`$(…)`/backticks/heredocs/`<(…)` refuse (`rewrite_would_corrupt` or the pipe guard).

### The Stdout Destination Gate and Force-Raw Sidecar

Two independent surfaces detect that skim's output will reach a file and must serve raw bytes:

**Rewrite surface (static text scan):** `stdout_redirected_to_file` in `cmd/rewrite/compound.rs` scans the command text before exec. When `command_needs_exact_bytes` detects a file-destination shape, `set_force_raw` writes a per-tool sidecar marker to `{SKIM_CACHE_DIR}/sessions/{ppid}.{tool}.raw`.

**Wrapper surface (runtime):** `stdout_should_serve_raw()` in `main.rs` uses a real `isatty(1)` test (not `is_char_device()` — using the file-type bit as an isatty proxy misclassifies `/dev/null`, `/dev/zero`, and `/dev/random` as terminals). `force_raw_requested(tool)` additionally reads the sidecar written by the rewrite surface.

**Key: partial knowledge → wildcard.** When the rewrite engine cannot identify the pipe-source tool (exec-prefix launchers like `timeout 60 git log`, unrepresentable shapes, head-count overflow), it writes the wildcard marker `{ppid}.raw` which matches every tool. A sidecar was chosen over an env-var prefix because an env prefix shifts the command into a namespace host permission matchers no longer match, and it is not semantics-preserving for compound shapes.

**Sidecar key is `{ppid}.{tool}.raw`.** PPID alone is not a command identity: every command an agent runs shares that PID, so a PPID-only key made one command's verdict decide unrelated concurrent, background, and nested-sub-agent wrapper invocations. The tool component comes from `command_heads`; a shape that defeats head extraction falls back to the wildcard `{ppid}.raw`.

**Exits before `set_force_raw`.** The hook leaves the marker as it is in passthrough mode, for awareness-only agents, or if it cannot read the command. The after-run route and Claude Code `PostToolUseFailure` and `Stop` events also leave it as it is.

A marker left by a previously processed command (that the hook fired for) lives until the next successfully processed command calls `set_force_raw` (which clears as well as sets), or until the 300 s reap (`FORCE_RAW_MAX_AGE`). **A stale or missing marker can cost bytes, not merely compression.** Measured: 304 bytes served instead of 6803 into `| tee f` after a same-tool `git status` clear (#514), and the same loss occurs when no hook fires at all. The append-only/monotone-OR redesign is an open owner decision (see #514 comment).

**Sidecar reaping:** markers are reaped on a 300 s clock (`FORCE_RAW_MAX_AGE`). Previously `sessions/` was unbounded because cleanup only ran from `write_session_id`, which never fires when no session id is supplied.

The 5 s watchdog (`HOOK_TIMEOUT_SECS`) can stop the process before the write.

**Keep `set_force_raw` before `is_own_call`.** The Gemini hook can supply the marker without an answer. The call also clears a marker from an earlier command.

**fd 1 wins where it can see.** The wrapper compresses only when fd 1 is a terminal or a FIFO. Each other sink (a file, `/dev/null`, a socket) gets raw bytes. The text scan fills one gap only: the far end of a pipe.

**The text scan follows fd state from left to right.** `cmd 2>f >&2` sends stdout to a file, so `stdout_redirected_to_file` tracks fd 2 and does not only look for `>`.

### `cat`, `head` and `tail` Rewrites (`handlers.rs`)

- `cat` of a code file stays as typed, also beside other files. A reader who runs `cat` on code wants its exact bytes.
- Any `cat` option keeps the command as typed before the run. The after-run hook uses the same check and keeps its output.
  This includes `-s`, `-sn` and `--squeeze-blank`. The PATH wrapper list does not include `cat`.
- `cat` of declaration files only (`.d.ts`, `.d.mts`, `.d.cts`, `.pyi`) becomes `--mode=structure`.
- `cat` of Markdown, JSON, YAML or TOML files only becomes `--mode=pseudo`, which does not change those bodies.
- `head -N` and `tail -N` become `--mode=full --max-lines N` and `--mode=full --last-lines N`. A line slice must have the exact bytes, so do not use another mode.
- `head` and `tail` without a count use 10, the POSIX default. Always emit the bound.
- A signed count is never rewritten. `tail -n +5` means "from line 5", the opposite of a last-lines bound.

### Wrapper Links (`init/wrappers.rs`)

- Install writes only in the wrappers folder. It skips a file that is not a link, with a warning.
- Install replaces each link at a tool name that does not point to this skim binary, also a link that skim did not make.
- Uninstall removes a link only if the file stem of its target is `skim` or `rskim`. It keeps all other files and links.
- `SKIM_WRAPPERS_DIR` replaces `~/.skim/bin` for install, uninstall, doctor and the PATH strip at start. An empty value counts as unset.

### Agent Config Folders

`DetectionEnv` (`session/types.rs`) resolves setup folders, hooks, permissions, detection and guides. Each variable affects only its agent. Project scope uses the current folder.

| Agent | Global setup folder | Override |
|---|---|---|
| Claude Code | `~/.claude` | `CLAUDE_CONFIG_DIR` |
| Codex | `~/.codex` | `CODEX_HOME` |
| Copilot | `~/.copilot` | `COPILOT_HOME` |
| Gemini | `~/.gemini` | `$GEMINI_CLI_HOME/.gemini` |
| Crush | `~/.config/crush` | `CRUSH_GLOBAL_CONFIG`, then `$XDG_CONFIG_HOME/crush` |
| Cursor | `~/.cursor` | None for setup; `CURSOR_CONFIG_DIR` is for its CLI config |

- Empty values count as unset. Skim refuses relative values and names the variable.
- Auto-detect checks folders only. A named agent can also use a program on `PATH` without a start.
- Crush can have only a data folder. Cursor can have only a desktop or CLI data folder. Those markers do not move the guide.
- `~/.cursor` alone shows Cursor only if it holds a file other than `rules/skim.mdc` (`holds_other_files`), because other programs make an empty one. `--agent cursor` needs only the folder. Without Cursor, `skim init --uninstall` still removes the rule of an earlier skim (`guide_of_absent_agent`), and doctor names that command.
- Session-source variables such as `SKIM_GEMINI_DIR` name transcript folders, not setup folders.

### Test Sandbox: Environment and Current Folder

A test of `skim init`, `skim init --uninstall`, `skim doctor` or `skim rewrite --hook` can change the real home folder. Build each such command with `common::skim_sandboxed`, or `skim_sandboxed_with_bin` for another binary. Do not write the environment by hand.

- The sandbox has two parts, and the environment is only one. `skim init` and `--uninstall` also walk up from the current folder to a git root and remove an old search block from its hooks.
- No variable stops that walk, so the sandbox sets the current folder to the temporary home. Without it, a test edits the git hooks of this checkout.
- A `--project` test must set its own current folder, because the project files go there.
- `tests/common/mod.rs` has the lists: `SANDBOX_REDIRECTED_VARS`, `SANDBOX_PINNED_VARS`, `SANDBOX_REMOVED_VARS` and `SANDBOX_INHERITED_VARS`.
- If the binary reads a new environment variable, add it to one of the lists. `test_sandbox_env_block_classifies_every_env_var_the_binary_reads` fails until you do.
- `SKIM_TEST_MANAGED_DIR` replaces the managed settings folders of Claude Code. Only debug builds read it.
- `SKIM_DEPTH` and `SKIM_WRAPPER_PARENT` (`<tool>:<pid>`) are set by skim. The sandbox removes both, because a host value can refuse a start.

### `SKIM_CACHE_DIR` Requirement for Rewrite Hook Tests

**Critical Invariant 2:** Any test invoking `skim rewrite --hook` must override `SKIM_CACHE_DIR`. The D5 force-raw sidecar is keyed `{ppid}.{tool}.raw`. Under a shared nextest runner, the PPID is the same across tests in the same binary — a marker written by one test is readable by a different test and silently flips the wrapper to raw passthrough.

This caused four argv0-surface tests to fail while their hook-surface twins passed. The failure was not reproducible under `cargo test` (which forks per-test) but always reproducible under nextest. `cli_cross_surface_conformance.rs` sets `SKIM_CACHE_DIR` to a per-test temp dir.

`skim_sandboxed` and `skim_sandboxed_with_bin` set it. `SKIM_CACHE_DIR` alone is not enough for a test of init, uninstall or doctor. See "Test Sandbox: Environment and Current Folder".

### `resolve_skim_binary()` — Single Source of Truth for Binary Path

`resolve_skim_binary()` in `init/helpers.rs` calls `current_exe()` then `canonicalize()`. Use this helper for the canonical path:
1. `detect_state` stores the path in `DetectedState.skim_binary`. The script writer uses that path.
2. `maybe_install_wrappers` uses the path as the wrapper link target.

**Global npm install (`init/npm_launcher.rs`).** `npm install -g rskim` gives `<prefix>/lib/node_modules/rskim/bin/skim`, a Node script. `skim init` (not `--project`) replaces it with a hard link to the native program of the platform package `@rskim/cli-*`. Then one file has two paths.
- `resolve_skim_binary()` returns the path in the platform package for both (`platform_binary`). It accepts the platform file that the script takes if it is the same file (device and inode), or if the `package.json` of its platform package has the version of the running program. The second case is a `cp -R` of the npm folder, which makes two files. An npm update writes the script again, and a hook can run with no Node on its `PATH`. So the pin must name the platform path. It names `rskim/bin/skim` only if both checks fail.
- `find_launcher` holds each check: the layout `<prefix>/lib/node_modules` with a link at `<prefix>/bin/skim`, the package name and version, and the first line of the Node script. If one fails, init changes nothing and prints nothing. A failed write is a note, never an error.
- `replace` removes the temporary file `.skim-<pid>` before the link and after the rename. A rename between two links to one file does nothing, so two runs at one time would leave the file.
- No start of the program is necessary for the check: the running program is the file that the link names.
- npm 12 does not run install scripts by default. So this is not a job for `postinstall.js`.
- `skim init --uninstall` leaves the native program. `npm uninstall -g rskim` removes it.
- Doctor marks a PATH winner with the same device and inode as `[running]`.
- A PATH winner that is the Node script is healthy if `script_starts` holds and `--version` through the script gives the version and commit of the running program. `script_starts` needs the first line of the Node script, and the file that the script starts (the platform file, else the `native/` download) must be the running file. The line shows `[starts the running binary through Node]`. Another version, another install or a missing program stays drift. This is the state after an npm update, and of an install that the user cannot write.
- `tests/cli_init_npm.rs` builds the folder by hand. Its doctor tests use a fake `node`. `scripts/ci/test-npm-install.mjs` uses npm and the real Node, and runs only in CI (jobs `npm Install` and the release builds). `skim init` refuses on Windows, and the script checks that.

On macOS, `/tmp → /private/tmp`. On Homebrew installs, the binary sits behind a cellar symlink. CI always passes (no symlinks in the test binary path) — the failure is machine-dependent.

### The Hook Script and Its PATH Fallback

`generate_hook_script()` starts the pinned binary with `exec`. If that binary cannot start, the script looks for `--hook` in the output of `skim rewrite --help`, and only then starts the `skim` on `PATH`. In all other cases it exits 0 with no output.

- A `skim` without `rewrite --hook` (1.0.0 and older) ends with a usage error. Claude Code reads exit code 2 as "block the command", so the script must never pass it on.
- Use the help for this check, not a hook call with an empty input: a hook call can write to `hook.log`. Each release with the hook (2.0.0 and later) names `--hook` in that help. Keep the text there.
- The check gets `/dev/null` as its input, so the input of the real call stays unread. It runs only on the fallback path.
- Keep `exec` for the real call: the exact-byte marker reads the parent process.
- A change of the script text needs no new field. Init compares the version and the commit, not the text, so each release writes the script and its record again. A build of the same version and commit, or a dev-pinned hook of the same version, needs `skim init --force`.

### Currency Predicates and Fast Path

**`hook_is_current()`**: version matches && pinned format && commit matches. Does NOT check path — that is `pin_is_current()`'s job.

**`pin_is_current()`** compares `hook_binary_pin` with `resolve_skim_binary()`. The hook path mismatch is advisory. It does not gate install or set exit 1. Doctor's PATH winner has a separate check.

**KB-INV-10 — PATH winner proof.** The PATH scan compares the file sizes and then SHA-256 digests with a fixed-size buffer. The report also requires exact version and commit matches. If the running path is unknown, the compiled commit is `unknown`, or the candidate cannot supply proof, doctor reports drift. A verified copy prints `[⚠ same bytes as the running binary]`. It does not change exit 0 by itself.

**Fast-path** (every condition must hold; `run_install_single`):
```
state.hook_installed && state.matches_request(dev_requested)   // hook_is_current() plus the install mode
&& state.missing_hook_events.is_empty()
&& guidance_current                                             // is_guidance_current: block_status, KB-INV-5
&& !permissions_blocked && !flags.force && integrity_verified
```
`is_guidance_current` returns true for `--no-guidance` and for an agent with no file in the scope, and false when the path policy refuses the file (so the writer runs and prints the note). The fast path returns the agent result. Wrapper install runs once after the agents, even when every agent is current. A relative global guidance path is refused at the top of `run_install_single`, before `detect_state` and before any hook write.

### Dev-Pinned Installs (`skim init --dev`)

A rebuild at a new commit makes the commit pin stale at once. `--dev` waives the commit check for that case, and nothing else.

- The version check, the pinned format and `pin_is_current()` stay in force.
- The script keeps its real `SKIM_HOOK_COMMIT`. It gets one more line, `export SKIM_HOOK_DEV=1` (`HOOK_DEV_MARKER`). Do not put a placeholder in the commit field: the age of the install would be lost.
- `honour_dev_declaration` is the only gate for the marker. It requires `ScriptIntegrity::Verified`. "Not tampered" is not enough: a script without a manifest does not get the waiver.
- Dev mode is a property of the command, not a stored state. A plain `skim init` changes the hook back and prints `dev-pinned -> pinned`. Do not add an `--undev` flag.
- `--dev --force` writes the pin again. Without `--force`, a current dev install takes the fast path.
- In auto-detect mode, `--dev` applies only to agents for which init writes a hook. An older strict hook can still report a commit mismatch.
- Do not put `mode_matches` into `hook_is_current`. Doctor calls `hook_is_current` and has no request to match, so each dev install would show as stale.

### Doctor Verdict

- Exit 1: a version or commit mismatch, an unpinned hook, a tampered or unreadable script, a wrapper link to another skim binary, a binary behind HEAD, or a PATH winner without proof (KB-INV-10). Old hook entries also cause exit 1.
- Notes only, exit code unchanged: a hook path mismatch, a missing manifest, a missing `PostToolUse` entry, foreign hooks, guidance, and old search hooks or index data of skim 2.x.
- Doctor reports hook state for each agent. For old hook entries, it gives one line per agent with the paths and the `skim init --agent` command. A retired script without an entry does not cause drift. Doctor skips old hook settings files that it cannot read or parse.
- Doctor has no `--dev` flag. It reads what the installed hooks declare.
- One dev-pinned hook changes the behind-HEAD count from drift to a note for the whole run. The count still prints.
- Each line that a valid dev declaration can reach holds the text `dev-pinned`, also the lines that exit 1 (version mismatch, unpinned). Keep it there: `skim doctor | grep dev-pinned` is a CI check.
- That check answers "is this machine on a dev pin", not "is this machine healthy". The exit code answers the second question.
- A dev-pinned hook shows `⚠`, never `✓`. When no hook is dev-pinned, keep each line and the exit code as they are.

### ScriptIntegrity: Manifest, Not Script Text

`ScriptIntegrity` four-state enum: `Verified`, `NoManifest`, `Tampered`, `Unreadable`. Doctor derives verdict from the `.sha256` manifest — not from the hook bytes (the hook bytes are exactly what a tamper modifies).

`hook_status_line()` control flow by integrity state:
- `Tampered` → drift (`✗`), early-returns (suppresses drift at hook-exec time for ClaudeCode)
  A damaged record is also `Tampered`, never `NoManifest`. This includes a link to an absent file. For each of them, `init` writes the script and the record again, and uninstall needs `--force`.
- `Unreadable` → drift (`✗`), early-returns (does NOT suppress drift detection — maps to `false` in `check_hook_integrity`, so drift still runs)
- `NoManifest` → advisory note appended, **falls through** to pin/currency checks (pre-manifest hooks still report stale)
- `Verified` → falls through to pin/currency checks

Terminal `"binary pin mismatch"` case is logically reachable only when version AND commit both match but `!pin_is_current`. There is no `"stale"` fallback — the control flow reaches either "binary pin mismatch" or a currency check, never an unnamed fallback.

### The Stdout Destination Matrix

`crates/rskim/tests/cli_stdout_destination.rs` pins 9 stdout destinations on 2 surfaces, 18 cells: the wrapper surface, and `skim rewrite` with a run of its result. The after-run hook is not in the matrix. The one remaining structural divergence: the socket cell (explicit-subcommand path is not `fstat`-gated — a parent installs that fd; no syntax exists for a text scan to see it).

### Cross-Surface Conformance Testing

`crates/rskim/tests/cli_cross_surface_conformance.rs` drives a (tool × arg set) matrix through **both** rewrite→execute and argv0 wrapper, asserting stdout bytes, exit code, and stderr class. Each legitimate divergence is pinned inline with its reason. `cli_wrapper_argv0.rs` includes D5 tests with fake `psql`/`mysql` on PATH, exercising `require_flags_for_tool` via env controls.

The older `cli_both_surfaces_paired.rs` compared stdout only and its "hook surface" was `skim <tool>` (the subcommand path), not `skim rewrite`. The conformance harness runs the `skim rewrite '<cmd>'` CLI, executes its result, and runs the argv0 wrapper. It does not send hook JSON: `cli_e2e_rewrite.rs` and `cli_rule_table.rs` cover `skim rewrite --hook`. **Testing one surface does not verify the other** — they share per-tool handlers but have completely different dispatch front-ends.

### Proxy Feature Gate

The `proxy` subcommand is compiled out of default builds (default builds never link async, TLS or HTTP code). Enforced at three coordinated places: registry pair-gate (both `KNOWN_SUBCOMMANDS` and `META_SUBCOMMANDS` under the same `#[cfg(feature = "proxy")]`), the routing guard in `main.rs`, and optional Cargo deps. `test_proxy_registry_entries_gated_as_a_pair` asserts the cfg-pair.

### Transparency Marker

`lossy_view_marker` fires when the served view differs from baseline. `rewrite_origin()` reads `SKIM_REWRITTEN_FROM` with a closed vocabulary. Marker is rewrite-engine-only — PATH-wrapper-mediated reads are intentionally unmarked. See file-wrapper-fidelity KB for full treatment.

### `warn_once_daily` — Rate-Limited `hook.log` Signals

`hook.rs::warn_once_daily(cache_dir, kind, agent_name, msg)` is the shared rate-limiter behind every non-tamper hook.log warning. It writes/reads a stamp file `.hook-{kind}-warned-{agent_name}` in `cache_dir` via `should_warn_today`, which compares the stamp's contents against `today_date_string()` — a **UTC calendar-day** boundary, not a sliding 24 h window, so two warnings 23 h59m apart can both fire if they straddle midnight UTC, and two warnings 23 h59m apart on the same UTC day cannot. The key is the triple `(cache_dir, kind, agent_name)` — **never the command or any other invocation detail** — so all instances of the same `kind` for the same agent collapse to at most one `hook.log` line per UTC day, regardless of how many times the underlying condition recurs.

**`kind` keeps unrelated warnings separate.** Each kind has its own stamp file:
- `"version"`, `"binary"`, `"commit"`, `"unpinned"` — the `DriftKind` variants in `log_drift_warnings`
- `"declined-multiline"` — a command with an interior newline
- `"identity-{field}"` — a before-run call that does not pass `is_own_call`, only for an agent with `changes_commands()`. For Gemini each normal call is such a call, so it gets no line. `field` is one of its static names, so one expected decline (`cursor_version`) does not hide a different one that day

**F12 — the interior-newline rewrite bail now signals through this mechanism.** Before F12, `run_hook_mode`'s `command_needs_passthrough(&command)` bail (Fix C, shared with the `build-parsers` feature knowledge) emitted nothing at all: 0 B stdout, 0 B stderr, exit 0, empty cache dir — a declined rewrite was indistinguishable from "nothing to rewrite." `log_declined_multiline(agent_name)` now calls `warn_once_daily(cache_dir, DECLINED_MULTILINE_KIND, agent_name, msg)` whenever the bail specifically fires because `command.trim_end().contains('\n')` (an interior newline, not merely a trailing one — `trim_end()` mirrors `command_needs_passthrough`'s own trim exactly, so `"cargo test\n"` alone does not trigger it). The stderr-notice rule classifies this as **class 2** (no loss: the original command still runs unmodified, byte-faithfully, so nothing is lost) — the write is unconditional (not gated behind `SKIM_DEBUG`) because that stderr taxonomy does not apply here at all: hook mode forbids stderr at any gating, so `hook.log` is the only permitted sink regardless of class.

**The message deliberately omits the declined command text.** `command_needs_passthrough` folds 8+ distinct triggers (heredocs, `$(…)`, backticks, unmatched quotes, whitespace that doesn't survive split+rejoin, …) into one `bool`, so the caller re-tests exactly the one condition this signal was measured against (the interior newline) rather than trying to name the reason generically. The command text itself is never written to `hook.log`: it is unbounded and routinely carries credentials. `SKIM_HOOK_AUDIT=1` remains the existing opt-in channel that records each declined command in full, to `hook-audit.log`.

**A second, independent stamp mechanism exists for script tampering.** `check_hook_integrity`'s `Tampered` branch calls `should_warn_today` directly (stamp `.hook-integrity-warned-{agent_name}`) rather than going through `warn_once_daily` — it needs a fallback branch when `resolve_cache_dir()` returns `None` that `warn_once_daily` doesn't have. Same underlying stamp-file convention and UTC-day semantics, different call path; do not assume every `.hook-*-warned-*` file was written by `warn_once_daily`.

### Permissions Seeding Subsystem

`PermissionsProtocol` has writers for Claude Code and Codex only. Name Codex with `--agent codex` to add its allow entries. The seed list is `READ_ONLY_SUBCOMMANDS ∩ wrapper_targets()`.
`resolve_permissions_consent` requires `--permissions` and a terminal on stdin. `--yes` does not bypass this check.
Skim lists the entries before it writes them. It warns for the blanket tier and for Codex. Codex does not accept the blanket tier.
The Claude Code record names only the entries skim adds and prior seed entries that still belong to skim.
An uninstall also deletes a Claude Code or Codex record that matches nothing. If it stays, a later uninstall removes an entry that the user adds.

## Agent Guidance Files

**Two layers, no overlap.** `guidance_path.rs` looks at paths only. `guidance_block.rs` is pure text (no file read, no print). `guidance.rs` does the file work. `guidance_report.rs` (doctor) and `targets.rs` (guidance-only agents) reuse them, so install, uninstall and doctor agree on which file is meant and what its block is.

**Path policy (`KB-INV-4`).** `GuidanceScope` is `Global` or `Project { root }` (the current folder). Global: `require_absolute_global` runs first and calls `DetectionEnv::checked_override`, so a relative `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `CRUSH_GLOBAL_CONFIG`, `XDG_CONFIG_HOME`, `GEMINI_CLI_HOME`, `CURSOR_CONFIG_DIR` or `COPILOT_HOME` is refused by variable name; an empty value counts as unset. That refusal is `TargetRefusal::Stop` (an error). The deepest existing folder above a project file is canonicalized and must lie inside the root; a `..` step is refused outright because it could climb out in a part that does not exist yet. Those refusals are `TargetRefusal::Skip` (one `Note:` line, file untouched, command goes on). The folder check happens before the open, not at it: a folder swapped for a link after the check is followed.

**Block format (`KB-INV-5`).** A block runs from `<!-- skim-start vX.Y.Z -->` to the first `<!-- skim-end -->` after it. `BlockStatus` is `Absent`, `Current`, `Stale { marker }` (another version, or a marker that is not `digits.digits.digits` with an optional ASCII tag, shown as unrecognized and cut), `Changed` (same version, different text: replaced with a "review the diff" note) or `Broken` (start without end: left alone, warned on stderr). A file skim owns (Cursor `.mdc`, every guidance-only file) starts with fixed frontmatter; a skim-shaped owned file (only frontmatter copies, one block, blank lines) is compared and rewritten whole, and deleted on removal. An owned file with other text gets only its block replaced, and an owned file with no markers is never filled in.

**Raw output in the hook guide.** Do not name `SKIM_PASSTHROUGH` in the hook guide. Each output that hides text tells the reader how to get the full text. The no-hook guide keeps its own instructions.

**Hook text follows readers, not installs.** `hooks_for_file` gives the no-hook text (`GuidanceHooks::NoHook`) when `HookProtocol::changes_commands` is false for any agent whose guidance file resolves to the same path (all agents but Claude Code). So Codex and Crush share the project `AGENTS.md` and never rewrite each other's block, whatever is installed.

**Guidance-only agents (`targets.rs`).** The `TARGETS` table holds name, `root` (shows the agent is installed), rules `dir` and file `skim.md`, plus optional frontmatter (Kiro `inclusion: always`, Windsurf `trigger: always_on` under `.devin`). Kiro honors `KIRO_HOME` and Cline honors `CLINE_DIR`. Windsurf and Devin CLI read one file, so they have one row: `~/.config/devin` shows Devin CLI, and only `~/.devin` shows Windsurf. Each message uses `shown_name`. Grok Build reads `~/.grok/AGENTS.md`, a file of the user: skim adds a block. `leaves_alone` skips that file if only a guide with another name is there, or if an installed agent with its own setup reads the same file through a link. A target runs only for auto-detect `skim init` and `skim init --uninstall`: not under `--agent`, `--project` or `--no-guidance`. They run before the "no agents found" early returns, so a user with only one of them still gets the file. A failed write or removal prints a line, counts in `TargetsRun.failed`, and makes the exit code FAILURE; the next target still runs. A policy refusal is a note, not a failure.

**Codex guide.** Codex gets no hook. A nonempty `AGENTS.override.md` takes precedence. `codex_override_note` checks the file beside the `AGENTS.md` of the scope. Init names it without a write, globally and with `--project`; doctor names only the global one. A project `.codex` folder keeps a shared `AGENTS.md` block when another agent is removed by name. Init makes no `.codex` folder for this. Doctor says that skim works through the guide only when the global guide holds a skim block and no override hides it.

**Hookless uninstall.** When no hook registration or script exists for an agent in the scope, `uninstall_agent` goes to `uninstall_guidance_without_hook`: the same target policy and remover, and a shared file keeps its block (`KB-AP-7`). It also checks for skim allow entries. Without a block, other work or an incomplete cleanup it prints "skim hook not found. Nothing to uninstall." A hook uninstall calls `remove_guidance` with the agents that still use the file; "still set up" is read from each agent's hook state, and a state that cannot be read counts as set up.

**Project uninstall without `--agent`.** A folder in the home does not show what a project holds. `run_uninstall` plans each agent of `AgentKind::all_supported()` and takes those with work or a note in the project; with none, it takes the detected agents. `is_kept_global_file` keeps a project file that is a link to the global file of any agent, for each asking agent. A project hook folder that leaves the project fails that agent, and the other agents still go.

**Doctor report (`KB-INV-8`).** `guidance_report` visits the global file of each agent, then each installed target, then the project file of each agent (when the current folder is readable). It keys files by the canonical path of the deepest existing ancestor, so two agents or two config folders that name one file give one fact with several readers. States: `Current`, `Stale`, `Changed`, `Broken`, `NotChecked(reason)` (leaves the project, not regular, too large, not UTF-8, unreadable, relative variable, relative home). The remedy names the scope and the first agent reader (`skim init --agent X`, or `--project --agent X` in the folder); a guidance-only reader has plain `skim init`.

**Safe file layer.** `safe_fs.rs` is shared by init, doctor and `cmd/search`. `read_capped` stops one byte past the bound, so an endless reader costs a bounded read. The instruction file bound is `MAX_INSTRUCTION_FILE_SIZE`. `write_atomic` takes `Option<Permissions>`; `None` keeps the tempfile default, 0600 on unix. `atomic_write_stripped` (guidance) passes the existing file's mode, so a user file keeps its mode. `backup_config_file` opens the source without following a link, refuses a link, folder or other non-regular file at the backup name (checked before and after the copy), copies into a random 0600 temp file in the backup folder, syncs, then renames, so a failed copy leaves the old backup whole. `config_backup_name` gives each agent the backup name of its own config file (`hooks.json.bak` for Cursor, `crush.json.bak` for Crush).

## State Transitions

```
detect_state()
  └─ reads hook script once → uses_pinned_binary + parse_version + binary pin
  └─ DetectedState::hook_is_current() = version && pinned format && commit
  └─ DetectedState::pin_is_current() = canonical binary path matches (advisory)
        │
        ├─ current: return the agent result without a hook or settings write
        └─ execute_install():
                  create_hook_script() → atomic_write_executable() → write_hash_manifest()
                  → patch_settings() (copy and write only when the settings change)
                  → [if --permissions with a terminal] list allow entries, then seed()
                  → [unless --no-guidance] inject_guidance() → inject_into()

run_install(): after the agents, install wrappers only with --wrappers and print one result block
run_uninstall(): list the work and ask once, then remove the files; --yes and --dry-run skip the question
                 with --agent, the wrappers go only if that agent has skim parts, or if it gets no hook
```

## Anti-Patterns

**KB-AP-4 — printing another tool's hook command raw.** The command text comes from a settings file skim does not own. `sanitize_for_display` keeps printable ASCII, cuts at 64 characters and turns anything else into `?`; `ForeignPostHook::describe` applies it, and the collision warning for Pre hooks in `install.rs` applies it too. Tests `test_doctor_filters_a_foreign_hooks_command_text_before_printing_it` and `test_foreign_post_hook_describe_filters_control_bytes_and_newlines` pin it.

**KB-AP-5 — a byte count or an analytics-off harness in the after-run checks.** A byte count rejects multi-byte output that is under the limit in characters, and so declines a call that should compress. The post-hook E2E harness (`cli_e2e_post_hook.rs`) clears the environment and keeps analytics on on purpose: the default `analytics.db` would land in the private cache dir, so the helper's "cache dir is empty" check covers it. Its pre-run test shows the same check can fail when something writes. Setting `SKIM_DISABLE_ANALYTICS` there would hide an analytics write from that check.

**KB-AP-6 — printing a guidance path raw.** A path comes from the file system, and a name can hold escape bytes. `display_path` filters each part, so `test_project_guidance_path_display_filters_install_messages` and its uninstall, prompt, shared-note and global-target siblings in `cli_init.rs` pin every message. `PathRefusal`'s `Display` uses it too. A new message that names a guidance path needs the same call.

**KB-AP-7 — removing a block that another agent reads.** The remover would take the guidance from the other agent. Sharing is decided on the resolved path (`guidance_file_key`), not on the file name, and the agent list is built from hook state. An agent without a hook (Codex, Crush) counts if its configuration folder exists and the command names one agent; without `--agent` each agent goes, so no such folder keeps the block. Pinned by `test_codex_uninstall_without_hook_keeps_guidance_while_crush_is_set_up` and `a_project_codex_folder_keeps_the_shared_block_only_for_another_agent`.

**KB-AP-8 — a target row that can hide the user's own file.** A file the agent reads ahead of its other instruction files could shadow what the user wrote, so a row names a file that only skim owns (`skim.md`, in a rules folder). The one exception is Grok Build: its docs name no rules folder for all projects, so its row has `other_guides`, and skim does not make `AGENTS.md` beside one of them. Skim creates the rules folder inside `root`, never `root`: no `root`, no write. `test_a_guidance_only_file_without_skim_markers_is_left_alone` pins that an owned file without markers is not filled in.

**KB-AP-9 — a hand-rolled write or backup.** A fixed `.tmp` name is followed or replaced if an attacker or an earlier run left a link there; `fs::copy` and a later chmod leave a window with the wrong mode. Pinned by `write_atomic_uses_no_fixed_temporary_name`, `atomic_settings_write_leaves_a_fixed_temporary_file_untouched` and `a_link_at_the_backup_name_stops_the_backup_and_its_target_stays_unchanged`.

**Calling `dispatch_inner()` with the wrong `Surface`.** The tag selects the D3/D4/D5 gates, so `Surface::Explicit` on the wrapper surface skips all three. The wrapper entry point in `main.rs` is `dispatch_for_wrapper`, which sets the correct tag.

**Calling `dispatch_for_wrapper()` on the explicit surface.** The explicit surface (`skim <tool>`) must call `dispatch_explicit`, not `dispatch_for_wrapper`. The D3/D4/D5 gates belong on the wrapper surface only.

**Adding a new byte-exact destination shape anywhere except `command_needs_exact_bytes`.** A second unmaintained gate will drift out of sync with the denylist.

**Invoking `skim rewrite --hook` in a test without overriding `SKIM_CACHE_DIR`.** Under nextest the D5 force-raw sidecar is PID-keyed globally — one test's sidecar silently flips another test's wrapper to passthrough.

**Treating both dispatch surfaces as equivalent for rewrite tests.** The `skim rewrite --hook` path (stdin JSON → `try_rewrite()`) and the argv0 wrapper surface share per-tool handlers but have completely different front-ends. A test driving one does not cover the other.

**Assuming a stale or missing force-raw marker costs only compression.** Measured 304 vs 6803 bytes into `| tee f` after a same-tool `git status` marker clear invalidated the `git log` marker (#514). Data loss is possible. Do not add "marker-safe" reasoning without measuring.

**Adding a new required script line gated in only one currency predicate.** The shared `script_has_pinned_marker` updates both predicates. A line gated in only one silently desyncs state detection from reinstall.

**Emitting anything to stderr in hook mode.** All hook-mode diagnostics go to `hook.log` via `log_hook_warning` only. Zero-stderr invariant (GRANITE #361 Bug 3).

**Deriving doctor's verdict from the hook script text.** The hook bytes are exactly what a tamper modifies. Doctor must use `classify_script_integrity` (reads the SHA-256 manifest) and the `HookFacts.script_integrity` field.

**Letting `--yes` bypass the terminal check for allow entries.** The flag only skips the uninstall question.

**Using `let _ = write_hash_manifest(...)`.** The manifest write must use `?`.

**Running init/doctor/rewrite-hook tests without `skim_sandboxed_with_bin`.** Tests without sandboxing will mutate the developer's real `~/.claude`, `~/.gemini`, `~/.skim/bin`, etc.

**Trying to reach pin-mismatch in doctor by editing the hook script.** Any edit trips `Tampered`, which early-returns before the pin block. Install from a binary at one path and run doctor from another — the copy-binary technique.

**Mis-gating the proxy registry entries.** `"proxy"` must appear in both `KNOWN_SUBCOMMANDS` and `META_SUBCOMMANDS` under the **same** `#[cfg(feature = "proxy")]`.

## Gotchas

**KB-INV-3 — what the foreign PostToolUse scan does not see.** Plugin hooks are not scanned, so "no note" means no competing hook in the settings files, not none at all. `init` shows only `found`; a file in `unreadable` is shown by doctor alone ("could not read ...; its PostToolUse hooks are not checked"). Skim's own entry can sit under any event key, so the skip is by `is_skim_entry`, not by event name. The Bash matcher test errs toward a warning: an invalid regex counts as a match, since a wrong answer costs one extra line. Doctor tests in `cli_doctor.rs` cover the local-settings file, the other scope, skim's own entry (no note), a matcher that cannot select Bash (no note) and text filtering.

**KB-INV-4 — what the path policy does not check.** A global path has no folder check above the file; only a final link must end at a regular file. A link whose target is gone is refused as not regular. In project scope `CLAUDE.md -> AGENTS.md` keeps working (the link ends inside the root). The Cursor global file is `~/.cursor/rules/skim.mdc`. Global setup and removal leave `.cursorrules` in the current folder unchanged.

**KB-INV-5 — what counts as the same version.** `v3.0.1` and `v3.0.10` are two versions. A marker that is not a plain semver is `Unrecognized` and is replaced like a stale one. A `Changed` block is replaced, with a note to review the diff; the text around the block stays byte for byte, except for copies of skim frontmatter in front of the block in an owned file.

**KB-INV-6 / KB-INV-7 / KB-INV-9 — file writes and read results.** `atomic_write_executable` uses `safe_fs::write_atomic` with mode `0755`. The checksum, dedicated hook file, permission sidecar, policy and rule writers use it with mode `0600`. If the installer cannot read an instruction file, it gives a warning and skips the file. Doctor reports `NotChecked`.

**KB-AP-6 — only guidance paths are filtered.** Messages for the hook script, settings file and hook registration still print `path.display()` unfiltered. Do not assume `display_path` covers all of init.

**KB-INV-8 — doctor and the report.** A missing file and a file with no block give no fact, so "no skim guidance found" means no block, not no file. A global path from a relative variable gives a `NotChecked` row that names the variable, not an error. Doctor tests for guidance: `test_doctor_lists_each_guidance_only_target_file`, `test_doctor_lists_the_guidance_file_of_an_agent_that_has_no_hook`.

**Drift lines in `hook.log` name `skim init`.** `drift_log_entry` in `rewrite/hook.rs` builds the stamp kind and message for each drift in one place, and every remedy is `skim init` (it finds the installed agents), not a path to a build output.

**`WRAPPER_TARGETS` is derived, not maintained.** Adding a tool to `KNOWN_SUBCOMMANDS` automatically adds it to wrapper_targets (if it is not in `META_SUBCOMMANDS`). The only routing key for the golangci linter is `golangci-lint`; the bare `golangci` alias is absent from `dispatch_inner`.

**`is_bare_cat_pipeline` is the only pipe exception.** `| cat` (bare, no args, exactly two segments, no redirects on source, `command_needs_exact_bytes` returns `false`) rewrites. Every other pipe shape refuses. Adding a second pipe exception anywhere outside `is_bare_cat_pipeline` / `try_rewrite_compound` creates an unmaintained gate.

**D5 `-h` is over-broad for psql/mysql.** `-h` means `host`, not `--help`, for those tools. The D3 check treats it the same as `--help` and passes through to the real tool. This is fail-safe (raw passthrough is always correct) but means `psql -h localhost` is never compressed. Filed as a known limitation.

**Unknown tool names exec the real tool.** An unrecognised argv0 passes through to the real binary via the `_` arm in `dispatch_inner`.

**`isatty(1)` not `is_char_device()`.** The prior proxy misclassified `/dev/null`, `/dev/zero`, and `/dev/random` as terminals. Use `isatty(1)` directly; `FileType::is_char_device()` is not an isatty proxy.

**Force-raw sidecar is per-PPID.** Under a shared nextest runner, multiple test processes share the same PPID — a sidecar written by one test binary is readable by another. Always override `SKIM_CACHE_DIR` to a temp dir in any test that exercises the rewrite→wrapper path.

**Sidecar reap clock.** Sidecars expire after 300 s (`FORCE_RAW_MAX_AGE`). A test that inspects sidecar behavior after 300 s will see it gone. The prior behavior was unbounded (no reap at all when no session id was set).

**Five early returns in `run_hook_mode` skip `set_force_raw`.** SKIM_PASSTHROUGH, AwarenessOnly, stdin read error, JSON parse error, and missing command field all return before the marker is written or cleared. A marker written by the previous hook invocation survives until the next successful invocation or the 300 s reap — it can cause byte loss, not just missed compression.

**A test asserting a classification is not evidence the classification was examined.** `test_needs_exact_bytes_reader_pipes_still_compress` (docstring: "The case that must not regress.") asserted `!command_needs_exact_bytes("git log | wc -l")` for the entire lifetime of `command_needs_exact_bytes`, while `compound.rs`'s own doc comment named `wc` among the tools whose input must not be compressed the whole time. When the defect was found, the assertion moved — inverted — into `test_needs_exact_bytes_byte_exact_pipe_consumers` as a positive case. Check a test's assertion against the surrounding doc comment, not just against itself.

**`resolve_skim_binary()` is machine-dependent.** Green CI does not prove the three-site invariant — CI binaries have no symlinks. The failure appears on macOS with Homebrew installs or symlinked-bin layouts.

**Version and commit checks are inline in `hook_status_line`.** When `!hook_is_current`, `version_ok` distinguishes version mismatch from commit mismatch; no separate functions are called.

**`NoManifest` falls through to pin/currency checks.** Pre-manifest installs are advisory (`⚠`), not drift, and still trigger stale/path-mismatch evaluation.

**`Tampered` suppresses drift at hook-exec time; `Unreadable` does NOT.** Three of `DriftEnv::from_process()`'s six fields come from env vars the hook script exports — a tampered script cannot be trusted. `Unreadable` returns `false` from `check_hook_integrity()`, so drift detection still runs.

**Doctor-vs-hook asymmetry.** Hook-time integrity checking is ClaudeCode-only. Doctor checks all agents. A tampered Gemini script shows `✗` in `skim doctor` but produces no warning at hook-exec time.

**`detect_installed_agents()` uses folders, not `PATH`.** A scratch test creates agent folders only for agents it expects auto-detect to find.

**KB-INV-10 — use `hermetic_path()` for doctor tests.** An unrelated build can cause PATH drift. Test the PATH copy advisory with a byte copy and test drift with a different file. Do not substitute a version match for the byte check.

## Key Files

- `crates/rskim/src/cmd/registry.rs` — `KNOWN_SUBCOMMANDS`, `META_SUBCOMMANDS`, `WRAPPER_TARGETS` (`LazyLock` derived), `wrapper_targets()`, `READ_ONLY_SUBCOMMANDS`; sort-invariant tests
- `crates/rskim/src/cmd/dispatch.rs` — `dispatch_for_wrapper()` (thin tag → `Surface::Wrapper`); `dispatch_explicit()` (explicit surface entry → `Surface::Explicit`); private `dispatch_inner(surface, …)` (shared core; D3/D4/D5 wrapper gates live here behind `if surface == Surface::Wrapper`); `redaction_is_mandatory()`; `Surface` enum; `passthrough_strips_json()`; B1 `SKIM_PASSTHROUGH` convergence gate; `MULTI_LEVEL_DISPATCHERS`, `HANDLER_CONSUMED_TOKENS`
- `crates/rskim/src/cmd/rewrite/compound.rs` — `command_needs_exact_bytes()` (single extension point; predicates: `is_capture_shape`, `stdout_redirected_to_file`, `pipe_consumer_needs_exact_bytes`); `is_bare_cat_pipeline()` (`| cat` exception); `BYTE_EXACT_PIPE_CONSUMERS` (denylist); `try_rewrite_compound()` (pipe guard: `has_pipe_operator && !is_bare_cat_pipeline`); `rejoin_segments()`; `set_force_raw()`, `read_force_raw()`
- `crates/rskim/src/cmd/rewrite/mod.rs` — `skip_flags_for_tool()` and `SKIP_FLAGS_WITHOUT_RULE` (D4 source); `require_flags_for_tool()` (D5 required-flags check); `interactive_tool_for()` (D5 outer gate: "would this tool open a readline session?"); `arg_matches_flag()`; `args_before_separator()`; `classify_command()`
- `crates/rskim/src/cmd/rewrite/hook.rs` — `run_hook_mode`, `run_before_hook`, `route_stdin`, the before-run answer check and wrapper marker. The Claude Code hook probes `node_modules/.bin` through `hook_cwd`, `local_bin_probe` and `hook_rewrite`. The explicit `skim rewrite` command and `discover` do not. See `warn_once_daily` for hook log notes.
- `crates/rskim/src/cmd/discover/measure.rs` — `discover` does not call `program_resolves` directly. Only `try_rewrite`, via `classify_command` or `served_view`, checks `PATH` for known rule heads or handler names.
- `crates/rskim/src/cmd/session_sidecar.rs` — `set_force_raw`/`read_force_raw`; `{ppid}.{tool}.raw` key; wildcard `{ppid}.raw`; `FORCE_RAW_MAX_AGE` (300 s)
- `crates/rskim/src/main.rs` — `wrapper_flag_zone` (empty) and `skim_flag_zone`; `plan_wrapper_path` / `demote_self_dirs` (wrapper-surface PATH order and the self-check; the scan stops at the first other executable `<tool>`), `enter_skim_level` (`SKIM_DEPTH`, `SKIM_WRAPPER_PARENT`, exit 126), `find_refusal_line` (the exact refusal line that the latch reads); `dispatch_for_wrapper` call site; `dispatch_explicit` call site; `stdout_should_serve_raw()` (`isatty(1)`, not `is_char_device()`); `force_raw_requested()`
- `crates/rskim/src/cmd/integrity.rs` — `ScriptIntegrity`, `classify_script_integrity`, `verify_script_integrity`, `compute_file_hash`, `write_hash_manifest`, `same_file_contents`.
- `crates/rskim/src/cmd/init/mod.rs` — `run()` init dispatch; `script_has_pinned_marker()`; `HookFacts`; `hook_facts()`
- `crates/rskim/src/cmd/init/helpers.rs` — `resolve_skim_binary()` (single canonical path source); `confirm_proceed()` (the uninstall question); `atomic_write_settings()` (via `safe_fs::write_atomic`, mode 0600); `backup_config_file()`, `config_backup_name()`; `guidance_content()`, `render_file()`
- `crates/rskim/src/cmd/init/install.rs` — `run_install_single()` (fast path; relative guidance path check first); `run_install_auto_detect()` (guidance-only targets before the early returns); `execute_install()`; `is_guidance_current()`; `create_hook_script()`; `atomic_write_executable()` (atomic write with mode `0755`); `patch_settings()`; `maybe_install_wrappers()`
- `crates/rskim/src/cmd/init/npm_launcher.rs` — `use_native_program()`, `find_launcher()`, `platform_binary()`, `script_starts()`: the `skim` command of a global npm install.
- `crates/rskim/src/cmd/init/install_report.rs` — one result line per agent, undo command and optional flags.
- `crates/rskim/src/cmd/init/uninstall.rs` — `run_uninstall()` (one list and one confirmation before changes); `uninstall_agent()`; `uninstall_guidance_without_hook()` (hookless path); `agents_still_using_guidance()`, `counts_as_set_up()` (fail toward keeping)
- `crates/rskim/src/cmd/init/old_entries.rs` — `plan_retired_hooks`, `clean_retired_hooks`, `remove_old_crush_hooks` and `remove_old_policy`; `Cleanup` (what a pass did, and whether it is complete); see KB-INV-13.
- `crates/rskim/src/cmd/permissions/copilot.rs` — `remove_old_copilot_permissions` for recorded allow entries.
- `crates/rskim/src/cmd/init/guidance.rs` — `GuidanceTarget`, `guidance_target()`, `TargetRefusal` (`Stop` / `Skip`); `inject_into()` (the one writer), `remove_from()` (the one remover), `read_instruction_text()`; `hooks_for_file()`, `agents_sharing_file()`, `kept_shared_note()`; `atomic_write_stripped()`; `MAX_INSTRUCTION_FILE_SIZE`
- `crates/rskim/src/cmd/init/guidance_path.rs` — `GuidanceScope`, `resolve_guidance_path()`, `require_absolute_global()`, `check_global_target()`, `guidance_file_key()`; typed refusals `GlobalPathRefusal`, `PathRefusal`
- `crates/rskim/src/cmd/init/guidance_block.rs` — `GuidanceFormat`, `block_status()` / `BlockStatus`, `Marker`, `find_skim_section()`, `splice()`, `strip_section()`, `skim_shaped()`; pure text
- `crates/rskim/src/cmd/init/guidance_report.rs` — `guidance_report()`, `GuidanceFact`, `GuidanceState`, `NotChecked`, `Reader`; read-only, feeds doctor
- `crates/rskim/src/cmd/init/targets.rs` — `TARGETS` table, `GuidanceOnlyAgent::resolve()`, `targets_apply()`, `install_targets()`, `remove_targets()`, `TargetsRun`
- `crates/rskim/src/cmd/safe_fs.rs` — `open_no_follow()`, `read_regular_bounded()`, `read_capped()`, `BoundedFile::into_text()`, `write_atomic()`; shared with `cmd/search`
- `crates/rskim/src/cmd/security.rs` — `display_path()` (path-safe printing), `sanitize_for_display()`
- `crates/rskim/src/cmd/session/types.rs` — `AgentKind::instruction_file()`, `DetectionEnv` (`from_process`, `resolve`, `checked_override`), `RelativeOverride`; the config-folder variable names
- `crates/rskim/src/cmd/init/state.rs` — `detect_state()`; `hook_is_current()`; `pin_is_current()`; `parse_version_from_script`; `scan_foreign_post_hooks()`, `ForeignPostHooks`, `ForeignPostHook::describe()` (both scopes plus `settings.local.json`; plugin hooks not scanned)
- `crates/rskim/src/cmd/doctor/mod.rs` — `hook_status_line()` (manifest-first; "binary pin mismatch" terminal; uses `version_ok` to distinguish version vs. commit mismatch; commit check derived from `hook_is_current`); `print_hook_section()`; `foreign_post_hook_notes()` (advisory notes, no exit-code change, installed hook only); `print_guidance_section()`, `guidance_lines()`, `guidance_remedy()` (Guidance section, notes only)
- `crates/rskim/src/cmd/hooks/user_rules.rs` — `UserRules`, `Verdict`, `split_words()`; `claude_rules.rs` — `RulePlaces` (which settings files count); `path_rules.rs` — `PathRules`, `PATH_COMMANDS`
- `crates/rskim/src/cmd/hooks/mod.rs` — `generate_hook_script()`, `shell_single_quote()`, `HookProtocol` trait
- `crates/rskim/tests/common/mod.rs` — `skim_sandboxed_with_bin(home, bin)` (authoritative sandbox); `skim_sandboxed(home)` (delegates to above)
- `crates/rskim/tests/cli_cross_surface_conformance.rs` — (tool × arg set) matrix across both surfaces; SKIM_CACHE_DIR per-test temp dir; pinned divergences
- `crates/rskim/tests/cli_stdout_destination.rs` — 18/18 pinned stdout-destination matrix; socket cell is the one remaining structural divergence
- `crates/rskim/src/cmd/rewrite/engine.rs` — `try_rewrite` (puts `--via-npx` after the rewritten tool words for the ten `NPX_LOCAL_BIN_RULES` in `rules.rs`); Step 2b `target_program_is_unresolvable` (after a rule match and after a `cat`/`head`/`tail` handler rewrite only); probe-reach tests (`test_unrewritable_first_token_is_never_probed`, `test_rule_heads_are_bare_names_or_cwd_relative`)
- `crates/rskim/src/runner.rs` — `program_resolves` (PATH walk plus process-wide verdict cache; pass only a rule head or handler name); `local_node_bin` (uncached walk to the repository root), `Launch`, `NpxTool`, `VIA_NPX_FLAG`
- `crates/rskim/tests/cli_wrapper_flag_zone.rs` — end-to-end wrapper-surface argv fidelity through a real link, private `PATH`, recording stub, process-group kill, 20 s bound
- `crates/rskim/tests/cli_wrapper_path_loop.rs` — links and copies outside the wrappers folder: the real tool is reached once, a self-only `PATH` or a same-tool parent exits 126, the `SKIM_DEPTH` limit and the depth that a child inherits, a shim that runs `skim git` again starts git once per level, a tool that exits 126 for its own reason is no refusal; private `PATH`, `common::run_bounded`
- `crates/rskim/tests/cli_npx_local_bin.rs` — `skim <tool> --via-npx` handler paths (argv, exit 127 when the bin is gone, raw npm failure) and the PreToolUse probe for the ten npx rules; stub `npx`, private `PATH`
- `crates/rskim/tests/cli_wrapper_argv0.rs` — D5 tests with fake psql/mysql on PATH; env controls
- `crates/rskim/tests/cli_doctor.rs` — `hermetic_path()`; separate tests for an advisory hook pin mismatch, an advisory PATH copy and PATH drift with the same version and commit; guidance tests such as `test_doctor_guidance_notes_change_neither_the_exit_code_nor_any_other_section`.
- `crates/rskim/tests/cli_init.rs` — guidance path-display, hookless uninstall (`test_uninstall_of_codex_keeps_the_agents_md_block_while_crush_is_set_up`), shared project link and guidance-only agent tests (`test_init_skips_the_guidance_only_agents_under_agent_project_and_no_guidance`)
- `crates/rskim/tests/cli_init_guidance_env.rs` — relative config-folder variable stops install and uninstall before any write; empty variable counts as unset

## Related

- Feature: `file-wrapper-fidelity` — the B1 convergence gate for `SKIM_PASSTHROUGH`, D3/D4/D5 wrapper gates inside `dispatch_inner`, and the force-raw sidecar architecture are shared between the two feature areas; `Surface` enum and `dispatch_inner`/`dispatch_explicit` split also documented there
- Feature: `build-parsers` — Fix C (`command_needs_passthrough`, interior-newline detection) and the F12 `log_declined_multiline` signal documented here are the same mechanism from the rewrite-engine side; the rewrite engine's PATH-resolvability check (`try_rewrite` Step 2b) is also rewrite-engine-only, alongside Fix A/C/E; it runs only after a rule or a `cat`/`head`/`tail` handler has produced a rewrite, never on the raw first token
- Source: `crates/rskim/src/cmd/hook_log.rs` — `log_hook_warning()` (only permitted diagnostic channel in hook mode)
- Tests: `crates/rskim/tests/cli_integrity.rs` — E2E tests for `classify_script_integrity` and `hook_status_line`
