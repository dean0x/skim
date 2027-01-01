---
feature: heatmap
name: Git-history heatmap and file cards
description: "Use when you change skim heatmap noise rules, coupling confidence, file cards and partner order, card failure lines, hotspot score, renames or the JSON view. Keywords: heatmap, noise.rs, confidence, card."
category: domain-knowledge
directories: [crates/rskim/src/cmd/heatmap/, crates/rskim/tests/cli_heatmap.rs]
created: 2026-12-11
updated: 2027-01-01
---

# Git-history heatmap and file cards

## Rules

- **KB-INV-1** The noise rules live in `noise.rs`: the support minimums, the fix-risk lift against the base rate, the bus-factor gate, the insight thresholds, the path classes and `COUPLING_MAX_FILES`. One exception: the card owner minimum `MIN_OWNERS` is in `card.rs`. Path excludes stay in `excludes.rs`. Views and the insight engine call `noise.rs` and keep no copy.
- **KB-INV-2** Confidence(A -> B) is the sum of 1/sqrt(n) over the commits of A that also touch B, divided by the sum of 1/sqrt(n) over all commits of A. Here n is the file count of the commit. Support is the plain count of shared commits.
- **KB-INV-3** A commit with more than `COUPLING_MAX_FILES` files after excludes counts in neither sum and not in the support. `compute_coupling` counts these commits for one warning line. A single-file commit still counts in the denominator of its file.
- **KB-INV-4** A card shows confidence(card file -> partner). It reads the blast radius of the card file. A card counts no pairs itself.
- **KB-INV-5** `partner_order` sorts test files first, then confidence desc, support desc, path asc. The text header is `partners, tests first (confidence, shared commits):`. `output.rs` and `tests/cli_heatmap.rs` use this exact string.
- **KB-INV-6** Hotspot score is commits in the window x text lines at HEAD (`FileMetrics::score`, saturating). Order is score desc, commits desc, path asc. Without HEAD data the lines are zero, the rank is by commits, and one warning says so.
- **KB-INV-7** History joins across the renames that `git log -M` reports. The alias table applies after all rows of a commit use their old state.
- **KB-INV-8** JSON is version 2 (`JSON_VERSION` in `view.rs`). Each kind of warning adds at most one line (`WARNING_KINDS`). `files[]` has the hotspot cap and no support minimum.
- **KB-INV-9** A run with several file arguments builds one card for each valid file. A failed path does not stop the other cards. Skim writes one stderr line for each distinct failed path, with the full path, in argument order, before any card or stop line.
- **KB-INV-10** A run with at least one failed path exits 1, also when other cards print. If the files select two repositories, skim exits 1 and prints no card.
- **KB-INV-11** Git error text in a failure or stop line is the first line only. `git_detail` filters it for the terminal and cuts it to `CARD_TEXT_MAX_CHARS`.
- **KB-INV-12** An error can end with `; run: COMMAND` (`suggest.rs`). Skim prints the command only after `parse_args` accepts it and the paths pass a check. The text comes from `output::shell_command`. The `card_errors` messages in JSON hold no command.
- **KB-INV-12** Heatmap writes to stderr through `note` only. A closed stderr must not change the exit code. `test_heatmap_stderr_source_contract` bans `eprintln!` in the production code of every module.
- **KB-INV-13** `--diff` does not keep default-excluded files, unlike a card. `warn_missing_targets` in `mod.rs` gives each absent `--diff` file one reason, in this order: "not found in git history", "left out by the default excludes (--no-exclude turns them off)", "left out by --exclude". It asks `Excludes::excluded_by` first, so "not found in git history" means a true miss only (#713). The hint does not promise a row: with `--no-exclude`, a file with no commit in the window is then "not found". Each reason is its own warning kind (`WARNING_KINDS` = 10). Tests: `test_warn_missing_targets_gives_one_warning_per_reason` in `mod.rs`; `test_heatmap_diff_names_a_default_excluded_changelog_and_no_exclude_counts_it` and `test_heatmap_diff_calls_a_file_outside_the_window_not_found` in `cli_heatmap.rs`.
- **KB-INV-14** `compute_encapsulation` counts a commit as cross-boundary only if it changes the code of two or more modules. Code is a file that is not `is_test_path`, `is_non_code_path` or `is_package_file`. A release changes only the version in each package file, so a package file is no sign at all: a commit that changes only the package file of a module is not in the total of that module. Without this, releases raise the percent (`rskim-llm` had 94% of 33 commits, but only 2 change more than the package file). `MODULE_MIN_COMMITS` applies to the total that is left. The price: two packages that change together only in their package files get no encapsulation finding. A module that the commit touches only with tests or docs keeps the commit in its total, and the commit is not cross-boundary for it. `--include-docs` does not change this count. Tests: `test_encapsulation_does_not_count_a_test_or_doc_file_as_another_module`, `test_encapsulation_does_not_count_a_commit_for_a_module_with_only_its_package_file`, `test_encapsulation_releases_do_not_lift_a_module_over_the_minimum` and the two `test_encapsulation_keeps_two_code_modules_*` tests in `metrics.rs`; `test_heatmap_insights_do_not_blame_a_folder_for_its_tests_and_docs` and `test_heatmap_insights_do_not_blame_packages_for_release_commits` in `cli_heatmap.rs`.
- **KB-AP-1** Do not add a filter, a threshold or a minimum outside `noise.rs` (the card-only `MIN_OWNERS` is the one existing exception). A copy in a view drifts from the insight engine and the card.
- **KB-AP-2** Do not make the denominator of a confidence count commits that the numerator skips. A large commit must leave both sums, or the confidence falls without a cause.
- **KB-AP-3** Do not write that the default coupling view and a card show the same number. The graph edge keeps the higher confidence of the two directions. The card keeps the direction from its own file.
- **KB-AP-4** Do not stop a multi-file run at the first failed path. Do not print one line for each argument spelling of the same path.
- **KB-AP-5** Do not change the partner header or the order text in one place only. Update `args.rs` help, `docs/usage.md`, `README.md` and the tests together.
- **KB-AP-6** Do not repeat the `--map` budget here. `tokens-run-budget` owns the planner, the trailer and the budget rules.

## Overview

`skim heatmap` reads `git log` for a window, computes six metrics per file or module, and prints a short ranked view. Other outputs are `--detail SECTION`, `--insights`, a token-bounded `--map` and one "before you edit" card for each file argument.

The pipeline has four layers. `git_source.rs` does the Git calls and parses the log. `metrics.rs` computes churn, coupling, stability, authors, fix risk and encapsulation. `view.rs` and `insights.rs` rank and gate rows with `noise.rs`. `output.rs` and `card.rs` render text and JSON. `mod.rs` joins them.

## Data flow

1. `args.rs` parses flags in a table. `window.rs` resolves `--since` and `--window` (the default is a dual window) into one `since` epoch; `--last N` gives a commit count.
2. `git_source.rs` runs `git log` with `--no-merges`, `--raw`, `--numstat` and `-M` and `--literal-pathspecs`. A record that does not pair its raw and numstat rows counts in a "Skipped" warning.
3. `prepare_steps` in `mod.rs` checks card targets against the HEAD tree, then drops excluded paths from every commit (`excludes.rs`). A card target that only a default exclude matches reads a second commit set that keeps it. `--exclude` still wins.
4. `compute_with_named` runs the metrics in parallel. `keep_at_head` fills `lines` from the HEAD tree and drops paths that are not regular text files at HEAD. It also drops each module that holds no HEAD path of any kind (`test_heatmap_modules_omit_a_folder_with_no_file_at_head`). A card target stays until its card exists, and a card run keeps the modules of its targets.
5. `view::build_view` gates and sorts the rows. `output.rs` renders. File arguments scope the result after the full metric run, so a target keeps partners outside the scope.

## Noise rules (`noise.rs`)

- Constants: `MIN_FILE_SUPPORT` (fix risk and bus factor), `MIN_PAIR_SUPPORT` (coupling), `MODULE_MIN_COMMITS`, `MIN_WINDOW_AUTHORS`, `BUS_FACTOR_TOP_SHARE_PCT`, `COUPLING_MAX_FILES`. The insight thresholds are there too.
- `passes_lift` needs support at the minimum, a base rate that is not 0% or 100%, and a Wilson lower bound (z = 1.96) of the file fix rate above the base rate. A degenerate base rate gives one reason line and no rows.
- `passes_bus_gate` needs enough authors in the window, enough commits of the file and a top share above the limit.
- Path classes: `is_test_path`, `is_package_file`, `is_doc_path`, `is_non_code_path`. `is_package_file` also gives the package roots of `ModuleRoots`. The partner order of a card and the encapsulation use `is_test_path`. `--include-docs` turns the non-code filter off. The coupling view keeps code-to-code pairs only.
- `COUPLING_MAX_FILES` is pinned by `test_coupling_large_commit_excluded_from_pairs` and `test_coupling_commit_at_cap_is_paired` in `metrics.rs`.
- Fix-commit detection (`FIX_KEYWORDS` in `metrics.rs`) is a classifier, not a gate. The gates that use it are in `noise.rs`.

## Coupling and confidence

`compute_coupling` skips each commit above the cap. Each commit within the cap adds 1/sqrt(n) once to the total of each of its files (also a single-file commit), and to each ordered pair of its files. A pair enters the blast radius of A when its confidence reaches `--coupling-threshold` and its support reaches `MIN_PAIR_SUPPORT`. Each radius sorts by confidence desc, support desc, path asc. Edges sort by confidence desc, support desc, then both paths.

`mod.rs` turns `large_commits_skipped` into one warning. For a card run, `scope_coupling_warning` keeps the global count and adds the touch count of each shown file. It omits the line when no shown file has a touch.

`--help` has a CONFIDENCE section with the same formula in plain words. `test_heatmap_help_defines_confidence_and_partner_order` (tests/cli_heatmap.rs) pins the section, and the `args.rs` unit test `test_help_confidence_names_the_large_commit_cap` links the cap in the help to `COUPLING_MAX_FILES`. The help does not compute the formula, so a change of the formula needs a manual help edit. `docs/usage.md` states it in the card section.

## Cards (`card.rs`)

- `normalise_target` maps an argument to a repo-relative path by text. `./x`, an absolute path and a cwd-relative path give the same card.
- `check_targets` refuses a folder and a path that has no commit in HEAD history. A near tracked path can give one "did you mean" hint. A shallow clone lets uncertain paths pass.
- `card_source` in `mod.rs` finds the repository of each file. Git runs once for each folder. All files must be in one repository.
- `build_cards` makes the first `caps.cards` cards in argument order. A card has owners (only with two or more authors), partners, and fix commits newest first. Strings from the repository go through `sanitize`, so text and JSON agree.
- The card text uses `CARD_TEXT_MAX_CHARS`. Caps for owners, partners and fix commits are in `view.rs`.

## Failed paths

`FailedPaths` is a map from an absolute lexical path to one `CardFailure`. The lowest argument index wins, so two spellings of one path give one line. `prepare_commits` sorts the failures by index and writes `skim heatmap: {error}` for each, before any stop line. JSON adds `card_errors` after `cards`. `run_with_source` returns failure when the list has any entry. When every path fails, or two repositories are selected, no card prints.

Tests are in the "mixed" and "each single card error" groups of `tests/cli_heatmap.rs`, and `test_heatmap_cards_from_two_repos_exit_1_with_no_card`.

## Anti-Patterns

**KB-AP-1.** `view.rs` and `insights.rs` call `noise::passes_lift`, `passes_bus_gate` and `is_doc_path`; `output.rs` only renders. A new rule goes into `noise.rs` first, with a unit test there. If a view keeps its own check, the default view, `--insights` and the card can disagree on the same file.

**KB-AP-2.** The cap check uses the file count after excludes (`is_large_commit`). A commit is large for coupling only. It still counts for churn, authors and fix risk.

**KB-AP-3.** `graph_edges` keeps the larger confidence of the two directions for the edge. The default coupling rows and the insight warning (`COUPLING_WARNING`) use that edge. A card partner uses the direction from the card file. Both are correct. Do not "fix" one to match the other.

**KB-AP-4.** The failure map keys on the absolute path, not on the typed text. A test (`test_heatmap_mixed_git_dir_root_spellings_give_one_line`) pins one line for several spellings. JSON keeps the first failed spelling.

**KB-AP-5.** The same header string is in `output.rs` (two places), `docs/usage.md` and the golden strings in `tests/cli_heatmap.rs`. `README.md` and the card help text in `args.rs` name only the order ("tests first, then by confidence").

**KB-AP-6.** The `--map` planner, the `[skim] S of T files` trailer and the token counter belong to `tokens-run-budget`. This KB covers only what the map reads from the heatmap result.

## Gotchas

**KB-INV-3.** The wording "commits with more than N files count in neither sum" is about coupling only. A large commit that touches a card file still counts in that card commit total.

**KB-INV-6.** A binary file at HEAD, a deleted file and a non-regular entry stay out of the ranked lists, and the hotspot summary counts them. A card can still show the history of such a path. Hotspot rows carry `lines` and `score`.

**KB-INV-7.** A newly created path has no history under that name, and a rename with no line change adds no file change. A rename cycle resolves in one pass. Tests: `test_rename_cycle_resolves_to_one_path_in_one_pass` and `test_rename_follows_only_the_new_file_after_path_reuse` in `git_source.rs`.

**KB-INV-8.** `files[]` is never filtered by support. The `insufficient_data` marker shows that a row is below the minimum.

**KB-INV-9.** A path with default excludes (for example a lock file or `CHANGELOG.md`) still gives a card when the reader names it. Only `--exclude` removes it. A card of a file outside the window prints "not in history window".

**KB-INV-10.** `card_source` runs before `--diff` and the window code. With `GIT_DIR` or `GIT_WORK_TREE` set, or a cwd that is not UTF-8, the cwd repository is the only one.

**KB-INV-11.** Stop lines for a failed `git log` call and for a root check carry the first line of Git stderr only. A longer text from Git stays out of the terminal.

## Key Files

- `crates/rskim/src/cmd/heatmap/noise.rs`: every gate, threshold and path class.
- `crates/rskim/src/cmd/heatmap/excludes.rs`: `DEFAULT_EXCLUDES`, `Excludes`, `ExcludeReason`.
- `crates/rskim/src/cmd/heatmap/metrics.rs`: `compute_coupling`, `is_large_commit`, fix detection, module roots.
- `crates/rskim/src/cmd/heatmap/card.rs`: `build_cards`, `partner_order`, `check_targets`, `TargetError`, `CardFailure`, `git_detail`.
- `crates/rskim/src/cmd/heatmap/suggest.rs`: `usage_command` (flag errors) and `card_commands` (refused paths).
- `crates/rskim/src/cmd/heatmap/mod.rs`: `card_source`, `prepare_steps`, `prepare_commits`, `keep_at_head`, `run_with_source`.
- `crates/rskim/src/cmd/heatmap/git_source.rs`: the git calls, `build_git_log_args`, the log parser and the rename alias table.
- `crates/rskim/src/cmd/heatmap/view.rs`: `build_view`, row orders, caps, `JSON_VERSION`.
- `crates/rskim/src/cmd/heatmap/insights.rs`, `output.rs`, `types.rs`, `window.rs`, `args.rs`: insights, renderers, shared types, window rules, flags and help.
- `crates/rskim/src/cmd/heatmap/map.rs`, `symbols.rs`: the `--map` renderer and the bounded symbol reads from HEAD.
- `crates/rskim/tests/cli_heatmap.rs`: the end-to-end tests. Sections: noise and metrics, cards, mixed runs.
- `docs/usage.md` (heatmap section), `README.md` (Codebase Heatmap): user text. Keep both in step with the code.

## Related

- Feature knowledge: `tokens-run-budget` (the `--map` token budget and trailer), `symbol-read` (declaration rules that `--map` symbols use), `cmd-graph` (a separate call graph; it does not use heatmap data).
- Source: `crates/rskim/src/cmd/heatmap/noise.rs`, `crates/rskim/src/cmd/heatmap/card.rs`, `docs/usage.md`.
