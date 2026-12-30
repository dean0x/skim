# Search scoreboard

The scoreboard is the end-to-end quality gate for `skim search` (#203) and `skim graph` (#659). It runs the **release `skim` binary** on four pinned corpora. It checks answers against independent oracles and frozen answers. It also compares search rank with simple baselines.

The `Search Scoreboard` job in `.github/workflows/ci.yml` is the required merge gate for search and graph changes.

For the separate INFO report, see the [rivals runbook](rivals/README.md).

- Code: `crates/rskim-bench/src/scoreboard/`. The binary is `src/bin/scoreboard.rs`. The offline tests are
  `tests/scoreboard.rs` (a stub skim, a fixture corpus, no network).
- The role oracle (`crates/rskim-oracle/src/roles.rs`) uses tree-sitter queries in
  `crates/rskim-oracle/queries/roles/<role>.<lang>.scm`. `golden-gen` and `roles.precision.<lang>` use its role data.
  `call_sites` gives each callee's line and byte column. It also gives the innermost eligible named declaration, if any.
  The holder queries and code copy the rule in [`rskim-core/src/decl.rs`](../../rskim-core/src/decl.rs).
  They cite the rule and do not import it. In Rust macro arguments, `call_sites` also reads call-shaped tokens.
  `role_sites` does not use this extra pass.
- Data: this directory.

| File | Holds |
|---|---|
| `corpora.toml` | The four corpora (skim, ripgrep, flask, zod): URL, a 40-hex commit pin, and language |
| `golden/<corpus>.toml` | The frozen golden queries for one corpus (`commit` must equal its pin) |
| `known_failures.toml` | The ledger: known HARD failures, each tied to a filed ticket |
| `baseline.json` | The blessed state: every HARD outcome and RATCHET value, pins and golden hashes. Written only by `bless` |

## What it measures

The harness calls `skim search --json` and reads the one-line JSON object. It builds nothing first, because each query
reads the files. Two kinds of expectation exist: an oracle computes the answer from the corpus (the regex oracle, the
text universe), or the answer is frozen in the golden file from a hand read.

| Class | Checks | Rule |
|---|---|---|
| **HARD** (per query) | `lexical.recall`, `lexical.precision` (skim's full list = the oracle's files that hold every counted word of the query, under [the word rule](#the-word-rule)) · `lexical.silent_fn` (a ground-truth file is missing) · `pagination.complete` / `.disjoint` / `.ordered` / `.has_more_honest` · `order.prefix_consistent` · `order.score_monotone` · `results.unique_paths` (no path twice in one list: the full list, a `--limit` list, or one page) · the frozen-answer checks `refs.recall`, `refs.calls_recall`, `refs.call_holder`, `clash.defs_complete`, `clash.def_count`, `clash.calls_recall`, `clash.split_right`, `lexical.recall_tracked`, `universe.accounted`, `ident.def_first`, `concept.first_right_top5`, `stakes.lines`, `stakes.files`, `stakes.counts`, `stakes.exit`, `lookup.def_text` ([Frozen answers](#frozen-answers-refs-clash-stakes-and-the-text-universe)) | Tolerance 0. A failure passes only if it is ledgered (XFAIL). |
| **RATCHET** (per corpus + aggregate) | `universe.delta`, `universe.skipped_by_reason_mismatch` · `coverage.tracked_text` · `ident.def_top1`, `ident.mrr`, `ident.anchor_eq_def`, `ident.def_line_in_snippet` · `concept.p5`, `concept.p10`, `concept.first_right_mrr`, `concept.def_in_answer`, `concept.def_graded`, `tokens.def_two_call_median`, `concept.def_body_complete`, `tokens.def_budget_median` ([Concept definitions](#concept-definitions)) · `bytes.text_median`, `bytes.text_p90`, `bytes.first_correct_median`, `bytes.first_correct_misses` · the baseline columns (`*.baseline_alpha`, `*.baseline_count`, `bytes.rg_*`) · `refs.call_precision`, `clash.split_assigned`, `roles.precision.<lang>` (`rust`, `python`, `typescript`, `tsx`, `javascript`, `go`) and the three cost counters `cost.files_parsed_median`, `cost.bytes_parsed_median`, `cost.bytes_read_median` (a row the search output cannot state has no value: it is absent, fails nothing and is not blessed) | A change in **either direction** fails with "bless required". Tolerance is 0 after rounding to 4 dp, except the byte medians and p90s at ±3%. |
| **INFO** (never gated) | Latency: p50/p95 of the golden entries' own skim calls (wall time, and `duration_ms` from the envelope) · the "beats baseline" column · the `rg -nw` reference rows `bytes.rgw_text_median` and `bytes.rgw_first_correct_median`, and `bytes.first_relevant_median`, in `info.reference` of each corpus in `report.json`: they are never gated and not in `baseline.json` | none |

The harness also reads one JSON object per graph entry. It runs `callers`, `path`, `impact NAME`, `impact PATH` or `cycles`.
For `op = "impact"`, set `mode = "path"` for a root-relative file. This selects the `GraphImpactPath` entry kind.
The serde default for `mode` is `name`. NAME entries can omit `mode`.
For `op = "cycles"`, omit `query`. The harness runs `skim graph cycles --root R --json` with no query argument.
Each `[[graph]]` entry states the expected `complete` value and exit code. Keep those fields on the entry, not the answer.
The harness requires a boolean `complete` value. It accepts `false` when it matches the frozen answer.
The graph merges its 32-file parse window in path order. The scoreboard does not gate peak records or parse time.
Impact use caps do not discard calls. Use-cut files count in `parse.files`, not `parse.unparsed`.
The coverage counts for `use_cap` and `use_edge_cap` are in `bounds.class_a`.

| Class | Graph checks | Rule |
|---|---|---|
| **HARD** | `graph.callers_recall`, `graph.kind_right` | Check the frozen calls and edge kinds for `callers`. |
| **HARD** | `graph.accounted`, `graph.exit` | Check coverage counts, completeness and exit code for `callers`, `impact` and `cycles`. Cycles also checks group counters and `out_of_scope` in the file totals. |
| **HARD** | `graph.path_valid` | Check the first frozen shortest chain in `(path, line)` order from A, the exact count of other chains, completeness and exit code. The independent role oracle checks each call and its holder against the pinned source. |
| **HARD** | `graph.impact_recall`, `graph.impact_role_right`, `graph.impact_files`, `graph.impact_contains_callers` | Check exact sites and their counts, roles and holders, and the paths and kinds in the file summary. Also check that impact contains the frozen caller keys. |
| **HARD** | `graph.cycles_exact` | Match frozen groups, their count, self-imports, internal pair kind sets, `load_time` and the frozen closed examples. |
| **HARD** | `graph.cycle_valid` | Use the independent import oracle to check each example. Require the first shortest cycle through the group's first member, with path order to break ties. |
| **HARD** | `graph.cycles_oracle_agree` | Match the oracle's full groups and self-imports, with every internal pair and its kind set, and each `load_time` flag. |
| **RATCHET** | `graph.edge_precision.<lang>`, `graph.true_precision`, `graph.assigned_share` | Use callers samples only. |
| **RATCHET** | `cost.graph_files_parsed`, `cost.graph_bytes_parsed` | Use the median parse counts from callers and path. |
| **RATCHET** | `graph.impact_ref_precision.<lang>`, `cost.impact_files_parsed`, `cost.impact_bytes_parsed` | Use impact NAME samples only. Check reference precision by language and median parse counts. |
| **RATCHET** | `graph.impact_path_ref_precision.<lang>`, `cost.impact_path_files_parsed`, `cost.impact_path_bytes_parsed` | Use impact PATH samples only. Check reference precision by language and median parse counts. |
| **RATCHET** | `graph.cycles_resolved_share`, `cost.cycles_files_parsed`, `cost.cycles_bytes_parsed` | Use cycles samples only. Pool the specifier counts and take the medians of `parse.files` and `parse.bytes`. |

For both impact modes, freeze sites from pinned source before you read the product output.
Record the hop, path, line, byte column, name, role and holder per site.
The independent role oracle checks the site facts against the pin before the harness runs the product. The harness grades exact coordinates and multiplicity.
For NAME, freeze the comparator keys in `callers` for the same name and depth.
Across the NAME entries, freeze at least one later-hop call that only a reference or import holder adds.
PATH has no same-seed `callers` comparator. Use `./` before a PATH that is also a bare identifier.
The file check compares the frozen paths with both the edge rows and the file summary.
Keep NAME and PATH samples separate. Neither mode adds samples to the callers, path or search ratchets.

For cycles, freeze each group's members and every internal `(from, to, kinds)` record from the pinned source.
Do not use the example or group kind list as a substitute for the pairs. A kind change outside the example can fail the gate.
Freeze `load_time` for each group and self-import. A missing flag does not count as `false`.
Close each frozen example with a repeat of its first path. The product JSON omits that repeat.
The frozen entries are `skim-G15`, `ripgrep-G15`, `flask-G16` and `zod-G15`.

The resolved share is the sum of `resolved` divided by the sum of `resolved + unresolved + refused + dropped + target_not_parsed`.
Pool these counts across the cycles pages. Do not take an average of shares. If the denominator is zero, omit the share row.
Cycles samples feed only the three cycles rows. The other graph and search rows do not use them.

A changed golden file, corpus pin, or HARD outcome (for example `xfail -> pass`) also means "bless required". A HARD
downgrade (`pass -> xfail`, or a blessed check, entry or corpus that no longer runs) is blessed like a RATCHET
regression: only with `--accept-regression "<reason>"`.

### The word rule

The oracle reads the query of a `[[lexical]]`, `[[concept]]`, `[[ident]]`, `[[pagination]]` or `[[prefix]]` entry as
`skim search` reads it with no case, boundary or pattern flag. `oracle.rs` (`LexicalQuery`) has its own copy of the
rule.

- ASCII whitespace separates the typed words.
- One word is exact: the case matters. A word that is typed two times in the same case is one word.
- A list ignores case. Words that differ only in ASCII case are one counted word. The 60 `COMMON_WORDS` (such as `the`
  and `where`) do not count, unless fewer than two words would remain. A list has at most 16 counted words.
- A file is in the ground truth when it holds every counted word.
- The list of skim can also hold partial files: files with only some of the counted words. A partial file takes a place
  in the list. The concept metrics, `concept.first_right_top5`, the order, the paging and the unique-path checks read it.
  The `lexical.*` checks, the occurrences and the line counts read only the files with every counted word.

The `occurrence-count` baseline counts the same words under the same case rule.

### What it does not cover yet

Manual adversarial dog-food (SEARCH-ADR-007) is still required for these:

- The text layout of the labelled view and the word view (`def` lines, section headers, the `other:` line, notices).
  The checks read the JSON envelope, the `-l` and `-c` output and the exit code.
- The `words` and `ignored_words` lists of a word answer. The file sets of the `lexical.*` checks show a difference in
  the word rule.
- Role precision outside the frozen names. `refs.call_precision` covers the names in `[[refs]]` entries only, and
  `roles.precision.<lang>` covers the names of `[[refs]]` and `[[clash]]` entries only.
- Call assignment outside the frozen clash entries. `clash.split_right` checks assignment precision; `clash.split_assigned` counts assigned frozen calls.
- The word-view `called_definitions` block. No check reads it; the links are by name, not resolved.
- Latency. It is INFO, because shared CI runners are noisy. The cost counters (`cost.*`) are the RATCHET.
- A corpus outside the four, and a file count above the largest corpus.
- Any new query flag, until it has golden entries here.

## Run it locally

Run from the workspace root; every default path is relative to it.

```bash
cargo build --release -p rskim                        # the binary under test
cargo run -p rskim-bench --bin scoreboard -- check --skim-bin target/release/skim
```

- The first run clones about 115 MB of full-history corpora into `.bench-corpus/scoreboard/` (gitignored), which
  takes about 30 s on a fast link.
- On macOS, run long checks under `caffeinate -i -s`. An unattended Mac can sleep in the middle of a run, and the
  per-call timers stop during sleep.
- Reports go to `target/scoreboard/report.{json,md}` (change this with `--out`).
- Follow CLAUDE.md's resource rules: never run two release builds at once.

| Subcommand | What it does |
|---|---|
| `run` | Runs every corpus and writes `report.json` + `report.md`. It never gates: exit 0 unless a harness error occurs. |
| `check` | `run`, then gates against `baseline.json` and `known_failures.toml`. This is what CI runs. |
| `bless --from <report.json> [--accept-regression "<reason>"]` | Rewrites `baseline.json` from a report (see [Blessing](#blessing)). |
| `golden-gen --corpus <name>` | Prints candidate `[[ident]]` entries for one corpus on stdout. Never run in CI. |

`run` and `check` take these flags:

- `--skim-bin` (default `target/release/skim`)
- `--corpus-dir` (default `.bench-corpus/scoreboard`)
- `--data-dir` (default `crates/rskim-bench/scoreboard`)
- `--only <corpus>`, a partial run that `bless` refuses
- `--out` (default `target/scoreboard`)

### Exit codes

| Code | Meaning |
|---|---|
| `0` | Gate passed (`check`), the run finished (`run`), or the baseline was written (`bless`). |
| `1` | Gate failure (`check`), or `bless` refused. |
| `2` | Harness error: network or clone verification, golden integrity, an invalid data file, a skim crash, timeout, unparsable output or `error` envelope, or a corpus changed by the run. A harness error is never reported as a regression, and no report is written. |

On a gate failure, stderr prints one `FAIL <check> [<ids>]: <message>` line per failure, and `report.md` lists them
under "Gate failures".

## The ledger (`known_failures.toml`)

```toml
[[xfail]]
issue = "#NNN"                          # a FILED ticket; placeholders such as #NEW are rejected
check = "pagination.has_more_honest"    # a HARD check's dotted name
ids = ["skim-G001", "skim-G002"]        # the exact failing ids, copied from report.json
note = "the cause, in one line"         # optional
```

| Outcome | Gate | What to do |
|---|---|---|
| Ledgered failure (**XFAIL**) | passes | Nothing. The ticket tracks it. |
| Unledgered failure (**FAIL**) | fails | Fix it. If it is a real bug you are not fixing in this PR, file a ticket first, then add an `[[xfail]]` entry with that number and the exact ids, and re-bless with `--accept-regression "<reason>"`: a blessed `pass -> xfail` is a downgrade. |
| Ledgered check that passes (**XPASS**) | fails, "promote" | Your change fixed it. Remove the id (or the whole entry) from `known_failures.toml`, then re-bless: `xfail -> pass` is a baseline change. |
| RATCHET value moved | fails, "bless required" | Re-bless. Improvements need no reason. Regressions need `--accept-regression "<reason>"`, which is recorded in `accepted_regressions[]`. A neutral value (a baseline reference column) needs no reason in either direction. |

A `(check, id)` pair may appear only once. An id that is not in the golden set, or a check that never runs on that
entry, is a golden-integrity error (exit 2), so a stale entry cannot silently XFAIL nothing.

## Blessing

`bless` rewrites `baseline.json` from a `report.json`. It refuses (exit 1) in these cases:

- a partial (`--only`) report;
- a report made from other golden files than the ones on disk;
- any `fail` or `xpass` record (fix the failure or ledger it first);
- a RATCHET regression or a HARD downgrade (`pass -> xfail`, or a blessed check, entry or corpus that no longer
  runs) without `--accept-regression`.

**Bless from the CI artifact**, because CI (ubuntu) is the platform that gates. Every `Search Scoreboard` run uploads
a `scoreboard-report` artifact (`report.json` + `report.md`, kept for 30 days):

```bash
gh run download <run-id> -n scoreboard-report -D /tmp/scoreboard-report
cargo run -p rskim-bench --bin scoreboard -- bless --from /tmp/scoreboard-report/report.json
# a regression you accept on purpose:
cargo run -p rskim-bench --bin scoreboard -- bless --from /tmp/scoreboard-report/report.json \
  --accept-regression "concept.p10 drops: three new cross-module concept queries"
git add crates/rskim-bench/scoreboard/baseline.json
```

Commit `baseline.json` in the same PR as the change that moved it. A local
`scoreboard run --out <dir>` report works the same way.

Promoting a fixed ledger entry therefore takes two steps:

1. Remove the entry, then push. The CI run fails with "bless required" (`xfail -> pass`).
2. Bless from that run's artifact, then push again.

## Adding a golden query

Golden data is declared **before** looking at skim's output (SEARCH-ADR-003), and CI never regenerates it. Each entry needs
an `id` that is unique and prefixed with `<corpus>-`. The existing id scheme:

- `L..` curated identifiers, `I..` generated identifiers;
- `C..` concepts;
- `S..` / `X..` / `K..` / `Z..` lexical cases, plus the seed's two-digit `G01` / `G02` language cases;
- `G0xx` pagination, `F0xx` prefix;
- `R..` frozen sites of one name (`[[refs]]`), `D..` a name with two or more definitions (`[[clash]]`), `Q..` stakes
  (`[[stakes]]`), and `<corpus>-Uxx` for exact definition text (`[[lookup]]`), with two ASCII digits in place of `xx`.
  See [Frozen answers](#frozen-answers-refs-clash-stakes-and-the-text-universe).

```toml
[[ident]]      # definition ranking: def.line must contain `query` at the pinned commit
id = "skim-L01"
query = "check_staleness"
def = { path = "crates/rskim/src/cmd/search/staleness.rs", line = 321 }
origin = "seed"               # seed | generated | curated

[[concept]]    # ranking: relevance is a regex over file text, written from the corpus source
id = "skim-C20"
query = "hook watchdog"
relevant = '(?i)hook[_\s-]*watchdog'
# optional: the one right definition, read by hand at the pin
# def = { name = "HookWatchdog", path = "crates/rskim/src/watchdog.rs", line = 12, first_line = 11, end_line = 20 }

[[lexical]]    # recall/precision edge case: every counted word of `query` must occur as a substring (the word rule)
id = "skim-X09"
query = "-D warnings"
category = "punct"            # substr | short | punct | case | lang | zero-hit
# lang = "toml"               # optional: passed as -t, applied by the oracle's own type table

[[pagination]] # --offset sweep per limit; full count must be <= min(limits) x 63
id = "skim-G009"
query = "elision marker"
limits = [3, 7, 20]

[[prefix]]     # --limit N must equal the first N rows of the full list
id = "skim-F005"
query = "staleness"
limits = [5, 20]
```

(The values above are illustrative; check each one against the pinned clone before you commit it.) The tables take no
other field. A field of the removed flags (`mode`, `near`, `flags` on a pagination or prefix entry) and the old `[[ast]]`
table are unknown fields: the load fails with exit 2.

Golden integrity runs before any query, and a violation is exit 2, never a gate failure. It checks:

- the pin matches `corpora.toml`;
- each `def.line` contains the query at the pinned commit;
- regexes compile;
- ids are unique, `zero-hit` entries have no ground truth, and pagination fits its bound;
- in a multi-word `[[pagination]]` entry, at least 3 files hold each typed word in the case as typed;
- the frozen-answer tables hold their rules ([Frozen answers](#frozen-answers-refs-clash-stakes-and-the-text-universe)):
  a `[[refs]]` site set that differs from the whole-word line set at the pin or has no `call` site, a `[[clash]]`
  with fewer than 2 definitions or no calls, a `first` path outside the universe, a `[[stakes]]` exit code that
  disagrees with the oracle's hit count and a `[[stakes]]` `lines`, `files` or `counts` entry with no matching line are
  all errors;
- each impact PATH hop-1 site or caller names a top-level declaration of the query file and is outside that file.
  At all hops, sites and callers must match the query file's language family.
  The independent role oracle reads the declarations from pinned source;
- every ledger entry refers to a real entry and check.

For identifiers, `scoreboard golden-gen --corpus <name>` proposes candidates: definitions from the role oracle with
exactly one site in the corpus, a name of at least 6 bytes, and 2–60 ground-truth files, ordered by
`sha256("<corpus>:<name>")`. Review the proposal, then paste it.

Adding any entry changes the golden hash, so the next `check` says "bless required". Bless from that run.

## Frozen answers: refs, clash, stakes and the text universe

Three golden tables and two concept fields freeze the answers a plain-word search must give (#540). Each frozen set
comes from `git grep -nw` at the pin plus a hand read of every line, never from skim's output. Each corpus holds 3
`[[refs]]` entries, 1 `[[clash]]` entry for a name with two definitions, 2 or more concept entries with `first`, and
17 `[[stakes]]` entries (the same subjects in each corpus). Zod holds a second clash entry, `zod-D02`, with three definitions.

Each corpus also holds `[[lookup]]` entries `U01` to `U10`. Zod also holds `zod-U11`. For each name, read the full
definition range at the pin by hand. Use `origin = "curated"`.

The oracle reads `-w` as `rg -w` does (`compile_whole_word` in `src/scoreboard/oracle.rs`, its own copy of the rule): the
pattern sits between two half word boundaries, and a word character is a character of the `regex` crate `\w`
(letters, marks, decimal digits, connector punctuation, join controls). `git grep -w` takes each byte from 0x80 up as a
non-word character, so on text that is not ASCII it gives other lines: it matches `cafe` in `cafeé`, and `rg -w` does
not. A site that `git grep -nw` froze and the oracle rejects fails golden integrity (exit 2). Settle it by hand, not by
a change to the oracle.

| Table | Holds | Integrity (exit 2 when broken) |
|---|---|---|
| `[[refs]]` | `id`, `query` (a bare identifier), `def {path, line}`, `sites [{path, line, role}]`, `origin`. Every line that holds the name as a whole word, with its role: `def`, `call`, `ref`, `import`, `comment`, `string` or `text`. | The `sites` equal the whole-word line set of the query over the text universe at the pin, `def` is one of them, and at least one site has the role `call`. |
| `[[clash]]` | `id`, `query`, `defs [{path, line}]` (2 or more), `calls [{path, line, def}]`, `split`, `origin`. A name with two or more definitions. `def` of a call is an index into `defs` or `"unassigned"`. | At least 2 `defs` and at least 1 call; each call index is in range; every def and call line holds the name as a whole word; `split` is `"none"` or `"exact"`. With `"exact"`, every call must have a definition index. With `"none"`, calls can be `"unassigned"`. |
| `[[stakes]]` | `id`, `query`, `flags` (rg-style, from a closed list), `expect` (`lines`, `files`, `counts` or `exit`) and `exit` for `expect = "exit"`. A plain-text query judged against the regex oracle. | `exit` is present exactly when `expect = "exit"`, and it is `0`, `1` or `2`. `1` needs no matching line in the text universe, `0` needs one, and `2` needs a query or flag set that the oracle rejects. A `lines`, `files` or `counts` entry needs at least one matching line, because an empty oracle answer passes any output. |
| `[[concept]]` `first` | An optional list of paths: the files that hold the answer to a plain-word question. A concept entry without `first` still loads. | Each path is a file of the text universe at the pin. |
| `[[concept]]` `def` | An optional `{name, path, line, first_line, end_line}`: the one right definition for the question. An entry without `def` is not graded, and a TOML comment gives the reason. | The path, range and size rules of `[[lookup]]` apply. The name line contains `name` as a case-sensitive whole word. If `first` exists, it contains `def.path`. |
| `[[lookup]]` | `id`, `query` (a bare identifier), `def {path, line, first_line, end_line}`, `origin` (`seed`, `generated` or `curated`). `line` is the name line. The range is inclusive and line numbers start at 1. | The ID matches `<corpus>-Uxx` and is unique across all tables. The path belongs to the pinned text universe, and `1 <= first_line <= line <= end_line` fits in the file. The name line contains the case-sensitive query as a whole word. The range has at most 200 lines and 24,000 UTF-8 bytes, with line ends. Missing or unknown fields fail the load. |

```toml
[[lookup]]
id = "skim-U01"
query = "lookup"
def = { path = "lib.rs", line = 3, first_line = 2, end_line = 4 }
origin = "curated"
```

The example uses a sample file. Use the path and line numbers from the pinned file in a real entry.

The `ripgrep-D01`, `zod-D01` and `zod-D02` clash entries use `split = "exact"` from a hand read at their pins.
The `flask-D01` and `skim-D01` entries keep `split = "none"`.
A frozen definition index states a call target, not a requirement that the search assign every call.
The search can assign a call to the one callable definition in its file when the call shape fits.
The other calls are not split. The search adds `def_line` only to assigned occurrences, with the definition's name line.

The stakes flags are `-g`, `-t`, `-l`, `-c`, `-E`, `-F`, `-i`, `-S`, `-w` and `-C`. The runner sets `--json`, `--limit`,
`--offset`, `--root` and `-h` itself, so an entry must not repeat them. `-l` and `-c` cannot be combined with `--json`,
so those calls read the text output. A stakes query with ASCII whitespace needs `-F` or `-E`, because the search reads
a bare multi-word query as a list of words, which the line oracle cannot judge.

| Check | Class | Runs on | Passes iff / measures |
|---|---|---|---|
| `refs.recall` | HARD | `[[refs]]` | every frozen site is among the occurrences of the full list |
| `refs.calls_recall` | HARD | `[[refs]]` | every frozen `call` site is an occurrence labelled `call` |
| `refs.call_holder` | HARD | `[[refs]]` | at least one frozen call line qualifies, and each reported holder on a line that qualifies matches the oracle (see below) |
| `clash.defs_complete` | HARD | `[[clash]]` | every frozen definition is among `definitions.sites` |
| `clash.def_count` | HARD | `[[clash]]` | `definitions.count` equals the number of frozen definitions; an `at_least` count passes only as a valid lower bound (not above the frozen number, and within the files the parse budget left unlabelled) |
| `clash.calls_recall` | HARD | `[[clash]]` | every frozen call site of either definition is an occurrence labelled `call`, with or without an assignment |
| `clash.split_right` | HARD | `[[clash]]` | every assigned occurrence is a frozen `call` and names its frozen definition in its own file; `split = "none"` forbids every assignment. Missing assignments pass this precision check. |
| `clash.split_assigned` | RATCHET | `[[clash]]` with `split = "exact"` | sum of unique assigned frozen call sites, per corpus and aggregate; zero if all assignments disappear, absent for `none` |
| `lexical.recall_tracked` | HARD | `[[lexical]]` | every file of the text universe that holds the query is returned (no language allow-list) |
| `universe.accounted` | HARD | `[[refs]]` | `searched_files` plus each `left_out` reason count equal the oracle's counts for the text universe, reason by reason |
| `ident.def_first` | HARD | `[[ident]]` | `definitions.sites[0]` has the path and the line of the frozen `def` |
| `concept.first_right_top5` | HARD | `[[concept]]` with `first` | a frozen `first` file is among the first 5 files |
| `stakes.lines` | HARD | `[[stakes]]` with `expect = "lines"` | the matching lines equal the regex oracle's |
| `stakes.files` | HARD | `[[stakes]]` with `expect = "files"` | the matching files equal the regex oracle's |
| `stakes.counts` | HARD | `[[stakes]]` with `expect = "counts"` | the matching lines per file equal the regex oracle's |
| `stakes.exit` | HARD | `[[stakes]]` with `expect = "exit"` | the exit code equals the frozen one (`0` for a match, `1` for no match, `2` for a rejected query) |
| `lookup.def_text` | HARD | `[[lookup]]` | `skim search --def --json` exits 0 and reports `definitions.count = 1`, `definitions.at_least = false` and one site. The path and all three line numbers match the frozen site. The decoded `text` equals the pinned bytes, with line ends intact. The site has no `text_lines_hidden`. |
| `refs.call_precision` | RATCHET | `[[refs]]` | of the occurrences labelled `call`, the share that are frozen calls (4 dp); no value when the output labels no `call` |
| `roles.precision.<lang>` | RATCHET | role oracle (`rskim-oracle`) | of the `def`, `call` and `import` labels that the full lists of the `[[refs]]` and `[[clash]]` queries put on files of the language, the share whose line the role oracle lists for the same role and name (4 dp, pooled over the corpora). A label on a file outside the oracle universe counts as not confirmed. A language with no label has no value: at this commit `tsx`, `javascript` and `go` have none, because the four corpora give no labelled site in them |
| `cost.files_parsed_median`, `cost.bytes_parsed_median`, `cost.bytes_read_median` | RATCHET | search calls that state their cost, except `[[lookup]]` | the median of each work counter (lower is better); no value while the output states no cost |
| `bytes.rgw_text_median`, `bytes.rgw_first_correct_median` | INFO | `[[ident]]`, `[[concept]]` | output bytes of the `rg -nw` simulation (the search an agent types for a bare identifier): in total, and through the definition line. Recorded in `info.reference` of `report.json`, never gated |

### Concept definitions

For each concept entry with `def`, the harness runs the usual text search and `skim PATH --symbol NAME`.
If the binary supports `--tokens`, the harness also runs `skim search "QUERY" --def --tokens 1500`.
These text calls are separate from the full JSON search. These rows are RATCHET, exact, per corpus and aggregate:

| Row | Measures | Better |
|---|---|---|
| `concept.first_right_mrr` | the mean reciprocal rank of the first right file in the full list. A right file is in `first`, or is `def.path` if there is no `first`. A file that is not in the list gives 0. | higher |
| `concept.def_in_answer` | the share of graded entries whose definition shows in the default text answer: its whole name in the source snippet at the frozen place, or a pointer with the exact name, path and range | higher |
| `concept.def_graded` | the number of graded entries | neutral |
| `tokens.def_two_call_median` | the median cl100k tokens of the usual text search and the symbol read, stdout and stderr together | lower |
| `concept.def_body_complete` | the share of budget calls whose stdout holds the complete frozen source as exact, consecutive lines | higher |
| `tokens.def_budget_median` | the median cl100k tokens of the budget call, stdout and stderr together | lower |

A pointer can have no suffix or end with `, doc: WORD, WORD`. The `doc:` list needs at least one word, with no blanks or
commas inside a word. Either form can end with ` [doc limited]`. The `, called from PATH:LINE` suffix counts only in
the `called:` block.

The harness probes once per skim runner with `skim search NAME --tokens 1500`, without `--def`. It uses a name from a frozen definition.
Exit 0 with nonblank stdout confirms support. Exit 2 with empty stdout and the `skim search: unknown flag "--tokens"` diagnostic shows no support.
Without support, the harness skips the budget call and leaves both budget rows absent. Any other probe result is a harness error (exit 2).

A budget call must exit 0 and give UTF-8 on stdout. A missing or changed body is a miss, not a harness error.
A nonzero exit or invalid UTF-8 on stdout is a harness error (exit 2). A signal, timeout or spawn failure also gives a harness error.
If the symbol call fails or its output does not hold the complete frozen range, the run stops with a harness error (exit 2).
`info.concepts` of each corpus in `report.json` has the values per entry.

`bless` records both grades by question ID in each corpus's `concept_question_states` in `baseline.json`.
A missing budget call has a `null` body grade. `report.md` lists lost, gained, added and removed IDs for each grade,
in ID order, even when the mean stays the same. A loss or gain requires a grade on both sides.
If the baseline has no question states, the report says so and does not infer any changes.
These lists do not affect the gate or require `--accept-regression`.

The entries `C21` and higher come from a separate writer, who did not know the rank rule.
But the writer searched for names in the source first, so these questions are not fully blind.
Read their values as a comparison of two skim versions, not as the success rate of real questions.

**Call holders.** `refs.call_holder` grades frozen call lines that search labels `call` in the oracle's six languages.
For each reported holder, the name and inclusive line range must match at least one oracle call's holder.
That call must be to the query name in the same file and on the same line.
Each JSON occurrence must state both `holder` and `holder_range`. If either key is absent, the page fails to parse.
Two explicit `null` values match only an oracle call with no holder.
If the oracle finds no call to the query there, the site fails.

Zero graded sites fail the check. `refs.calls_recall` covers absent occurrences and absent `call` labels.

Lookup entries add only `lookup.def_text` to the gate. `results.unique_paths` runs on the other search tables, not on graph entries.
A RATCHET row with no value is absent from the report values: it fails nothing, and `bless` does not record it.

**The text universe.** One function, `text_universe` (`src/scoreboard/universe.rs`), gives the universe that
`lexical.recall`, `lexical.recall_tracked`, `universe.accounted` and the whole-word checks of golden integrity read. It
is every tracked text file of the work tree plus the untracked files that the ignore files allow, with no language
allow-list and no minified gate. Hidden and secret-bearing tracked files are in it: a plain-text search lists them, as
`git grep` does. A file leaves the universe only for a counted reason (`left_out`: `binary`, `not_utf8`, `too_large`,
`unreadable`, `vanished`, `outside_root`, `symlink`). The reason names equal the names in the search output.
`lexical.recall` and `lexical.recall_tracked` read the same data. Both stay under their names for the baseline and the
ledger.

**What the search output must state.** The adapter reads the `skim search --json` envelope. A file row gives its
`occurrences` with a `role` each, `definitions.sites` and `definitions.count`, the `searched_files` count and the
`left_out` counts, and the `parse` and `cost` counters. An unknown or missing role, a missing key or an `error`
envelope is a harness error (exit 2): a check whose data the output does not state never passes by default.

**Ledger.** A frozen-answer check that fails is a bug in the engine or in the golden data. Fix it. If you do not fix it
in this PR, file a ticket and ledger it (see [The ledger](#the-ledger-known_failurestoml)).

## Bumping a corpus pin

1. Set the new `commit` in `corpora.toml`: lowercase 40-hex, reachable from the repo's default branch.
2. Set the same `commit` in `golden/<corpus>.toml`. Re-verify every `def.line` against the new tree (integrity
   exits 2 on drift), and check that the concept regexes, zero-hit entries and pagination bounds still hold.
3. Run `check`. A local clone at the old pin fails reuse verification, and the harness deletes and re-clones it. It
   deletes only directories carrying its own marker. In CI, the corpus cache key hashes `corpora.toml`, so a new pin
   means a fresh clone.
4. Update the ledger ids for that corpus from the new `report.json` (file tickets for new failures first), then
   bless.
5. Update `rivals/tasks/<corpus>.toml` for the new pin. The offline rivals test fails until the task file matches the pin.

The skim corpus is bumped only by hand, together with a bless. It never tracks the live tree. The golden entries
of the skim corpus name files at its pin, so a path such as `crates/rskim/src/cmd/search/staleness.rs` can be a file
that the current work tree no longer holds.

## CI

Two jobs in `.github/workflows/ci.yml` run the gate: `changes` (**Detect Search Changes**) and `scoreboard`
(**Search Scoreboard**).

- **When it runs.** The scoreboard always runs on `workflow_dispatch` and on pushes to `main`. It never runs on pushes
  to `feature/*` or `wave/**`, because their pull-request run gates. On a pull request it runs only if the PR's own
  change set matches the `SEARCH_PATHS` filter below. The diff includes the old path of a file that the PR renames.

  ```sh
  SEARCH_PATHS='^(crates/rskim/src/cmd/search/|crates/rskim/src/cmd/graph/|crates/rskim/src/cmd/registry\.rs$|crates/rskim/src/cmd/mod\.rs$|crates/rskim/src/cmd/safe_fs\.rs$|crates/rskim/src/cmd/execution\.rs$|crates/rskim/src/cmd/dispatch\.rs$|crates/rskim/src/output/mod\.rs$|crates/rskim/src/main\.rs$|crates/rskim/src/debug\.rs$|crates/rskim/src/analytics/mod\.rs$|crates/rskim/src/analytics/schema\.rs$|crates/rskim/src/tokens\.rs$|crates/rskim/Cargo\.toml$|crates/rskim-core/|crates/rskim-bench/|crates/rskim-oracle/|crates/rskim-research/|crates/rskim-tokens/|Cargo\.(toml|lock)$|\.github/workflows/ci\.yml$|\.github/actions/setup-rust/)'
  ```

  - `crates/rskim/src/cmd/search/`, `crates/rskim/src/cmd/graph/`, `crates/rskim-core/`, `crates/rskim-bench/`,
    `crates/rskim-oracle/`, `crates/rskim-research/`, `crates/rskim-tokens/` (the counter of `--tokens`);
  - the other `rskim` files that search or graph needs: `crates/rskim/src/cmd/registry.rs` (subcommand names),
    `crates/rskim/src/cmd/mod.rs`
    (`is_repo_relative_safe`), `crates/rskim/src/cmd/safe_fs.rs` (`read_regular_bounded`, the bounded read of
    every file, and `write_atomic`), `crates/rskim/src/cmd/execution.rs` (`StdoutStatus`, `pipe_closed_exit` and the stdout
    writers), `crates/rskim/src/cmd/dispatch.rs` (dispatch for `search` and `graph`), `crates/rskim/src/debug.rs`
    (`is_debug_enabled`, `debug_log!`), `crates/rskim/src/output/mod.rs` (`elision_marker_with_remedy`),
    `crates/rskim/src/analytics/mod.rs` (`AnalyticsConfig`) with the `crates/rskim/src/analytics/schema.rs` and
    `crates/rskim/src/tokens.rs` it compiles in, `crates/rskim/src/main.rs` (dispatch) and `crates/rskim/Cargo.toml`;
  - the root `Cargo.toml` / `Cargo.lock`;
  - `.github/workflows/ci.yml` and `.github/actions/setup-rust/` (the pinned Rust version of every Rust job).

  If search or graph adds a `crate::` import from another `rskim` file, add that path to both copies of `SEARCH_PATHS`.
  The copies are here and in the CI `changes` job. Keep them identical.
  To find imports, use the command below and read each `use crate::{…}` group.

  ```sh
  git grep -h -o -P 'crate::[a-z_]+(::[a-z_]+)*' -- crates/rskim/src/cmd/search crates/rskim/src/cmd/graph
  ```

  Map `a::b` to `a/b.rs` or `a/b/mod.rs`. The filter already lists the directories for the frozen answers and oracles.

  A PR outside these paths skips the job, and GitHub reports a skipped job as passing.
- **Binary.** Build Check uploads its release `skim` as the `skim-release` artifact (kept 1 day). The scoreboard
  downloads it and restores the exec bit. The scoreboard itself is built in the dev profile, where the root
  `Cargo.toml` optimises the `tree-sitter` runtime (`[profile.dev.package.tree-sitter] opt-level = 3`).
- **Fail closed.** If change detection fails, or Build Check fails on a run that touches a search path, the
  scoreboard job still runs, and its first step fails it. A failed build can never turn a search PR's gate into a
  green skip.
- **Caches.** The corpora are cached under a key on `corpora.toml`'s hash, and are saved only by a successful run.
  The scoreboard's cargo build has its own key prefix (`v0-rust-scoreboard-`), and only main saves it.
- **Output.** `report.md` goes to the job's step summary. `report.json` + `report.md` are uploaded as the
  `scoreboard-report` artifact (kept 30 days).
- **Timeout:** 25 minutes.
