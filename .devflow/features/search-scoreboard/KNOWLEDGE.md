---
feature: search-scoreboard
name: Search scoreboard (quality gate) and the role oracle
description: "Use when you run the search gate or rivals report, freeze search or graph answers, change an oracle or pin, or bless results. Keywords: scoreboard, impact NAME, graph.path_valid, lookup.def_text, HARD, RATCHET."
category: domain-knowledge
directories: [crates/rskim-bench/src/scoreboard/, crates/rskim-bench/src/bin/scoreboard.rs, crates/rskim-bench/src/rivals/, crates/rskim-bench/src/bin/rivals.rs, crates/rskim-bench/scoreboard/, crates/rskim-bench/tests/scoreboard.rs, crates/rskim-oracle/, crates/rskim-research/src/clone.rs, .github/workflows/ci.yml, .github/workflows/rivals.yml]
referencedFiles:
  - crates/rskim-bench/src/scoreboard/pipeline.rs
  - crates/rskim-bench/src/scoreboard/runner.rs
  - crates/rskim-bench/src/scoreboard/metrics.rs
  - crates/rskim-bench/src/scoreboard/gate.rs
  - crates/rskim-bench/src/scoreboard/baseline.rs
  - crates/rskim-bench/src/scoreboard/golden.rs
  - crates/rskim-bench/src/scoreboard/graph.rs
  - crates/rskim-bench/src/scoreboard/universe.rs
  - crates/rskim-bench/src/scoreboard/oracle.rs
  - crates/rskim-bench/src/scoreboard/types.rs
  - crates/rskim-bench/src/scoreboard/golden_gen.rs
  - crates/rskim-oracle/src/roles.rs
  - crates/rskim-oracle/src/structural.rs
  - crates/rskim-oracle/src/imports.rs
  - crates/rskim-oracle/tests/independence.rs
  - crates/rskim-bench/tests/independence.rs
  - crates/rskim-bench/tests/cycles_census.rs
  - crates/rskim-bench/scoreboard/known_failures.toml
  - crates/rskim-research/src/clone.rs
  - crates/rskim-bench/src/bin/rivals.rs
  - crates/rskim-bench/src/rivals/pipeline.rs
  - crates/rskim-bench/src/rivals/sandbox/clone_guard.rs
  - .github/workflows/ci.yml
  - .github/workflows/rivals.yml
created: 2026-09-25
updated: 2026-12-29
---

# Search scoreboard (quality gate) and the role oracle

## Overview

The scoreboard (#203) is the **required merge gate for search PRs**, the `Search Scoreboard` job in
`.github/workflows/ci.yml`. It runs the **release `skim` binary as a subprocess** against four pinned full-history
corpora (skim, ripgrep, flask, zod; the pins are in `corpora.toml`, never the live tree), checks every answer against
oracles that share no code with skim's search code, and compares ranking with naive baselines. It replaced the manual
dog-food campaign as the standing gate. Manual dog-food remains only where the scoreboard is blind:

- the text layout of the labelled view, the word view, graph results and notices. Lookup and graph runs check JSON and the exit code.
  Lookup runs do not measure tokens per call. Graded concepts do, for the `--def --tokens 1500` call and for search plus `--symbol`;
- role precision outside the frozen names (`refs.call_precision` covers the `[[refs]]` names only; `roles.precision.*`
  covers the `[[refs]]` and `[[clash]]` names only);
- call assignment outside the frozen `[[clash]]` entries (`clash.split_right` checks assigned calls; `clash.split_assigned` counts assigned frozen calls);
- the word-view `called_definitions` block. No check reads it; the links are by name, not resolved;
- latency (INFO), a corpus outside the four, and any new query flag until it has golden entries.

The runbook is `crates/rskim-bench/scoreboard/README.md`. This file covers what it does not spell out: how the pieces
couple across the crates, which invariant is enforced where, and the traps.

The `rivals` module and `rivals` bin use the optional `rivals` feature. They produce an INFO report, not a merge gate.
The fff arm uses stdio MCP for lookup and multi-location only. The report omits its unsupported trials and templates.
The runbook is `crates/rskim-bench/scoreboard/rivals/README.md`.
The fresh-clone check verifies the Git config, origin, hooks and object paths before in-clone Git commands run.
It applies to new and reused clones. The clone guard verifies the tree and control digests again before report publication.

## Rules

- **KB-INV-1** Nothing on the scoring path imports skim code. `rskim-bench` depends on `rskim-research` and
  `rskim-oracle` only. Where an oracle must agree with skim it keeps its own copy with a citation, so a policy change
  on skim's side shows up as a scoreboard diff. `crates/rskim-bench/tests/independence.rs` fails the build when the
  manifest of `rskim-bench` names another `rskim-*` crate, or the manifest of `rskim-research` names any (`rskim-bench`
  may name itself, for its `test-utils` dev-dependency).
- **KB-INV-2** Freeze answers from the pinned source, never from skim's output. Use a hand read for lookup ranges and
  `git grep -nw` plus a hand read for whole-word sites. CI never regenerates the answers.
- **KB-INV-3** `rskim-oracle` has no `rskim-*`, `path` or `git` dependency, no `build.rs`, no `include!` and no
  `#[path]` that leaves its directory. `tests/independence.rs` fails the build otherwise.
- **KB-INV-4** Every report, baseline and oracle-answer map is a `BTreeMap` or a struct, never a `HashMap`. The
  workspace `serde_json` has `preserve_order`, so a hash map would break byte-stable reports.
- **KB-INV-5** A check whose data the page does not state fails. It never passes by default.
- **KB-INV-6** Keep the two copies of `SEARCH_PATHS` identical: the `changes` job in `ci.yml` and the scoreboard README "CI" section. The filter includes search and graph.
- **KB-INV-7** Rivals never writes golden files, the known-failures ledger or the baseline. It uses a separate clone folder, `.bench-corpus/rivals`.
- **KB-INV-8** Keep frozen `complete` and `exit` on `GraphEntry`, not on its answer. Reject a missing or non-boolean `complete`, not a valid `false`.
- **KB-INV-9** Keep graph samples out of search ratchets. Path contributes only graph parse costs. Impact and cycles contribute only to their own ratchets.
- **KB-INV-10** Freeze impact by site, not by line. Confirm the site role and holder with the independent oracle.
- **KB-INV-11** Grade cycles by directed pair and kind set. A group kind union or a single example cannot replace its pair records.
- **KB-AP-1** Do not bless without reading the failure. "Bless required" means look. A vague `--accept-regression`
  leaves a permanent, unhelpful `accepted_regressions[]` record.
- **KB-AP-2** Do not ledger a failure without a filed ticket or with guessed ids. Copy the exact ids from `report.json`.
- **KB-AP-3** Do not derive golden data from skim's output.
- **KB-AP-4** Use `git_output_with_timeout` for scoreboard captures. Use `output_with_timeout_capped` for rivals
  and fetch captures without an input exchange. For fff, use `exchange_with_timeout_capped`. Close stdin after
  the complete call reply, then drain the streams and check the full capture. On a timeout or output cap hit,
  kill the process group, not only the direct child.

## Business Context

- **Why it exists.** Dog-food rounds give only negative evidence, never "done". The scoreboard measures what the
  shipped CLI returns: the same binary, the same flags and the same exit codes an agent sees.
- **What "passing" means.** Every HARD outcome is PASS or ledgered XFAIL, and nothing differs from the blessed
  `baseline.json` (RATCHET values, HARD states, pins, golden digests, corpus set). It does **not** mean skim beats the
  baselines: "beats baseline" is INFO.
- **Ratchets, not targets.** RATCHET values compare with blessed *measured* values, never with the "bar" column.
- **Green is not merge authorization** outside the standing authorization the owner gave for the #540 phase PRs.

## Core Business Rules

### Three check classes

| Class | Scope | Tolerance | Where defined |
|---|---|---|---|
| HARD | golden entry × check (`CheckId::ALL`) | 0; only a ledger entry excuses a failure | `types.rs` `CheckId`, `metrics.rs` `PlannedQuery::checks` |
| RATCHET | per corpus + aggregate | exact after `round4`; `bytes.text_*` and `bytes.first_correct_*` ±3% **relative to the baseline value** | `metrics.rs` `RATCHET_METRICS`, `compare_ratchet` |
| INFO | latency, beats-baseline, `bytes.rgw_*` and `bytes.first_relevant_median` (`info.reference` of each corpus) | never gated, not in `baseline.json` | `report.rs`, `metrics.rs` `reference_values` |

Which HARD checks run on an entry is decided in one place, `PlannedQuery::checks` (the ledger is validated against the
same plan, so a ledger entry can never name a check that does not run):

- `lexical.recall`, `.precision`, `.silent_fn` compare the full rows of skim's full list (`ResultRow::holds_each_word`:
  `words_matched` = `words_total`) with the regex oracle's files that hold every counted word of the query (an AND set).
  Only full rows give `occurrences` and `line_counts`. The order, paging, prefix, unique-path and concept checks and
  metrics read all rows, so a partial file above the right file lowers its rank.
- `pagination.*` only on `[[pagination]]`, `order.prefix_consistent` only on `[[prefix]]` entries.
  `results.unique_paths` runs within each search list, except on `[[lookup]]`. It does not run on `[[graph]]`.
- The frozen-answer checks run on their own entry kind only. No `lexical.*` or order check runs on
  `[[refs]]`, `[[clash]]`, `[[stakes]]`, `[[lookup]]` or `[[graph]]`. `lookup.def_text` is the only check on `[[lookup]]`.

Pagination and prefix checks compare skim with **its own full list** (`--limit 1_000_000`), so oracle-less entries can
be pagination entries. `lexical.silent_fn` fails when a ground-truth file is missing from the list.

### Frozen answers: `[[refs]]`, `[[clash]]`, `[[stakes]]`, `[[lookup]]`, concept `first`, the text universe

Freeze whole-word site sets with `git grep -nw` at the pin and a hand read of each line. Golden integrity (exit 2) checks
the sets against the oracle, so a missing or an extra site cannot move the target. The oracle reads `-w` as `rg -w`
does; `git grep -w` takes each byte from 0x80 up as a non-word character, so a site that git froze next to a mark or a
connector character fails integrity and is settled by hand. Each corpus holds 3+ `[[refs]]`
(ids `<corpus>-R<nn>`), at least one `[[clash]]` (`-D<nn>`), 2 or more concept entries with `first`, and 17 `[[stakes]]` (`-Q01` a zero-hit query with `exit = 1`; `-Q02` a match with `exit = 0`; `-Q03` the
conflicting flags `-F -E` with `exit = 2`; `-Q04`..`-Q17` flag cases that expect `files`, `lines` or `counts`, built
from `-i`, `-S`, `-w`, `-F`, `-E`, `-g`, `-t`, `-l`, `-c` and `-C`). The set of stakes ids is the same on every corpus.
Zod's `zod-D02` freezes three definitions for a block-local name and grades the call marks. `zod-U11` freezes the exact source range of a function variable inside a block. The role oracle and the TypeScript rival rule test the direct function value without an engine dependency.

| Table / field | Checks | Class |
|---|---|---|
| `[[refs]]` (`def`, `sites` with roles) | `refs.recall` (every site is an occurrence), `refs.calls_recall` (every frozen `call` is labelled `call`), `refs.call_holder` (each graded holder matches the holder of an oracle call to the query in the same file and on the same line; zero graded sites fail), `universe.accounted` (`searched_files` + `left_out` reasons equal the oracle's text universe) | HARD |
| `[[refs]]` | `refs.call_precision` (share of the `call` group that is frozen calls; no value when nothing is labelled `call`) | RATCHET |
| `[[clash]]` (`defs`, `calls`, `split = "none"` or `"exact"`) | `clash.defs_complete`, `clash.def_count` (`at_least` passes only as a valid lower bound), `clash.calls_recall`, `clash.split_right` (each assignment names the frozen definition in its own file; `none` forbids assignments) | HARD |
| `[[clash]]` with `split = "exact"` | `clash.split_assigned` (sum of assigned frozen call sites; zero when all assignments disappear, absent for `none`) | RATCHET |
| `[[lexical]]` | `lexical.recall_tracked` (recall over the text universe, no language allow-list) | HARD |
| `[[ident]]` | `ident.def_first` (the first definition site is the frozen `def` path and line) | HARD |
| `[[concept]]` `first` (optional) | `concept.first_right_top5` (a frozen first file is among the first 5 files) | HARD |
| `[[stakes]]` | `stakes.lines`, `stakes.files`, `stakes.counts` (against the regex oracle), `stakes.exit` (the frozen exit code) | HARD |
| `[[lookup]]` | `lookup.def_text` (one complete definition site has the exact pinned source text) | HARD |
| `[[graph]]`, `op = "callers"` | `graph.callers_recall`, `graph.kind_right`, `graph.accounted`, `graph.exit` | HARD |
| `[[graph]]`, `op = "path"` | `graph.path_valid` | HARD |
| `[[graph]]`, `op = "impact"` | `graph.impact_recall`, `graph.impact_role_right`, `graph.impact_files`, `graph.impact_contains_callers`, `graph.accounted`, `graph.exit` | HARD |
| `[[graph]]`, callers only | `graph.edge_precision.<lang>`, `graph.true_precision`, `graph.assigned_share` | RATCHET |
| `[[graph]]`, callers and path | `cost.graph_files_parsed`, `cost.graph_bytes_parsed` (medians) | RATCHET |
| `[[graph]]`, impact NAME only | `graph.impact_ref_precision.<lang>`, `cost.impact_files_parsed`, `cost.impact_bytes_parsed` (cost medians) | RATCHET |
| `[[graph]]`, impact PATH only | `graph.impact_path_ref_precision.<lang>`, `cost.impact_path_files_parsed`, `cost.impact_path_bytes_parsed` (cost medians) | RATCHET |
| role oracle, cost counters | `roles.precision.<lang>`, `cost.files_parsed_median`, `cost.bytes_parsed_median`, `cost.bytes_read_median` | RATCHET (no value until the output states the data; an absent row fails nothing and is not blessed) |
| `rg -nw` simulation | `bytes.rgw_text_median`, `bytes.rgw_first_correct_median` | INFO |

- **Concept definition** (`golden.rs`): An optional `def` holds `name`, `path`, `line`, `first_line` and `end_line`.
  Freeze it from the pinned source. The lookup rules for the text universe, range, caps and whole name also apply.
  If `first` exists, it must include `def.path`. If no single definition is right, omit `def` and add a TOML comment.
  The entries `C21` and higher come from a separate writer who did not know the rank rule but searched for names first.
  They are not fully blind: use them to compare two versions, not to state a success rate.
- **Lookup data** (`golden.rs`): each `[[lookup]]` has `id`, `query`, `def {path, line, first_line, end_line}` and
  `origin` (`seed`, `curated` or `generated`). The curated entries use names with one definition.
  Freeze the definition range by hand at the pin. The path is relative to the repository. Line numbers start at 1;
  `line` is the name line and the range from `first_line` to `end_line` is inclusive.
- **Lookup integrity** (`check_ids`, `check_lookup`): `<corpus>-Uxx` ends in two ASCII digits. IDs are unique across
  all tables. The query must be a bare identifier. At the pin, the path must be in the oracle's text universe and the
  range must satisfy `1 <= first_line <= line <= end_line` and fit in the file. The name line must contain the query
  as a case-sensitive whole word. The range must fit both caps, with line ends included. The schema refuses missing
  or unknown fields. Bad entries cause a harness error (exit 2).
- **Lookup check** (`metrics.rs` `check_lookup_def_text`): require exit 0, `definitions.count = 1`,
  `definitions.at_least = false`, and exactly one site. Its path and all three line numbers must match the frozen
  site. Its decoded `text` must equal the pinned bytes, with original line ends intact. An absent `text` or a
  `text_lines_hidden` value fails the check. Failure messages do not print the body.
- **Text universe** (`universe.rs` `text_universe`, one function, an independent re-implementation of the engine's
  `cmd/search/universe.rs`): `git ls-files -z` plus untracked, not-ignored files with no hidden path component.
  Gitlinks and skip-worktree entries are dropped. No language allow-list, no minified gate and no file cap. Hidden and
  secret-bearing tracked files are in it, as `git grep` lists them. A file leaves it only for a counted `left_out`
  reason (`LEFT_OUT_REASONS`: `binary`, `not_utf8`, `too_large` above `MAX_FILE_BYTES` = 5 MiB, `unreadable`,
  `vanished`, `outside_root`, `symlink`). The reason names equal the engine's `left_out` keys.
- **Call assignment** uses optional `Occurrence.def_line`, a positive `u32` definition-name line in the occurrence's own file.
  `clash.split_right` rejects a wrong definition, an assignment on a `none` entry, or an assigned occurrence outside the frozen calls.
  It also rejects an assigned occurrence whose role is not `call`. Missing assignments pass this precision check.
  `clash.split_assigned` counts unique assigned frozen call sites on `exact` entries; it sums them per corpus and in the aggregate.
  `ripgrep-D01` and `zod-D01` use `exact` from a hand read; `flask-D01` and `skim-D01` keep `none`.
  A golden definition index states the call target. It does not require the search to assign that call.
- **Known divergence** (untracked files only; empty on a verified-clean clone): the engine's walk honours `.ignore`
  files and `git ls-files --exclude-standard` does not.
- **Adapter** (`types.rs` `ResultPage::from_envelope`, `from_files_text`, `from_counts_text`): the page is parsed from
  the one-line JSON envelope. An `error` key, a missing key, a wrong type or an unknown role is a harness error
  (exit 2), never a regression.
- **Integrity** (`golden.rs` `check_refs`, `check_clash`, `check_stakes`): `sites` equal the whole-word line set at the
  pin and include a `call` site; a clash has 2+ `defs` and 1+ calls, with each call index in range.
  A clash accepts `split = "none"` or `"exact"`; `exact` requires every frozen call to have a definition index.
  A stakes exit agrees with the oracle's hit count, and a stakes `lines`, `files` or `counts` entry has at least one matching line.
  An empty answer passes any output.
- **Stakes calls** (`runner.rs` `observe_stakes`): the entry's own flags go to skim. `-l` and `-c` cannot combine with
  `--json`, so those calls read text output (a path per line, or `path:count`). An entry that expects an exit code
  reads the exit status of a text call. A stakes `-g` is a subset of the `rg` glob rules in `oracle.rs` (`* ? ** !`,
  a trailing `/`); the oracle refuses `[ ] { } \` and an empty glob. `-t` uses the oracle's own copy of the `rg` type
  table. The oracle reads `-i`, `-S`, `-w`, `-F`, `-E`, `-g`, `-t`, `-l`, `-c` and `-C`.
- **Removed fields.** `[[ast]]`, `mode` and `near` are unknown golden fields, and every golden table denies unknown
  fields, so a golden file that uses one fails to load (exit 2).

### Ledger (`known_failures.toml`)

- Each `[[xfail]]` names `issue = "#<digits>"` (a filed ticket; `is_issue_ref` rejects placeholders and leading zeros),
  one dotted `check` and the exact failing `ids` from `report.json`. A `(check, id)` pair appears once.
- Ids map to a corpus by the **longest** `<corpus>-` prefix (`gate::corpus_of`). An id in no corpus, an id missing from
  golden, or a check that never runs on that entry is exit 2 (`golden::check_ledger`, `gate::unplanned_ledger_refs`).
- The ledger holds no entry at this commit.
- "Promote" is lifecycle 1 below: remove the ids, then bless `xfail -> pass` (no reason needed).

### Bless rules (`baseline.rs::bless`, pure)

`bless` refuses (exit 1) a partial `--only` report; a report whose per-corpus golden digest differs from what this
scoreboard computes for the files on disk (`golden_hashes_on_disk`; the digest is the SHA-256 of the golden file
bytes); any FAIL or XPASS; and any RATCHET regression or HARD downgrade (`pass -> xfail`, `<blessed> -> not run`, a
blessed corpus no longer run) without a non-blank `--accept-regression "<reason>"`. Reasons and accepted lines append
to `accepted_regressions[]` (carried forward, never dropped); a needless `--accept-regression` is ignored with a note.

Each corpus in a new baseline stores `concept_question_states` by graded question ID, with `def_in_answer` and `def_body_complete`
(`null` if there was no budget call). `report.md` lists the lost, gained, added and removed IDs for each metric, also if the mean stays
equal. A loss or gain needs a grade on both sides. The lists do not affect the gate or `bless`. An old baseline without states still
loads: the report says so and infers no change.

| RATCHET movement (`compare_ratchet`) | `check` | `bless` |
|---|---|---|
| within tolerance | ok | n/a |
| Improved | FAIL "bless required" | no reason needed |
| Regressed (bad direction) | FAIL | needs `--accept-regression` |
| Changed: a Neutral value (reference columns), or a ZeroBest sign flip | FAIL | no reason needed |
| new metric / no longer measured | FAIL | no reason needed (`regressions()` compares only shared metrics) |

`universe.delta` and `universe.skipped_by_reason_mismatch` are RATCHETs (ZeroBest, exact, bar "= 0"), so leaving 0
needs a reason. Fix the mismatch instead: the oracle reproduces the engine's universe independently.

### Oracle independence

Nothing on the scoring path may import skim's search code. Where an oracle must agree with skim it keeps **its own
cited copy**, so a policy change on skim's side shows up as a scoreboard diff instead of flowing through silently:

- `oracle.rs`: the `-w` rule (`compile_whole_word`: `\b{start-half}(?:PATTERN)\b{end-half}` with the `regex` crate `\w`,
  as `rg` 14+ builds it), the `rg` `-t` type table and the `-g` glob subset, `LANGS`;
- `oracle.rs` `LexicalQuery`: the word rule of a query with no flag. One typed word is exact. A list ignores case and
  drops the `COMMON_WORDS` copy, unless fewer than two words remain, with at most `MAX_COUNTED_WORDS` = 16. The
  `occurrence-count` baseline counts the same words. A change of skim's rule needs the same change here, and it moves the
  ground truth, the `*.baseline_*` columns and the byte, token and parse-cost ratchets. No check reads `words`,
  `ignored_words`, `added_definition` or `extra_definition`;
- `golden.rs` `check_pagination`: in a multi-word entry, at least `PAGINATION_MIN_FILES` = 3 files must hold each typed
  word with its case. With fewer, the word view lists partial files without a limit on their number, and the page bound
  can not count them. The bound of a multi-word entry leaves room for `PAGINATION_ADDED_FILES` = 10 more files: the
  places of skim's new order (`NEW_ORDER_PLACES`), which can add files with only some words;
- `universe.rs`: `MAX_FILE_BYTES` (5 MiB), the left-out reasons, the hidden-component rule for untracked files;
- `golden.rs`: `LOOKUP_MAX_LINES` (200) and `LOOKUP_MAX_BYTES` (24,000) copy the search definition text caps.
  `LOOKUP_IDENT` also has its own copy of the bare-identifier rule;
- `rskim-oracle`: `structural.rs` carries the language table (`OracleLang`, `classify`, `EXT_CLASSES`).

Independence holds at two strengths: **compile time** for `rskim-oracle` (below), and for `rskim-bench` because its
manifest no longer lists `rskim-core`, `rskim-search` or any tree-sitter crate. It depends on `rskim-research` (the
pinned clones) and `rskim-oracle` only.

## State Transitions

HARD outcome classification (`gate::classify`) happens before the baseline comparison:

| raw result | ledgered? | outcome | gate | blessable |
|---|---|---|---|---|
| pass | no | PASS | ok | yes |
| fail | yes | XFAIL | ok | yes |
| fail | no | FAIL (Unledgered) | fails | no |
| pass | yes | XPASS | fails: "promote" | no |

The baseline stores only `pass` / `xfail` per `(id, check)`; any change, `new -> pass` included, is "bless required".

1. **You fixed a ledgered bug.** XPASS. Remove the ids (or entry) and push; CI shows `xfail -> pass; bless required`;
   bless from that run's `scoreboard-report` artifact and push `baseline.json` (or locally in one push:
   `scoreboard run --out <dir>`, then `bless --from <dir>/report.json`).
2. **A real bug you will not fix here.** File the ticket, add an `[[xfail]]` with the exact ids, re-bless with
   `--accept-regression "<reason>"` (`pass -> xfail` is a downgrade).
3. **You added a HARD check or golden entries.** `new -> pass` / `new -> xfail` plus a digest change: bless, no reason.
   New `[[concept]]` and `[[ident]]` entries change the pooled `concept.*`, `ident.*` and `bytes.text_*` values (and
   the baseline columns beside them): a pooled value that moves in its bad direction needs `--accept-regression`, even
   when only the entry set changed. Read each move before you write the reason.
4. **You removed a golden entry.** Its checks go `-> not run`, a downgrade: remove its ledger ids too, bless with
   `--accept-regression`.
5. **You bumped a corpus pin.** Update `corpora.toml` and the golden `commit` together, re-verify every `def.line` and
   every frozen `sites` set (drift is exit 2); CI re-clones (cache key `hashFiles(corpora.toml)`). Refresh ledger ids
   from the new `report.json`, bless.

## Technical Implementation Patterns

### Frozen graph answers (`graph.rs`)

`GraphEntry` freezes `id`, `op`, `exit` and the expected `complete`. Only callers, path and impact require `query`.
A callers entry adds `namespace`, `depth` and `edges`.
A path entry adds `target` and `chains`, with one row per shortest chain in A-to-B order.
The frozen path schema accepts two or three hops per chain, even though the CLI can find a one-hop path.
An impact entry adds `mode`, `depth`, `sites`, `files` and `callers`. The serde default for `mode` is `name`.
`mode = "path"` selects `GraphImpactPath`. It uses the same HARD checks as `GraphImpact`. See search-scoreboard KB-INV-8 for the common fields.
An empty answer needs exit 1. A non-empty answer needs exit 0. Derive all answers from pinned source (search-scoreboard KB-INV-2).

`golden::check_integrity` routes the entries to `graph::check_integrity`. Callers and path reject duplicate edges or chains.
For path, it also checks endpoint names, hop order, equal chain lengths and same-family joins through callable holders.
`PinnedCalls` verifies the call and holder span with `rskim_oracle::roles::call_sites` on the text universe. Never open a path from an entry or page.

For impact, freeze all hop-1 sites, any later-hop witnesses and file paths with kinds. Freeze callers comparator keys for NAME only.
Record `(hop, path, line, byte column, name)` once per site. Include the role, holder name and span, and macro-argument flag.
`check_integrity` uses `role_site_list` to confirm the site facts at the pin. Apply search-scoreboard KB-INV-10.
For PATH, `file_scope_names` reads top-level declaration names from the query file at the pin.
Every hop-1 site and caller must name one of these declarations and be outside the query file.
At all hops, the site or caller must be in the query file's language family.
The NAME set needs at least one later-hop call that a ref or import holder adds. Keep that witness separate from the comparator keys.

- `graph.callers_recall` checks frozen edge keys and holders. `graph.kind_right` checks the reported kind, `name_only` and same-file definition line.
- `graph.accounted` checks the planned callers query, frozen completeness, hop counts and parse and universe accounting. `graph.exit` checks the child exit.
- `graph.path_valid` checks the planned endpoints and depth, frozen exit and completeness, and the exact uncapped count of other shortest chains.
  It selects the first frozen `(path, line)` sequence from A and checks the returned edge keys and holders. The independent oracle confirms those pinned sites.
  This check does not grade the path edge kinds or `chain_name_only`.
- `graph.edge_precision.<lang>` confirms callers sites with the independent oracle. It classifies by the path's language, not the claimed family.
  `graph.true_precision` checks callers keys and holders against the frozen set. `graph.assigned_share` counts callers edges of kind `assigned`.
  Graph parse costs use callers and path. An empty sample set gives no ratchet value (search-scoreboard KB-INV-9).
- `graph.impact_recall` requires the full hop-1 count and every frozen site with its multiplicity and holder.
  Later hops can give more calls than the frozen witnesses and comparator. `graph.impact_role_right` checks roles and assignment fields.
- `graph.impact_files` checks the paths in the full edge list and the paths and kinds in the summary. `graph.impact_contains_callers` checks the call subset.
  `graph.accounted` checks the plan, completeness and counters. `graph.exit` checks the child exit.
- The impact precision rows confirm ref sites with the oracle. The impact cost rows use parse medians.
  Keep NAME and PATH samples apart and out of all other graph and search rows (search-scoreboard KB-INV-9).

#### Cycles family

Use `op = "cycles"` in `[[graph]]`. This selects `GraphCycles`. Omit `query`; validation refuses it for this operation.
Freeze `groups`, `group_count`, `self_imports` and closed `cycles` examples in `GraphAnswer::Cycles`.
Freeze one distinct closed example for each frozen group and each self-import. Validation refuses a missing, duplicate, open or out-of-group example.
Keep `complete` and `exit` on the entry. Exit 1 requires both group lists to be empty. Exit 0 requires at least one group or self-import.
A frozen group gives sorted `members`, all internal `pairs` and `load_time`. The same schema applies to a singleton self-import.
A self-edge in a multi-file group stays in its pair list. Do not also add it to `self_imports`.
The four golden entries are `skim-G15`, `ripgrep-G15`, `flask-G16` and `zod-G15`.
The skim and ripgrep answers are empty. Flask and Zod have groups. Zod has frozen `complete = false`.

| HARD check | Contract |
|---|---|
| `graph.cycles_exact` | Match the frozen group count, member lists, self-imports, every pair and its kind set, and `load_time`. Match each frozen closed example with the example of a reported group. |
| `graph.cycle_valid` | Derive edges from the independent specifier role and resolver. Check the first shortest return through each group's first member, with path order to break ties. |
| `graph.cycles_oracle_agree` | Compare the full groups and self-imports with the independent oracle. Check the members, every internal pair and its kind set, and `load_time`. |
| `graph.accounted` | Check frozen completeness, member and edge counts, vertex and pair totals for consistency, and parse and universe counts with `out_of_scope`. Require no JSON text cut. |
| `graph.exit` | Compare the child's exit code with the frozen exit. |

`pair_kinds` keys each record by `(from, to)` and compares a set of kinds, not the order of pair rows or kinds.
It refuses duplicate pairs and empty or duplicate kind sets. See search-scoreboard KB-INV-11.
`PageCycleGroup::agrees` requires an explicit `load_time` value. A missing value does not equal `false`.
Freeze exact source paths. Use `graph_path_echo` to compare them with quoted product paths. Lossy paths do not pass the group checks.
The frozen example repeats its first path to close the cycle. The JSON `example` leaves out that final repeat.
A change to a pair outside the example still fails the pair checks, even if the group kind union is the same.

| RATCHET row | Cycles sample |
|---|---|
| `graph.cycles_resolved_share` | Pool `resolved / (resolved + unresolved + refused + dropped + target_not_parsed)` across cycles pages. If the denominator is zero, omit the row. |
| `cost.cycles_files_parsed` | Median of `parse.files`. |
| `cost.cycles_bytes_parsed` | Median of `parse.bytes`. |

Cycles adds samples only to these rows. It does not change the sample sets of callers, path, impact or search.

### Per-corpus pipeline (`pipeline::run_corpus`, in order)

The scan engine reads the files on every call, so a run has no build step, no stats call and no index to wait for.

1. `materialize_verified` (clone or reuse at the pin, require `Reusable`).
2. `text_universe` (the oracle universe) with the runner's `GitIsolation`, then `checked_plan`: golden integrity plus
   ledger refs, then `metrics::plan`.
3. `observe_plan`: for each planned entry `runner.observe`, which makes the calls the entry needs (below).
4. `verify_untouched`: the corpus must still be `Reusable` (skim wrote nothing into the clone).
5. `metrics::evaluate`, `corpus_report` (ledger applied); aggregate RATCHET values and `gate::evaluate` run last.

### Runner contract (`runner.rs`)

- `search --root <clone> --json --limit N [--offset K] <flags> -- <query>`: flags before `--`, the query after, so
  `-D warnings` and `->` parse as text. One temp `HOME` per run (`SkimSandbox`) redirects `SKIM_CACHE_DIR`, agent
  config dirs and `SKIM_WRAPPERS_DIR`, sets `SKIM_DISABLE_ANALYTICS=1` / `NO_COLOR=1`, strips `SKIM_PASSTHROUGH` /
  `SKIM_DEBUG` / hook and session vars; the oracle's `git ls-files` shares its `GitIsolation`.
- A non-zero exit whose stdout parses as the envelope is accepted, and the page keeps the real exit code
  (`ResultPage::exit_code`). A signal, a timeout, non-JSON stdout or an `error` envelope is a harness error.
- `observe` makes: the full list (`FULL_LIST_LIMIT`); for `[[pagination]]` one sweep per limit (at most `MAX_PAGES` =
  64 pages); for `[[prefix]]` one limited list per limit; for `[[ident]]` and `[[concept]]` one text-mode run; for
  `[[stakes]]` the one call its flags name. `[[lookup]]` adds `--def` to the full JSON call and makes no text call.
- A concept with `def` also runs `skim PATH --symbol NAME` from the clone. The path is relative to the clone.
  A bad exit or incomplete pinned source gives a harness error. No symbol call runs for an ungraded concept.
- `probe_tokens` asks once per runner if the binary supports `--tokens`: `search NAME --tokens 1500` with a frozen name.
  Only exit 2, empty stdout and the unknown-flag message mean no support. Then both budget rows are absent.
  With support, each graded concept makes one more call, `search QUERY --def --tokens 1500`. A nonzero exit is a harness
  error; a missing body is a value. 1500 is part of the measure: a change makes the old and new rows not comparable.
- A lookup plan uses `Target::None`. `evaluate` runs its HARD check and skips it before sample collection.
  It adds no sample to any existing metric row, including the cost and role rows.
- `graph_args` and `observe_graph` request one JSON result per graph entry. Callers and both impact modes use the frozen depth and a full-list limit.
  PATH argv ends with `-- PATH`. For cycles, the full argv is `graph cycles --root R --json`. There is no `--` or query argument.
  The runner keeps the real exit in `GraphObservation`, separate from search pages. `GraphEnvelope::parse` requires version 1 and the planned `op`.
  It rejects usage errors and missing or malformed graded fields. For `complete`, both boolean values are valid (search-scoreboard KB-INV-8).
  The checks compare the boolean with the frozen value. Missing graph data cannot pass on the placeholder search page.
- Byte metrics come from the text-mode run at the default limit and count **stdout + stderr** (`text_bytes`).
  `bytes_through_def_line` runs to the `def <path>:` line (ident); `bytes_through_file_block` runs to the end of the
  first relevant file's block (concept), with inline `def` pointers in the block.
- For concepts with `def`, the full list gives first-right rank. Use `first` if present, else `def.path`.
  `concept_def_shown` requires the whole name in the source snippet at the frozen path and line, or a `def` pointer
  with the exact name, path and range. A pointer can end with `, doc: WORD, WORD` (one or more words, no blanks or commas
  within a word). Either form can end with ` [doc limited]`. A marker in a budget body header does not affect the exact source line
  comparison. Accept `, called from PATH:LINE` only in its own `called:` block. Sum cl100k tokens across both
  streams of both calls.
  The RATCHET rows are `concept.first_right_mrr`, `concept.def_in_answer`, `concept.def_graded` and
  `tokens.def_two_call_median`, plus `concept.def_body_complete` and `tokens.def_budget_median` from the budget call.
  A body is complete only if stdout holds the exact frozen lines in sequence. A rank miss contributes zero to MRR. Ungraded concepts contribute to none of these rows.

### Subprocess timeouts kill the whole process group (`clone.rs`)

Scoreboard captures use `rskim_research::clone::git_output_with_timeout`. The limits are 120 s for skim unless
`SKIM_TIMEOUT_SECS` sets another value, 300 s for network git, and 120 s for local git and `ls-files`.
Rivals and fetch use the capped capture functions in KB-AP-4. The fff trial timeout is 8 s, which includes the exchange
and the child exit.

A grandchild can keep a pipe open after the direct child exits. `spawn_in_own_group` sets `process_group(0)`.
At the deadline, `kill_process_tree` sends SIGKILL to `-pid` then `pid` (`taskkill /T` off Unix).
The wait thread has `KILL_GRACE` (2 s) to finish. If it does not finish, the caller detaches it.

### The `rskim-oracle` crate and the role oracle

`rskim-oracle` is its own crate so that its independence is a **compile-time** fact.
`crates/rskim-oracle/tests/independence.rs` checks:

- every entry of every dependency table (`[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, and their
  `[target.<cfg>.*]` forms; `workspace = true` resolved through `[workspace.dependencies]`) is a registry crate on
  `ALLOWED`: `tree-sitter`, the five grammars (rust, python, typescript, javascript, go), `anyhow`, `rayon`, `serde`,
  `sha2`, `toml`;
- a `rskim-*` crate fails with its own message however named (a `package =` rename included), as does any `path` /
  `git` source (a local crate could be skim's code under another name);
- no `build.rs` / `package.build`, and no file under `src/`, `tests/`, `benches/`, `examples/` contains `include!(` or
  a `#[path = "…"]` leaving its directory. It is a text scan: a comment spelling either fails too. `include_str!` of
  the `.scm` data is allowed.

`roles.rs` uses `queries/roles/<role>.<lang>.scm` for Rust, Python, TypeScript, TSX, JavaScript and Go.
Line 2 of each query (`; Grammar: <crate> <version>`) must name the version in the workspace `Cargo.lock`.
`.tsx` is parsed with the TSX grammar.
`definition_names(lang, source)` lists declared names and lines for `golden-gen` (`golden_gen.rs` `definition_sites`).

- **Role precision.** Use only the `def`, `call` and `import` lines from `role_sites(lang, source, name)` for this metric.
  `page_role_tallies` in `metrics.rs` pools labels from `[[refs]]` and `[[clash]]` by language. A label is confirmed
  when `role_sites` lists the same line under the same role for that name. No labels means no value.
- **Role sites.** `rskim_oracle::roles::role_site_list(lang, source, names) -> anyhow::Result<Vec<RoleSite>>` gives sites for the given names.
  Each site has a name, role, 1-based line, 0-based byte column and Rust macro-argument flag.
  The optional holder gives the innermost eligible declaration's name, first line and inclusive last line.
  The list sorts by line, byte column and role, and keeps separate sites on one line.
- **Ref role.** `queries/roles/ref.<lang>.scm` supplies identifier candidates for `SiteRole::Ref`.
  A leaf qualifies only if its byte range has no def, call or import site.
  A Rust macro-argument callee is a call, not a ref. The legacy `role_sites` projection omits that callee.
- **Call holders.** `call_sites(lang, source)` gives each callee's line and byte column. Calls on the same line stay separate.
  Each site gives the innermost eligible named declaration and its inclusive line range, or no holder.
  The `holder.*.scm` queries and holder code copy the rule from `crates/rskim-core/src/decl.rs` with citations, not imports.
  Both `call_sites` and `role_site_list` keep Rust macro-argument callees.
- **Specifier role and import oracle (`imports.rs`).** `queries/roles/specifier.<lang>.scm` exists for JavaScript,
  TypeScript, TSX and Python only; the registry test names exactly that set. `extract_specifiers(lang, scratch, source)`
  gives each static specifier with its line, its kind (`type` or `value` for TS and JS; `load`, `type_checking` or
  `local` for Python) and its text or a rejection (`Shape`, `Refused`, `Dropped`).
  `resolve_specifier` and `FileImports::resolve` implement the fixed resolver rules of the #659 plan from the text, not
  from product code. They are pure: text, importer index and a root-relative path map in, `Option<usize>` out, with no
  file system or environment read. Every `.py` probe comes before every `.pyi` probe.
  `cycle_groups(node_count, edges)` is an iterative Kosaraju pass (the product uses Tarjan). It gives groups of two or
  more files with a `load_time` flag, and self-edges apart. Above `MAX_GROUP_NODES` (2,048, a copy of the graph parse
  file budget) it returns an error, never a partial answer.
  Hand-written tables in `imports_tests.rs` freeze the target of each ambiguous probe, the Python alias forms, and the
  kind and load-time flag of each import form, independent of both resolvers.
- **`structural.rs`** supplies the language table (`OracleLang`, `classify`, `EXT_CLASSES`) and `OracleScratch` (one
  parser and one `QueryCursor` per rayon worker, reused file to file; the cursor holds at most `ORACLE_MATCH_LIMIT` =
  4096 in-progress matches, set once when the scratch is made, because lowering it on a used cursor would not bind).
  Its pattern queries (`queries/<pattern>.<lang>.scm`) and post-filters belong to the removed `--ast` flag. Nothing
  scores them, and a later change can delete them.

### `golden-gen`

`scoreboard golden-gen --corpus <name>` prints candidate `[[ident]]` entries: names with exactly one definition site in
the oracle universe (from the role oracle), at least `MIN_NAME_BYTES` long, whose ground truth covers
`GT_FILES_MIN..=GT_FILES_MAX` files, ordered by `sha256("<corpus>:<name>")`, the first `GENERATED_PER_CORPUS` taken. The
output is a proposal: a person reviews it, pastes it into `golden/<corpus>.toml` and freezes it there. Never run in
CI. A name with two role-oracle definition sites (a struct field and a method) is not proposed.

### Pinned full-history clones (`ensure_pinned_history_clone`)

- Full history (`--no-checkout`, no `--depth` / `--filter`); `Shallow` is never reusable. An unreachable pin gets one
  `fetch origin <sha>`; it re-clones **once**, then errors. A non-reusable destination is deleted only if empty or
  holding `.git/skim-scoreboard-pinned-clone` (`OWNERSHIP_MARKER`), so a mis-set `--corpus-dir` errors, never deletes.
- `credential.helper=`, `transfer.fsckObjects=true`, one downgrade `fetch.fsck.zeroPaddedFilemode=ignore` (flask's
  `040000` tree modes); every call scrubs `GIT_DIR` / `GIT_WORK_TREE` / … and sets `GIT_CEILING_DIRECTORIES` to the
  destination's parent.

### Determinism

`report.json` is byte-identical across runs of one binary except `latency`. Every report / baseline map **must be a
`BTreeMap`** (or a struct); lists are sorted, floats go through `round4`, nothing records a timestamp, version or
machine path. Bless from the CI `scoreboard-report` artifact, because ubuntu is the platform that gates.

### CI wiring: fail closed, never a green skip

`changes` (**Detect Search Changes**) always gates `workflow_dispatch` and pushes to `main`, never pushes to
`feature/*` / `wave/**`, and fails closed on unknown events. On a PR, `git diff --name-only --no-renames -z HEAD^1
HEAD` is matched against `SEARCH_PATHS`. The `--no-renames` flag includes the old path of a renamed file.
The filter includes `crates/rskim/src/cmd/search/`, `crates/rskim/src/cmd/graph/`, `crates/rskim/src/cmd/registry.rs` and shared dispatch and dependency files.
It also includes `rskim-core`, `rskim-bench`, `rskim-oracle`, `rskim-research`, the root Cargo files, `ci.yml` and `.github/actions/setup-rust/`.
If search or graph adds a `crate::` dependency from `rskim`, update both filter copies (search-scoreboard KB-INV-6).

```yaml
scoreboard:
  name: Search Scoreboard            # branch protection matches this exact name — never rename it
  needs: [build, changes]
  # !cancelled() drops the implicit success(): the job RUNS even when Build Check or change detection failed...
  if: (needs.changes.outputs.search == 'true' || needs.changes.result != 'success') && !cancelled()
  steps:
    - name: Require a successful Build Check and change detection
      if: needs.build.result != 'success' || needs.changes.result != 'success'
      run: exit 1                    # ...and its first step turns that into a red job instead of a skip
```

A job skipped by `if:` reports **success**, fine only outside the search paths. Build Check uploads its release `skim`
as `skim-release` (downloaded to `$RUNNER_TEMP`, never the cached `target/`); the scoreboard build cache prefix is
`v0-rust-scoreboard-` (only main saves it); the corpora cache is saved only by a successful job; `report.json` + `report.md` go to the
`scoreboard-report` artifact (30 days), which is what you bless from. Timeout 25 minutes.

## Operating the Gate

```bash
cargo build --release -p rskim                   # ALWAYS first: the scoreboard tests whatever binary is at --skim-bin
caffeinate -i -s cargo run -p rskim-bench --bin scoreboard -- check --skim-bin target/release/skim
# reports: target/scoreboard/report.{json,md}   (--out to change); run from the workspace root
cargo run -p rskim-bench --bin scoreboard -- bless --from target/scoreboard/report.json [--accept-regression "<why>"]
```

- **Run time:** the first run clones about 115 MB into gitignored `.bench-corpus/scoreboard/`. The run time of a warm
  `check` has not been measured for the scan engine.
- `run` never gates; `check` = `run` + gate. `golden-gen --corpus <name>` proposes up to 20 `[[ident]]` entries.
- **Exit codes:** `0` pass; `1` gate failure or bless refused; `2` harness error (never a regression; no report).
  Each gate failure prints `FAIL <check> [<ids>]: <message>` (kinds `Unledgered`, `Xpass`, `Ratchet`, `Baseline`).
- `tests/scoreboard.rs` drives the real binary against a tempdir git fixture and a **stub `skim` script** (offline); the
  stub is keyed by the hex of `query\nflags`. Change the test harness there.

## Error Handling and Recovery

Every `Err` in `pipeline.rs` is exit 2, because scoring through it would give a false signal:

| Harness error | Why it is not a gate result |
|---|---|
| Golden integrity: pin mismatch, drifted `def.line`, bad regex, duplicate / unprefixed id, `zero-hit` with ground truth, pagination over `min(limits) × 63`, a frozen set that differs from the oracle, an unknown field, a stale ledger ref | The golden data itself is wrong |
| Malformed envelope, an unknown role, signal, timeout, an `error` envelope | skim is broken, not worse |
| Corpus not `Reusable` after the run; unknown `--only`; invalid data file | The environment or input is wrong |

`run` / `check` delete any previous `report.json` / `report.md` in `--out` **before** any work, so a failed run never
leaves an older passing report for `bless --from`.

## Anti-Patterns

- **Following an XPASS "promote" when the cause might be a broken check**, or weakening any exit-2 guard to get past it.
- **Importing skim code into the scoring modules**, or giving `rskim-oracle` an `rskim-*` / `path` / `git` dependency, a
  `build.rs`, an `include!` or an escaping `#[path]`. Mirror the policy with a citation instead, or the scoreboard stops
  catching the change.
- **Passing a stakes flag the oracle does not read.** Teach the oracle the flag first (`oracle.rs`), then use it in a
  `[[stakes]]` entry.
- **Editing a frozen `sites` set to match skim's output.** The set is a hand read of the pinned source.

## Gotchas

- **Stale binary.** Only `--skim-bin` is canonicalized; nothing records skim's version, so an old `target/release/skim`
  is silently what gets scored. Build first; never run two release builds at once.
- **macOS.** Sleep can stretch a run while the per-call timers look normal (`caffeinate -i -s`). A freshly linked
  binary's first exec can stall at `_dyld_start`: warm it with `--version`.
- **Every call is a cold read.** There is no index and no cache, so no incremental path exists to exercise.
- **Digest-changing edits force a re-bless.** Any golden byte (a comment included) moves `golden_sha256`, and `bless`
  refuses a report made before the edit. `.gitattributes` pins `text eol=lf` on `crates/rskim-oracle/queries/**` and
  `crates/rskim-bench/scoreboard/**` so a CRLF checkout cannot ask for a bless.
- **Skim-side changes surface here, on purpose.** A new language or extension, or a change to the file size bound, the
  hidden-path rule or the left-out reasons, needs `oracle.rs` / `universe.rs` edits, or `universe.delta` leaves 0.
- **`--only`** reports are partial: no aggregate or missing-corpus checks, and `bless` refuses them.
- **Text-mode output is load-bearing.** `metrics::bytes_through_def_line` and `bytes_through_file_block` read the
  layout of the labelled and word views; a renderer change can turn every `first_correct` into a miss. **stderr counts
  toward `bytes.text_*`**, so a new search notice moves the byte ratchets (±3% is relative: a baseline of 0 tolerates
  nothing).
- **Reference columns** (`*.baseline_alpha`, `*.baseline_count`, `bytes.rg_*`) moving on a skim-only PR means the
  harness changed.
- **Lints.** `rskim-bench` and `rskim-oracle` deny `unwrap_used` / `expect_used` / `panic` (test modules carry
  `#[allow(...)]`); lint with `cargo clean -p <crate> && cargo clippy -p <crate> --all-targets -- -D warnings`, because
  `*_tests.rs` are `#[cfg(test)] #[path]` modules.

## Key Files

- `crates/rskim-bench/src/bin/scoreboard.rs`: CLI (`run|check|bless|golden-gen`), exit codes, sandbox HOME.
- `crates/rskim-bench/src/scoreboard/pipeline.rs`: per-corpus orchestration, exit-2 guards.
- `crates/rskim-bench/src/scoreboard/runner.rs`: skim subprocess contract, `SkimSandbox`, `observe`, `observe_stakes`.
- `crates/rskim-bench/src/scoreboard/metrics.rs`: `plan` / `checks`, search HARD checks, graph dispatch, `RATCHET_METRICS` and `compare_ratchet`.
- `crates/rskim-bench/src/scoreboard/graph.rs`: frozen schema, graph envelope, pinned-site oracle, graph HARD checks and ratchets.
- `crates/rskim-bench/src/scoreboard/gate.rs` / `baseline.rs`: ledger, `classify`, `evaluate`; `baseline.json` and `bless`.
- `crates/rskim-bench/src/scoreboard/golden.rs` / `golden_gen.rs`: schema, integrity, lookup caps and pinned slices, digest; proposals.
- `crates/rskim-bench/src/scoreboard/oracle.rs` / `universe.rs`: regex oracle, `rg` type and glob copies; the text universe.
- `crates/rskim-bench/src/scoreboard/types.rs`: `CheckId`, `Role`, `ResultPage` and the envelope parser.
- `crates/rskim-oracle/src/roles.rs` (+ `roles_tests.rs`): the role oracle. `src/structural.rs`: language table and scratch.
- `crates/rskim-oracle/src/imports.rs` (+ `imports_tests.rs`): the import oracle, its resolver and the Kosaraju group pass.
- `crates/rskim-oracle/tests/independence.rs` and `queries/roles/*.scm`: the independence guard and the role queries.
- `crates/rskim-bench/tests/independence.rs`: the manifest guard for `rskim-bench` and `rskim-research`.
- `crates/rskim-bench/scoreboard/{corpora.toml,golden/*.toml,known_failures.toml,baseline.json}`: the data (`baseline.json` only via `bless`).
- `crates/rskim-bench/tests/scoreboard.rs`: offline stub-skim tests; `crates/rskim-research/src/clone.rs`: pinned clones, process-group timeout.
- `crates/rskim-bench/tests/impact_census.rs`: ignored local test on the four clean scoreboard pins.
  It uses `rskim-oracle` and corpus helpers, not skim. It does not clone or fetch.
  For each code file, it prints top-level declaration counts and distinct names, or an upper bound outside the oracle languages.
  It prints site counts and use demand per seed set and file, selected site rows, omissions and demand totals.
  It checks the path and observed reason of each code omission. A matching total does not prove that the paths match.
- `crates/rskim-bench/tests/cycles_census.rs`: ignored local test on the four clean pins for import cycles.
  It shares the pin check and Git helpers with `impact_census.rs` through `tests/common/census.rs`. It uses `rskim-oracle`, not skim.
  For TS, JS and Python files, it prints raw specifiers per file, resolved edges, pairs with kind sets, rejections by
  cause, groups with `load_time`, self-imports and the example cycle, plus every left-out path.
- `.github/workflows/ci.yml`, root `Cargo.toml` (`[profile.dev.package.tree-sitter]`), `.gitattributes` (LF for hashed files).

## Related

- Feature knowledge `cmd-search`: the scan engine, its views, `left_out` reasons and exit codes.
- [Code graph](../cmd-graph/KNOWLEDGE.md): the callers, impact and path contracts, completeness rules and measured bounds.
- Feature knowledge `symbol-read`: the declaration rule that the engine's `def` role reuses.
