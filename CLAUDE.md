# CLAUDE.md

Rules for work in this repository. This file holds only what most sessions need. The detail of an area is in its knowledge file (see "Read before you change an area").

**Skim** is a streaming code reader for AI agents, written in Rust on tree-sitter. It keeps structure, signatures and types, and leaves out implementation detail. It also compresses the output of dev tools (tests, builds, linters, git, logs). Install and use: `README.md`, `docs/usage.md`. Internals: `docs/architecture.md`.

**Key principle:** skim is `cat` but smart, not a file compressor. Output goes to stdout. Never write intermediate files.

## Read before you change an area

Read the knowledge file first: `.devflow/features/<name>/KNOWLEDGE.md`. The files are large. List the headings, then read the sections you need. When you change a behavior, update its knowledge file in the same PR: no compiler checks these files.

| Area | Knowledge file |
|---|---|
| `skim init`, `doctor`, hooks, rewrite engine, PATH wrappers, after-run view, agent config folders | `hook-binary-pinning` |
| Git and file wrappers, `cmd/infra`, `cmd/db`, raw or compressed output, `SKIM_PASSTHROUGH`, stderr notices | `file-wrapper-fidelity` |
| Parsers of build, test, lint and package tools (`cmd/build`, `cmd/test`, `cmd/lint`, `cmd/pkg`), failed runs, exit codes of a child, rewrite rules, `--via-npx` | `build-parsers` |
| `skim search` (`cmd/search/`), `cmd/safe_fs.rs` | `cmd-search` |
| `skim graph` (`cmd/graph/`) | `cmd-graph` |
| Search scoreboard, oracles, corpus pins | `search-scoreboard`, `crates/rskim-bench/scoreboard/README.md` |
| `skim heatmap` | `heatmap` |
| Default output limit, `--max-lines`, `--last-lines`, elision markers | `default-view-bound` |
| `--tokens`, reads of more than one file | `tokens-run-budget` |
| `--symbol`, Markdown sections, declaration rules | `symbol-read` |
| Analytics database, `skim stats`, `discover`, `learn`, cache folder | `analytics` |

## Crates

- `rskim-core`: pure transform library. No I/O.
- `rskim`: the `skim` binary. It has no `src/lib.rs`.
- `rskim-compress`, `rskim-llm`, `rskim-contract`, `rskim-tokens`: log compression, transcript parser, byte-faithful contract, token counts.
- `rskim-proxy`: HTTP proxy. It is on hold and not in release binaries.
- `rskim-bench`, `rskim-oracle`, `rskim-research`: the search scoreboard, its ground truth and its corpora. `rskim-oracle` must not depend on another `rskim-*` crate; a test checks its manifest.

`Language::transform_source()` in `rskim-core/src/types.rs` selects the parser: tree-sitter for code and Markdown, serde for JSON, YAML and TOML. Do not add special cases for a language elsewhere.

## Commands

```bash
cargo build --release -p rskim                         # then run ./target/release/skim
cargo nextest run -p <crate> -j 4                      # tests of one crate (not rskim, see below)
cargo test -p <crate> --doc                            # doctests (nextest does not run them)
cargo test -p rskim --bins                             # unit tests of the binary ("--lib" is an error)
cargo clippy -p <crate> --all-targets -- -D warnings   # without --all-targets, test code is not checked
cargo fmt --all --check
cargo run -p rskim-bench --bin scoreboard -- check --skim-bin target/release/skim   # search gate; do the release build first
```

- **Test your own build by path** (`./target/release/skim`). A bare `skim` on `$PATH` can come from a different clone.
- **Two or more heavy builds at once can use all memory and restart the machine.** Never run two release builds at the same time, also not in two clones.
- Agents use `-p <crate>`. They never use `--workspace` or `--all-features`. CI runs the full suite.
- Agents never run all tests of `rskim`, with `cargo test -p rskim` or with `cargo nextest run -p rskim`: `cli_test_cargo`, `cli_build` and `cli_e2e_build_parsers` start cargo again. Use `--bins`, or `--test <name>` with another file.
- For code behind the `proxy` feature, add `--features proxy` to the clippy command. Without it, that code is not checked.
- CI uses the Rust version in `.github/actions/setup-rust/action.yml`. A newer or older local clippy can give a different result.

## Rules for output

Each rule prevents an answer that looks right but is wrong.

- **Compress, never truncate.** A wrapper can write the output in a different form, but it never shows less than the raw tool without a marker. A necessary limit uses `output::elision_marker`, with exact counts and the `SKIM_PASSTHROUGH=1` hint.
- **No growth.** If the compressed view is not smaller than the raw output, serve the raw output. "Raw" is the output of the command that the user typed, not of a command with flags that skim added. Exception: `env` and `printenv` always give the masked view.
- **A failed run must show its cause.** Show a summary only if the parser proves that it holds each cause. In all other cases, print the text of the tool. Never report a failed check as OK.
- **Exit codes.** Wrapped build, test and lint tools and `skim git` give the exit code of the child, so `2`, `101` or `128` can come from the tool. Skim itself uses `0` success, `1` error, `2` parse error, `3` unsupported language. `skim search` and `skim graph` use `0` match, `1` no match, `2` error, `141` when the reader closed the pipe. A signal kill is never `0`: convert a child status only with `exit_code_from_status`.
- **Stderr notices have two classes.** If the reader sees less than the raw output, or something different, the notice is unconditional. If nothing is lost (a fallback to raw), it shows only with `SKIM_DEBUG=1`. Do not mix the classes.
- **Write a notice before the content that it describes.** An agent can show only the start of a long output. `tests/cli_notice_first.rs` checks the order.
- **Machine-readable output stays byte-exact** (`git --porcelain`, `--stat`, `-z`, `git show REV:PATH`, a redirect to a file from the hook or a wrapper). When you are not sure, serve raw. A typed `skim … > file` saves the view of skim: this is correct.
- **Add a new pipe consumer that needs exact bytes to `BYTE_EXACT_PIPE_CONSUMERS`** (`cmd/rewrite/compound.rs`). A missing one loses bytes with no message. Do not add a reader such as `cat`, `head` or `nl`: the comment there gives the reason.
- **The `env` and `printenv` handlers mask credentials on each path**, also with `SKIM_PASSTHROUGH=1`. Do not remove one of the guards because another one exists. A command that skim does not get (hook off, most pipelines) is not masked.
- **A rewrite keeps the command exactly, or skim does not rewrite it.** It must never drop a flag, change the meaning, or avoid the user's own ask and deny rules.

## Limits and stored data

- A default read stays below 29,000 characters: stdout plus its notice, for each destination. `within_output_limit` in `output/mod.rs` is the only check.
- `--max-lines N` and `--last-lines N` print at most N lines, marker included. Only `N=1` prints two.
- Add a new nullable analytics column in `reconcile_additive_columns` (`analytics/schema.rs`). Never set a higher `user_version` for it: other branches use the next numbers on the same database. Their migration then does not run, and skim saves no data and prints no error.
- Resolve each cache path with `cache::cache_root`. Do not read `SKIM_CACHE_DIR` in a second place.

## Three ways that skim gets a command

They share the output handlers, but not the code before them. A test of one does not cover another. Name the one that your test uses, and cover each one that your change can affect.

1. **Rewrite engine** (the hook before a command, and `skim rewrite`): changes the command text before it runs. In hook mode, only a Claude Code Bash call gets a changed command. It never sees the output. In hook mode, never write to stderr. Use `hook.log`.
2. **PATH wrappers** (`skim init --wrappers`): skim runs as the tool, by `argv[0]`. No text changes. It compresses only when stdout is a terminal or a pipe.
3. **After-run hook** (Claude Code, auto mode only): changes the captured output of a command that ran. It starts no process. It opens no file, except an analytics database that exists, for one row after its answer.

## Tests

- **A test that starts `skim init`, `init --uninstall`, `doctor` or `rewrite --hook` must use `common::skim_sandboxed`** (`crates/rskim/tests/common/mod.rs`). Without it, the test changes the real home folder or the git hooks of this clone. The helper sets the environment and the current folder. Environment variables alone are not sufficient.
- `common::skim()` does not move the cache or the database. A test of `stats --clear` or `--clear-cache` must set its own paths, or it deletes real data.
- A new environment variable that the binary reads goes into one of the sandbox tables in that file. A test fails if it is missing.
- Do not export `SKIM_PASSTHROUGH` for a test run. It makes compression tests fail.
- CI runs the tests with nextest: each test is its own process, and `#[serial]` has no effect between two tests. A test that must run alone needs an override in `.config/nextest.toml`.
- Fixtures are in `tests/fixtures/<language>/`.
- Targets: parse and transform below 50 ms for 1,000 lines, start below 10 ms. Run `cargo bench` for a change in the hot path (`rskim-core`).

## Search quality gate

The CI job `Search Scoreboard` must be green for a PR that touches `cmd/search/`, `cmd/graph/`, `rskim-core` or a file in the `SEARCH_PATHS` filter of `ci.yml`. The scoreboard README has a copy of the filter. Keep the two identical. If `cmd/search/` or `cmd/graph/` gets a `crate::` import from another `rskim` file, add that path to both.

- Fix an unexpected HARD failure, or file a ticket and add an `[[xfail]]` entry with its number. Never use a placeholder.
- Each ratchet move, in either direction, needs a new bless. A regression also needs `--accept-regression "<reason>"`.
- The gate does not check the text layout, the notices or a new flag. Test these by hand against `git grep` and the raw files.

## Environment variables

- `SKIM_PASSTHROUGH=1`: gives raw output. Exceptions are in `file-wrapper-fidelity`.
- `SKIM_DEBUG=1`: shows the notices about a fallback without loss.
- `SKIM_CACHE_DIR`: moves the cache and the default `analytics.db`. To isolate the cache and analytics of a manual run, set it and unset `SKIM_ANALYTICS_DB`. The default is `~/Library/Caches/skim` on macOS and `~/.cache/skim` on Linux. `skim doctor` shows the paths in use.
- **`SKIM_CACHE_DIR` does not isolate `skim init` or `init --uninstall`.** They change the agent config in the home folder and the git hooks of the current repo. Run them by hand only from an empty scratch folder outside each git repo, with `env -i PATH="$PATH" HOME=<scratch folder>`.

## Scope

Skim does no syntax highlighting, linting, type checks or LSP features. Modes are set with CLI flags only. There is no `.skimrc`. Incomplete code must still give output (tree-sitter error nodes).

## Other tasks

- **Add a language:** `docs/development.md`, "Adding New Languages".
- **Release:** `.release/RELEASE-FLOW.md` and `./scripts/release-prep.sh <version>`. A pushed tag `vX.Y.Z` publishes to all channels.
- **ADR and PF numbers** in source comments are from an older list than the decisions ledger of devflow. Equal numbers do not mean the same entry. Do not look up one in the other, and do not renumber or delete them. `ADR-`, `SEARCH-ADR-` and `L3-ADR-` are three separate lists.
