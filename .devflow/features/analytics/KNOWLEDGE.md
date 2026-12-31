---
feature: analytics
name: File-Op Analytics Recording & Cache-Dir Resolution
description: "Use when adding new recording paths, changing cache-directory resolution, debugging silent analytics drops, writing tests that invoke skim, tracing where session_id flows, or changing stats, discover or learn. Keywords: analytics, discover, learn, token savings, record_file_ops, flush_pending, register_thread, cache_root, SKIM_CACHE_DIR, SKIM_ANALYTICS_DB, SKIM_DISABLE_ANALYTICS, session_id, fire-and-forget."
category: domain-knowledge
directories: ["crates/rskim/src/analytics", "crates/rskim/src"]
referencedFiles:
  - crates/rskim/src/cmd/security.rs
  - crates/rskim/src/cmd/execution.rs
  - crates/rskim/src/cmd/file/env.rs
  - crates/rskim/src/analytics/mod.rs
  - crates/rskim/src/analytics/schema.rs
  - crates/rskim/src/analytics/sources.rs
  - crates/rskim/src/analytics/agent_text.rs
  - crates/rskim/src/analytics/after_run.rs
  - crates/rskim/src/cmd/stats.rs
  - crates/rskim/src/cmd/stats/sources.rs
  - crates/rskim/src/cache.rs
  - crates/rskim/src/cache/sweep.rs
  - crates/rskim/src/cmd/hook_log.rs
  - crates/rskim/src/process.rs
  - crates/rskim/src/main.rs
  - crates/rskim/src/multi.rs
  - crates/rskim/tests/common/mod.rs
created: 2026-06-25
updated: 2026-12-31
---

# File-Op Analytics Recording & Cache-Dir Resolution

## Overview

This subsystem records token counts in a local SQLite database. By default, `skim stats` shows the token analytics dashboard. Use `skim stats --ledger` to show the net token ledger. The recorder counts tokens after stdout flushes. Short-lived processes must wait for their background writes before exit. The database uses the same cache root as other cache state unless `SKIM_ANALYTICS_DB` sets the path.

Two recording paths of a run exist and must not be conflated (the after-run hook has a third, see "The row of an after-run view"): the **file-op path** (`record_file_ops`) for `skim <file>` invocations, and the **subcommand path** (`record_fire_and_forget` / `try_record_command` / `try_record_command_with_counts`) for wrapped tool output (cargo, git, etc.).

## Business Context

Analytics are purely local and best-effort. They answer "how many tokens did skim not send, compared with the full text and with the text that the agent would get?" No data leaves the machine. The recording model accepts that occasional rows are silently dropped (e.g. file deleted between main-thread run and background re-read) rather than blocking the primary output path.

Each persisted row also contains `original_cmd` (the invoked skim command, truncated to 500 bytes at a UTF-8 boundary) and `project_path`. To prevent credential leakage, git handlers call `build_analytics_label` (`cmd/git/mod.rs`) which uses `scrub_credential_url` to redact credential-bearing URLs before the label is stored. Every other family goes through `format_analytics_label` (`cmd/execution.rs`, `cmd/security.rs`), whose gate is `"db" => scrub_db_args`, `"infra" | "build" | "test" | "pkg" => scrub_infra_args` — widened from `infra`-only so build tools' Java/Gradle properties, npm config-as-flags, and bare `NAME=VALUE` overrides are covered too. `lint` is deliberately left unscrubbed: all 13 supported lint tools were audited and accept no credential-bearing flag, so scrubbing would add false-positive risk for zero benefit (`test_format_analytics_label_lint_is_unscrubbed_by_design`). The generic `file` passthrough family (`cmd/file/passthrough_stream.rs`, e.g. `grep`/`rg`/`wc`) also falls outside the scrub gate — unaudited and untested for this specifically, but its registered programs carry no credential-shaped flags today.

## Core Business Rules

### Rule 1: Background threads must be registered or writes are lost

Every `std::thread::spawn` that touches the analytics DB must call `register_thread(handle)` immediately. `flush_pending()` in `main()` joins the `PENDING_THREADS` Mutex<Vec<JoinHandle<()>>> before returning `ExitCode`. Without `register_thread`, short-lived commands exit before the thread writes — this was the PF-001 failure mode for plain `skim <file>` before the unified recorder was introduced.

The mutex is poison-recovered (`into_inner()`) so a prior thread panic does not block subsequent handle registrations.

### Rule 2: Output-first contract

`record_file_ops` and `record_fire_and_forget` are always called AFTER `write_result_and_stats` / `writer.flush()`. Analytics recording must never be on the stdout critical path.

### Rule 3: Two recording paths — never conflate them

**File-op path** — for `skim <file>`, stdin, globs, directories, and multi-file explicit lists:

- Entry point: `record_file_ops(enabled, rows: Vec<FileOpRow>, common: FileOpCommon)`
- Spawns ONE background thread per invocation (not one per file)
- Inside the thread: tokenizes rows IN PARALLEL via `rayon into_par_iter` (when counts not already known), then persists SERIALLY to avoid SQLite write contention
- `command_type` is always `CommandType::File` ("file" in the DB)
- Language comes from `Language::as_str()` on `ProcessResult.language`

**Subcommand path** — for `skim cargo test`, `skim git diff`, etc.:

- Entry points: `try_record_command` (text-based, defers tokenization) and `try_record_command_with_counts` (counts already known)
- Both delegate to `record_fire_and_forget` / `record_with_counts` respectively
- Token counting for the text-based variant happens inside the background thread
- `command_type` varies (Test, Build, Git, Lint, etc.)

### Rule 4: FileCounts determines whether the background thread re-reads disk

`FileCounts::Known { raw, compressed }` uses existing whole-input counts from `--show-stats` or the cache. It does not read or count the text again.

`FileCounts::Tokenize { raw, compressed, window }` counts the text on the worker. The worker reads files through `read_source`. It uses `ProcessResult.stdin_raw` for stdin. If a file read fails, the worker skips that row and keeps the other rows.

Full-mode reads with `--max-lines` or `--last-lines` and no token budget record `raw_basis = 'window'`. The worker counts the requested raw lines, with no marker, in `window_raw_tokens`. `raw_tokens` and `--show-stats` still use the whole input. Other file rows use `raw_basis = 'whole'` and a NULL window. Subcommand rows leave both columns NULL.

### Rule 5: Parallel tokenization, serial persist

Inside `record_file_ops`'s background thread: `rows.into_par_iter().filter_map(...)` resolves all counts in parallel (rayon), then opens ONE `AnalyticsDb` connection via `AnalyticsDb::open_default()` and writes all records serially via `db.record(rec)`, followed by a single `db.maybe_prune()`. This is intentional: rayon is safe for read-only BPE tokenization; a single shared connection per batch (not one connection per record) is simpler and avoids SQLite contention. Note: `persist_record` is the OTHER recording path (used by the subcommand path via `record_fire_and_forget`/`record_with_counts`) — do not conflate (Rule 3).

### Rule 6: Cache-dir single source of truth

All cache subsystems (parser cache, hook.log, session sidecars, default analytics.db path) resolve their root through `cache::cache_root` / `cache_root_from`:

- `SKIM_CACHE_DIR` set and not blank → used as-is (no "skim" suffix appended)
- An empty or whitespace-only `SKIM_CACHE_DIR` counts as unset. A non-UTF-8 value is a valid path: do not trim or refuse it.
- Not set → `dirs::cache_dir().join("skim")`: `~/Library/Caches/skim` on macOS, `~/.cache/skim` on Linux. `skim doctor` prints the real paths.

`output/tee.rs` also uses this root (`tee/`), but no production code calls it.

`cache::get_cache_dir` and `hook_log::CacheEnv::resolve_cache_dir` both delegate to `cache_root_from`. The regression test in `cache.rs` (C2, serial-gated) asserts `cache_root() == cmd::resolve_cache_dir()` for both the set and unset cases.

`--clear-cache` clears the parser-cache entries and the old search index data of skim 2.x. It does NOT touch `analytics.db`. Use `skim stats --clear` to wipe analytics data.

The parser cache has limits (`cache/sweep.rs`):

- A sweep removes entries older than 3 days, then the oldest entries until the rest uses at most 500 MB of disk. One sweep reads at most 200,000 names and removes at most 100,000 files.
- It removes only regular files that are direct children with a cache entry name, and it follows no link. `analytics.db`, `tee/` and every other name stay.
- Only a successful `write_cache` looks for a due sweep, one time for each process. A cache hit, a hook call and `--no-cache` do not look.
- The stamp `cache-sweep.stamp` limits the sweeps to one a day over all processes. A missing stamp is only created, so a new cache folder is first swept a day later.
- The sweep is a separate skim process (`--sweep-cache`, hidden) with `arg0` `skim` and `SKIM_CACHE_DIR` set. It prints nothing and records nothing.
- `skim --sweep-cache` sweeps at once, without the stamp. A test uses it on its own `SKIM_CACHE_DIR`.
- A warm `--tokens` read prints no step-down line. A read after a sweep is a cold read, so it prints the line again.

### Rule 7: SKIM_ANALYTICS_DB wins over SKIM_CACHE_DIR for the DB

`analytics_db_path()` uses a nonblank `SKIM_ANALYTICS_DB` in place of `cache::cache_root().join("analytics.db")`. This resolver does not create a folder. `AnalyticsDb::open_default()` creates the parent folder for a write open.

- To isolate all cache state in a sandbox, set `SKIM_CACHE_DIR` and make sure that `SKIM_ANALYTICS_DB` is not set.
- A new `SKIM_CACHE_DIR` starts an empty `analytics.db`. Skim does not move the old file.

## Technical Implementation Patterns

### AnalyticsConfig — read env once at the boundary

`AnalyticsConfig::from_process(cli_disable, session_id)` is called once in `main()` before any thread is spawned and threaded down to all callers. This replaces prior per-call env reads. Tests construct `AnalyticsConfig` directly with controlled values — no env mutation needed.

`SKIM_DISABLE_ANALYTICS` values "1", "true", "yes" (case-insensitive) disable recording. An empty string does NOT disable. `parse_disable_value` is a pure function testable independently.

### session_id resolution priority (in main)

1. Sidecar file (out-of-band, written by the hook rewrite pipeline, found via `session_sidecar::read_session_id`)
2. `SKIM_SESSION_ID` env var
3. `--session-id=VALUE` flag (forward-compat fallback only; OLD hook → NEW binary skew scenario)

The sidecar exists only when the hook runs. For PATH wrappers without the hook, export `SKIM_SESSION_ID` next to the PATH export, so that sub-agents inherit both.

`is_safe_session_id` validates the value: `[a-zA-Z0-9_\-.]`, max 128 chars. Anything else is rejected to prevent command injection.

`session_id` on `TokenSavingsRecord` is nullable (schema v3 `ALTER TABLE … ADD COLUMN session_id TEXT`). Pre-v3 rows have NULL and are excluded from per-session average calculations.

### Schema migrations

Versioned migrations run in ascending `PRAGMA user_version` order: v1 `token_savings`, v2 `analytics_meta`, and v3 `session_id`. The presence reconcile adds missing nullable columns without a version stamp:

| Column list | Columns | Marks in `analytics_meta` |
|---|---|---|
| `DELIVERED_COST_COLUMNS` | `notice_tokens`, `notice_bytes`, `served` | `delivered_series_opened_at`, `delivered_series_reset_at` |
| `RAW_BASIS_COLUMNS` | `raw_basis` (TEXT), `window_raw_tokens` (INTEGER) | `raw_basis_opened_at`, `raw_basis_reset_at` |
| `AGENT_TEXT_COLUMNS` | `run_id`, `caller` (TEXT), `raw_chars`, `view_chars` (INTEGER) | `agent_text_opened_at`, `agent_text_reset_at`, `agent_text_opened_version` |

- `run_id` is one value for each process. `caller` is `claude-code` or NULL (`run_origin.rs`, from `CLAUDE_CODE_CHILD_SESSION`). `raw_chars` counts the window if `raw_basis` is `'window'`. Both counts are set, or both are NULL.
- `agent_text_opened_version` holds `major * 1_000_000 + minor * 1_000 + patch`.

The first reconcile records the open mark. If a rebuild drops a full set, a later reconcile adds its columns and records its reset mark. It cannot restore their values.

- Put a new nullable column in the reconcile, never on the version ladder. The ladder stops at 3.
- Do not stamp a higher `user_version`. Other unmerged branches use the next numbers on the same database file. A stamp makes their migration skip itself, and `persist_record` hides each failed INSERT.
- A table rebuild must carry each column list in its CREATE and in both halves of its INSERT … SELECT. A rebuild that omits a list deletes its values with no error.
- A column that a rebuild adds must be nullable or have a DEFAULT. If not, each INSERT of this build fails with no message.
- Do not refuse a database only because its `user_version` is above 3. Such databases exist and work.
- Before you merge a branch that changes this schema, read the `HAZARD FOR WHOEVER RECONCILES THESE LINEAGES` comment in `analytics/schema.rs`. It also gives the repair for a database at version 4.

### Read-only stats and ledger queries

The dashboard reads through the `AnalyticsStore` trait. Its unit tests use `MockStore` in `cmd/stats.rs`, with no database.

`skim stats` uses `AnalyticsDb::open_read_only()`. It creates no file or folder and sets no database pragma. It runs no migration, prune or cleanup. Only `stats --clear` uses the write open.

The read-only open checks for both `-wal` and `-shm` under a shared database lock. It retries a busy shared lock for about one second. If neither sidecar exists for a closed WAL database, it can read the checkpointed base file as an immutable snapshot. It checks that the file is unchanged and that no sidecars appear. If the snapshot check fails, stats retries the open and report. It prints no part of a rejected report.

Stats shows the empty view at exit 0 if the database is absent, has zero bytes and no sidecars, or has a WAL file but no SHM file at open time. A database that stays locked, a foreign schema, or an SHM file with no WAL file gives one error line and exit 1. Stats gives the same error if all snapshot attempts fail.

`query_ledger_rows` totals saved and lost tokens by command and project. `query_session_ledgers` totals them by session. It skips unsafe IDs and binds each requested ID as a SQL value. Both queries use `window_raw_tokens` for `raw_basis = 'window'` and `raw_tokens` otherwise. The read-only open uses the writer's type check for each basis column that exists. If either basis column is absent, both queries treat both columns as NULL. They exclude full-mode rows with a NULL basis. The report says how many such rows it excludes. The text shows one net for each source (`Ledger.by_source`, `LedgerTotals.net_by_source`); only the JSON has the headline.

JSON v1 prints one line and has no `by_original_cmd` field. `ledger.by_command` includes `tokens_lost`, `expansions` and `passthrough_rows`. `counts` gives `total` and `shown` for each of `command`, `project` and `session`. The JSON aggregates outside `ledger` and `sources` use the whole-input basis. The ledger uses `file/<mode>` for file reads and a safe program word or `(other)` for other rows. The text ledger uses `escape_text` on its labels.

### The three sources of the summary

`analytics/sources.rs` reads them (`SourceReport`), `cmd/stats/sources.rs` prints them. The sources are file reads (`file`), views after a run (`after-run`) and commands (each other type).

- **No text view adds the sources, and none calls the numbers saved.** Write "not sent" and name the text of the comparison. The By tables of the dashboard keep their columns, below the line "Compared with the full text:". The older JSON keys add the sources. `tests/cli_stats_sources.rs` checks this.
- **The rows are facts. The rule is in one pure function**, `agent_text` (`analytics/agent_text.rs`). It gets all rows of one `run_id`, because they are the parts of one output. A change of the rule also applies to stored rows.
- The two numbers of a line cover the same runs. The full text uses `raw_tokens`. The agent text uses `window_raw_tokens` for a window row.
- These rows go to the "Rows without the second number" lines: a NULL `run_id`, a Claude Code run with a missing character count, and a run with more than one source or caller. Nothing guesses.
- If one column of the raw-basis or agent-text list is absent or has another type, each row counts as a row without the second number. An absent `caller` column must not read as "another caller".
- `--since` never cuts a run: the query takes all rows of a run with one row in the period.
- The query sorts by `run_id` in SQL and keeps one run in memory.
- `record_file_ops` writes the rows of one run in one transaction (`record_run`). A part of a run gives a wrong number, because the rows share one limit.
- The recorder reads a source again only if it is a regular file. A second open of a named pipe never ends. A second read that is empty, but was not at first, gives no character count.
- Raw file-tool streams store bytes as tokens on both sides. Their difference is 0, but a size or a percentage over them is wrong. So the summary shows neither.
- The start mark is the later of `agent_text_opened_at` and `agent_text_reset_at`. With no mark, the report names no date.

### The row of an after-run view

After `skim rewrite --hook` sent a view for a `PostToolUse` input, `record_after_run` (`analytics/after_run.rs`) writes one `after-run` row. It holds no command text and no output text.

- It has its own open. Do not use `AnalyticsDb::open`, `open_default` or `persist_record` there: they migrate, change the file and print a cause.
- It writes only to a database that exists and has each additive column with its type (`schema::has_additive_columns`). It waits at most 50 ms for a lock. A failure gives no row and no message.
- Its close runs no checkpoint, so `analytics.db-wal` and `analytics.db-shm` stay until the next normal write.
- Such a row is not in the passthrough rate of the ledger: a view always differs from the raw text.

### Retention and database size

The record paths call `AnalyticsDb::maybe_prune()` to delete rows older than 90 days. The `last_prune` mark in `analytics_meta` limits this scan to once per 24 hours. The stats view preserves rows where the output costs more than the input.

`original_cmd` is truncated to 500 bytes (UTF-8 boundary-safe) before INSERT to bound row size.

### `original_cmd` credential scrubbing (`format_analytics_label`)

`format_analytics_label(family, program, rest)` (`cmd/execution.rs`) is the single gate between a wrapped tool's argv and the `original_cmd` label. Its match arm is `"db" => scrub_db_args(rest)`, `"infra" | "build" | "test" | "pkg" => scrub_infra_args(rest)`, `_ => rest.to_string()` — widened from `db`/`infra`-only so `build` (mvn/gradle/cargo), `test` (cargo/pytest/go test), and `pkg` (npm/pnpm/pip/cargo package ops) are covered.

**HAZARD: `build`/`test`/`pkg` must never route to `scrub_db_args`.** `scrub_db_args`'s `SENSITIVE_FLAGS` contains `-p`, `-u`, `-U`, `-h` and `ATTACHED_PREFIXES` contains `-p`/`-u`/`-U` — DB-family semantics that would mangle `cargo test -p <crate>`, `pytest -p <plugin>`, and `make -p`. Negative-case tests pin this at both layers: `test_format_analytics_label_test_family_preserves_package_selector` / `_preserves_pytest_selectors` at the `format_analytics_label` level, and the broader `test_scrub_infra_args_build_and_test_selectors_unchanged` (`cmd/security.rs`) which pins `-p`, `-u`, `-U`, `-h`, `-k`, and more across build/test shapes.

**`lint` is deliberately still unscrubbed**, pinned by `test_format_analytics_label_lint_is_unscrubbed_by_design`. All 13 lint tools (`biome`, `black`, `dprint`, `eslint`, `gofmt`, `golangci-lint`, `mypy`, `oxlint`, `prettier`, `rubocop`, `ruff`, `rustfmt`, `swiftlint`) were audited and have zero credential-accepting flags.

`scrub_infra_args` (`cmd/security.rs`) now redacts five credential shapes via `classify_infra_token`, each landing on the `<name>=<value>` or space-separated branch:
- `INFRA_SENSITIVE_FLAGS` — gained `--key` (for `cypress run --record --key`), `--auth-token`, `--api-token`, `--registry-token`, `--cert-password`, `--passphrase`. Bare `-k` was deliberately NOT added — `pytest -k <expr>` is a test selector.
- `SENSITIVE_PROPERTY_FRAGMENTS` — substring match (case-insensitive) on `-D<name>=`/`-P<name>=` Java/Gradle property names (`-Dsonar.token=`, `-PmavenCentralPassword=`).
- `SENSITIVE_PROPERTY_NAME_SUFFIXES` (`.key`, `.login`) — dot-anchored suffix match, a DIFFERENT rule from the fragment list and deliberately kept separate: the literal dot lives inside the list entry, so `-Psigning.key=` is redacted while `-Dsonar.projectKey=my-project` is preserved (the byte before `key` in `projectkey` is `t`, not `.`) and `-Dlogin.url=` is preserved (`login.url` does not end with `.login`). Folding `key`/`login` into the fragment list is the exact false-positive regression the separation prevents.
- `NPM_CONFIG_SECRET_SUFFIXES` (`_authtoken`, `:_auth`, `:_password`) — covers npm's config-as-flag form `--//registry/:_authToken=`.
- `is_sensitive_bare_assignment` — a bare `NAME=VALUE` override (`make deploy NPM_TOKEN=xyz`) whose name is a known secret, delegated to `is_sensitive_env_key` (below) rather than re-declaring a third secret-name list.

**Cross-crate note:** `rskim-contract`'s `SENSITIVE_SUFFIXES`/`SENSITIVE_EXACT` could NOT be imported into `cmd::security`, because `rskim-contract` is `optional = true` behind the `proxy` Cargo feature in `crates/rskim/Cargo.toml` (it is unconditional only as a **dev-dependency**, which is why `crates/rskim/tests/contract_secret_list_sync.rs` compiles and cross-checks the two lists at test time). Importing it at the `cmd::security` call site would either make credential scrubbing vanish from default (non-`proxy`) builds or pull tokio/hyper/rustls into the default tree. Instead `cmd::file::env::is_sensitive_key` was promoted from private to `pub(crate)` and `is_sensitive_bare_assignment` delegates to it directly — same crate, no feature gate, no duplicated list (applies ADR-006).

**Still unscrubbed by design, out of scope for `format_analytics_label`:** `crates/rskim/src/main.rs` (~line 1414, single-file path) and `crates/rskim/src/multi.rs` (~line 394, glob/dir batch path) build `original_cmd` directly from `cmd.to_string()` / `format!("skim {}", path.display())` and never call `format_analytics_label` — they carry file paths, not credential-bearing flags, so there is nothing for the gate to scrub.

**Known limitations, documented in code:** both `scrub_db_args` and `scrub_infra_args` join argv then `split_whitespace()` again, so a secret containing a space (`-Dsonar.password=my pass`) leaves its tail (`pass`) in the label; and `scrub_infra_args`'s `-H`/`--header` branch (`RedactAuthHeader`) unconditionally consumes the next token for any literal `-H`, which can over-redact a benign argument on `build`/`test`/`pkg` where `-H` means something else. Both failure directions are the safe one — over-redaction, not leakage.

By Command merges rows by the printed label. The SQL query has no row limit; after the merge, the table shows the top 15 by tokens saved, then by label. File reads use `file/<mode>`, and the dashboard uses only spaces and tabs to split command words. For a known stored family, By Command prints `skim <family> <program>` only if the family word matches and the program is in that family's list. Otherwise a matched family prints `skim <family>`; build, git, log and heatmap have no program list and print only those two words. Above 10,000 distinct labels, the dashboard exits 1 with no report and one error line: `By Command has more than 10000 labels; use skim stats --ledger or skim stats --format json`.

### Read-only session join

`discover` and `stats` share `open_report_db` and `read_snapshot`. The read helper retries a changed closed WAL snapshot and returns `Rows`, `NoData`, or `Error`. `open_sqlite_read_only` opens the analytics and Cursor databases without writes or new sidecar files. Cursor ends the list transaction before it reads values. Each value read checks the listed size limit again. A missing row counts as a skip.

`discover` uses the analytics database for the current run. It queries only valid session IDs from units it read. It queries each ID once, but coverage counts units: `rows in X of Y sessions`. `Y` counts units with a valid ID. `X` counts those units whose ID has rows. Rows can include subagent activity under a parent ID. If the join has no rows or fails, `discover` reports `no skim data`. The error behavior of `stats` does not change.

### `discover` and `learn`: session sources and private output

- `discover` and `learn` read agent sessions through `SessionProvider` (`cmd/session/`). `discover` measures possible savings; `learn` finds error-retry corrections.
- These variables replace the session source of one agent: `SKIM_PROJECTS_DIR` (Claude Code), `SKIM_CODEX_SESSIONS_DIR`, `SKIM_COPILOT_DIR`, `SKIM_CURSOR_DB_PATH`, `SKIM_GEMINI_DIR`, `SKIM_CRUSH_DIR`. They do not select the analytics database.
- `skim agents` reads only `SKIM_PROJECTS_DIR` and `SKIM_CRUSH_DIR` (`cmd/agents/detection.rs`).
- These variables have no effect on `skim init`. The config folder of an agent has its own variable, for example `CLAUDE_CONFIG_DIR`.
- The `discover` report never prints command text, only command labels. Only `--detail files` prints Read paths. Only `--debug` prints session paths, on stderr. `tests/cli_discover_privacy.rs` pins this for each provider.
- `discover --json` prints one line with `version: 2`.

## Error Handling and Recovery

- `persist_record` opens a fresh `AnalyticsDb` connection each time. A failure drops the row and never changes stdout or the exit code: analytics must never crash the main path.
- **A dropped row has a message** (`analytics/unsaved.rs`). `persist_record` and `record_file_ops` keep the first cause with `unsaved::note`. `flush_pending` joins the threads and then prints one stderr line, so the line comes after all output of the command. `SKIM_DEBUG=1` still prints the full error of each run.
  - It shows at most once a day (UTC) for each database path. The stamp is an empty file `skim-stats-<hash>` in `std::env::temp_dir()`, made with `create_new`, which never follows a link. If skim cannot make the stamp, the line shows each time.
  - `skim rewrite --hook` must write nothing to stderr. Its only row is that of an after-run view, and a failed write of it has no message. Do not use `persist_record` in hook mode.
  - A test with a broken database must set `TMPDIR` and `SKIM_ANALYTICS_DB` (`tests/cli_analytics_unsaved.rs`).
- `PENDING_THREADS` mutex: poison-recovered via `into_inner()` in both `register_thread` and `flush_pending`.
- `filter_map` in `record_file_ops` drops rows where `read_source` or `count_tokens` fails — deleted/changed files produce no row, not a panic.
- `savings_percentage` returns 0.0 when `compressed_tokens >= raw_tokens` (expansion rows) — these are valid, not data errors.

## Anti-Patterns

- **Spawning an analytics thread without calling `register_thread`** — the thread handle is dropped immediately, `flush_pending()` never joins it, and short-lived processes exit before the write completes. This was PF-001.
- **Calling `AnalyticsDb::open_default()` directly from integration tests** — it writes to the real developer `analytics.db`. Always use the test harness helpers.
- **Adding a second `cache_root` resolver** — any new subsystem needing the cache dir must call `cache::cache_root` / `get_cache_dir`, not re-read `SKIM_CACHE_DIR` directly. Divergence breaks the cache-dir single-source-of-truth contract: `SKIM_CACHE_DIR` overrides affect some subsystems but not others, silently splitting state across directories.
- **Mixing the two recording paths** — do not call `try_record_command` for file operations or `record_file_ops` for subcommand output. They set different `command_type` values and have different tokenization semantics.
- **Running token counting on the main thread before stdout flush** — any BPE tokenization must happen in the background thread, after output is written.
- **Adding a new wrapper that passes unscrubbed credentials via `original_cmd`** — any wrapper handling git URLs, database connection strings, or API tokens must scrub those values before passing the label to the analytics layer. Use `shared::scrub_credential_url` for URL-form credentials or route the family through `format_analytics_label` with a handler-specific scrub function (see `scrub_db_args`, `scrub_infra_args`). An unredacted credential is written verbatim to `analytics.db` and retained for 90 days.
- **Routing a new `build`/`test`/`pkg` handler's family string to `scrub_db_args` instead of `scrub_infra_args`** — `scrub_db_args`'s `-p`/`-u`/`-U`/`-h` rules are DB-family semantics; on a build/test tool they mangle `cargo test -p <crate>`, `pytest -p <plugin>`, and `make -p`. `format_analytics_label`'s gate is `"db" => scrub_db_args`, `"infra" | "build" | "test" | "pkg" => scrub_infra_args` — a new family belongs on the right side of that match, never the left.
- **Folding a `SENSITIVE_PROPERTY_NAME_SUFFIXES` entry (`.key`, `.login`) into `SENSITIVE_PROPERTY_FRAGMENTS`** — the fragment list matches anywhere in the name; a bare `key` or `login` fragment would swallow `-Dsonar.projectKey=my-project` and `-Dlogin.url=…`, which are not credentials. The two lists are separate on purpose.

## Gotchas

- **`--clear-cache` does NOT clear analytics.db** — it removes only parser-cache entries (`<sha256>.json`) and old search index data. `skim stats --clear` is the analytics wipe command. A future agent adding analytics-adjacent code should not assume `--clear-cache` resets analytics state.
- **`rskim` is bin-only** — scope cargo commands with `--bins` or `--all-targets`. `cargo test -p rskim --lib` fails with "no library targets found". `cargo clippy -p rskim` without `--all-targets` does NOT lint `tests/*.rs` integration tests, silently missing unused-import warnings there.
- **Each `tests/*.rs` file is its own crate** — it needs its own top-level `mod common;` declaration. A `mod common;` placed inside a `#[cfg(test)]` block in one integration test file does NOT make it available to sibling `tests/*.rs` files. This was a real defect encountered during this work.
- **The start of the token counter is a part of each recorded run.** Each skim command is a new process, so the counter must start fast. `cl100k_base` has a ready table in the program file (`crates/rskim-tokens/src/cl100k.rs`, made by `build.rs` from `vocab/`). Do not replace it with a crate that builds its maps at start: `tiktoken-rs` needs about 32 ms. `tests/cl100k_same_counts.rs` compares the counts with `tiktoken-rs`. All database work of one record is about 2 ms and does not depend on the size of the file.
- **`flush_pending()` is synchronous** — it joins all background threads before returning. On a slow network filesystem this could add 200 ms to exit latency. There is no timeout mechanism in stable Rust for JoinHandle; this is accepted as the lesser trade-off.
- **Parallel `cargo test` with analytics enabled** — tests that write to the real analytics.db from multiple threads can cause SQLite busy errors. The 5000 ms `busy_timeout` in `AnalyticsDb::open` mitigates but does not eliminate this on very slow disks.
- **`SKIM_CACHE_DIR` override is used as-is** — no `skim` suffix is appended. `SKIM_CACHE_DIR=/tmp/myskim` puts everything directly in `/tmp/myskim`, NOT `/tmp/myskim/skim`. This differs from the default path where `dirs::cache_dir()` returns e.g. `~/.cache` and we append `skim`.

## Key Files

- `crates/rskim/src/analytics/mod.rs` — all recording logic: `record_file_ops`, `record_fire_and_forget`, `register_thread`, `flush_pending`, `AnalyticsDb`, `AnalyticsConfig`, `FileCounts`, `FileOpRow`, `FileOpCommon`, `RawSource`
- `crates/rskim/src/analytics/schema.rs` — SQLite migrations (v1–v3), column checks and marks
- `crates/rskim/src/analytics/sources.rs`, `crates/rskim/src/cmd/stats/sources.rs` — the totals and the text of the three sources
- `crates/rskim/src/analytics/agent_text.rs` — the rule for the text that the agent would get
- `crates/rskim/src/analytics/after_run.rs` — the row of an after-run view
- `crates/rskim/src/cmd/stats.rs` — stats flags, default dashboard, `--ledger` view and JSON v1
- `crates/rskim/src/cmd/discover/`, `crates/rskim/src/cmd/learn.rs`, `crates/rskim/src/cmd/session/` — session reports and the session sources of each agent
- `crates/rskim/src/cmd/execution.rs` — `format_analytics_label()` (the family-keyed scrub gate: `db` / `infra`+`build`+`test`+`pkg` / unscrubbed `lint`)
- `crates/rskim/src/cmd/security.rs` — `scrub_db_args`, `scrub_infra_args`, `classify_infra_token`, `INFRA_SENSITIVE_FLAGS`, `SENSITIVE_PROPERTY_FRAGMENTS`, `SENSITIVE_PROPERTY_NAME_SUFFIXES`, `NPM_CONFIG_SECRET_SUFFIXES`, `is_sensitive_bare_assignment`
- `crates/rskim/src/cmd/file/env.rs` — `is_sensitive_key()` (`pub(crate)`; canonical secret-name list shared with `cmd::security` and cross-checked against `rskim_contract::log` by `tests/contract_secret_list_sync.rs`)
- `crates/rskim/src/cache.rs` — `cache_root`, `cache_root_from`, `get_cache_dir` (single source of truth for cache-dir resolution)
- `crates/rskim/src/cache/sweep.rs` — the limits of the parser cache, the daily claim and the sweep
- `crates/rskim/src/cmd/hook_log.rs` — `CacheEnv` delegates to `cache_root_from`; hook.log rotation; demonstrates that the cache-dir fix is consistent across subsystems
- `crates/rskim/src/main.rs` — `flush_pending()` call site; `AnalyticsConfig::from_process`; `record_file_analytics` helper; `parse_session_id`; `THREADS_SPAWNED` guard
- `crates/rskim/src/multi.rs` — `MultiFileOptions.analytics_enabled`; bulk `FileOpRow` construction for glob/dir paths; calls `record_file_ops`
- `crates/rskim/src/process.rs` — `ProcessResult.stdin_raw` (buffer for stdin analytics); `ProcessResult.language` / `parse_tier` fields consumed by recording layer
- `crates/rskim/tests/common/mod.rs` — `skim()` (analytics OFF by default), `skim_with_analytics(db)` (isolated DB, analytics ON), `skim_bin()` (std::process callers)

## Related

- ADR-001: net-savings compression guard caps tokenization INPUT at 256 KiB in the output/compression-decision guard — NOT in analytics. Analytics tokenization is bounded instead by the 50 MB `read_source` guard in `process.rs`.
- PF-001 (resolved): plain `skim <file>` analytics was gated on parser-cache-carried token counts; fixed by the `record_file_ops` background recorder with `register_thread`.
- Cache-dir drift (resolved): `SKIM_CACHE_DIR` previously relocated only the parser cache but not `analytics.db`; fixed by routing all subsystems through `cache::cache_root` / `cache_root_from`.
