---
feature: cmd-graph
name: Code Graph
description: "Use when you change skim graph callers, graph bounds, or the corpus count run. Keywords: callers, call graph, bounds, admitted files, completeness."
category: architecture
directories: [crates/rskim/src/cmd/graph/]
created: 2026-12-03
updated: 2026-12-03
---

# Code Graph

## Rules

- **KB-INV-1** Count admitted files only after the extension has a call grammar and the contained read returns text.
- **KB-INV-2** Derive graph bounds from the largest uncapped count across the pinned corpora and frozen inputs, not from a single query.
- **KB-INV-3** Keep `MAX_COMPLETENESS_REREAD_BYTES` equal to `GRAPH_PARSE_BUDGET_BYTES`.
- **KB-AP-1** Do not use the served page to measure traversal work. Use the unpaged counters.

## Overview

The graph builds from contained reads of code files. A callers query walks the graph in reverse, then checks for possible calls in files with incomplete coverage.

## Graph bound basis

B5a used the pinned clones below and the debug binary at `91202fef`. Each seed ran at depths 1, 2 and 3 with `--json --limit 1`. These counters do not use the clock or the page size. The lane record `graph-bounds-2026-12-03.md` holds the seed list, full pins, commands and completeness results. Its adjacent data directory holds the raw output and exit codes.

The first nine rows show callers maxima. The last row shows path maxima from the P2a run.

| Counter | skim `b8a0a794` | ripgrep `4519153e` | Flask `7374c85d` | Zod `bbc68f99` | Chosen bound |
|---|---:|---:|---:|---:|---:|
| Admitted files → `GRAPH_PARSE_BUDGET_FILES` | 631 | 103 | 84 | 410 | 2,048 |
| Planned bytes → `GRAPH_PARSE_BUDGET_BYTES` | 13,558,087 | 1,769,140 | 589,852 | 2,419,582 | 33,554,432 |
| Call sites per file → `MAX_CALLS_PER_FILE` | 2,628 | 2,709 | 597 | 1,322 | 8,192 |
| Graph edges → `MAX_EDGES_TOTAL` | 133,685 | 20,257 | 3,915 | 34,759 | 524,288 |
| Expanded names per hop → `MAX_NAMES_PER_HOP` | 2,973 | 422 | 205 | 46 | 8,192 |
| Visited nodes → `MAX_NODES_VISITED` | 6,910 | 1,216 | 471 | 451 | 16,384 |
| Walked edges → `MAX_EDGES_WALKED` | 14,709 | 6,321 | 897 | 4,437 | 32,768 |
| Pattern bytes → `MAX_PATTERN_BYTES` | 192,231 | 12,160 | 0 | 736 | 524,288 |
| Re-read bytes → `MAX_COMPLETENESS_REREAD_BYTES` | 3,574,769 | 1,453 | 0 | 344,819 | 33,554,432 |
| Shortest chains → `MAX_CHAINS_COUNTED` | 13 | 16 | 14 | 2 | 32 |

D2 uses the smallest power of two at or above twice the largest count. It replaces the first gate's "smallest round value". This margin can approach four times the measured count. The graph edge bound is about 3.9 times 133,685. D6 limits the parse budget to 2,048 files and 48 MiB. Neither cap lowers the D2 result. The re-read bound follows the parse byte bound by D7.

The peak rule is `MAX_EDGES_TOTAL + MAX_SCAN_THREADS × MAX_CALLS_PER_FILE`. At these bounds it gives 589,824 live records. On arm64, the kept edges and task rows account for at most 26 MiB of record payload. Names, container spare capacity and parser state are separate. The largest walk cell (`new`, depth 3 on pinned skim) had a debug RSS of 127,959,040 bytes. That single value is not a memory limit.

The spike measured about 16 ms per MB for parse and extract on one machine. At that rate, 48 MiB takes about 0.8 s. These are bounded defaults, not empirical thresholds or timing guarantees.

## Path count run

P2a used the same pins and the debug binary at `9598dc23`. All 12 pairs use B5a seed names. The lane record `graph-bounds-2026-12-03.md` shows their whole-word counts and the raw data location.

| Corpus | From | To | Hops | Shortest chains | `complete` |
|---|---|---|---:|---:|---|
| skim | `fmt` | `new` | 3 | 3 | false |
| skim | `guarded_transform` | `new` | 3 | 13 | false |
| skim | `run_parsed_command` | `new` | 1 | 2 | false |
| ripgrep | `trim_ascii_prefix` | `new` | 2 | 2 | false |
| ripgrep | `new` | `arg` | 2 | 16 | true |
| ripgrep | `parse_low_raw` | `new` | 1 | 1 | true |
| Flask | `send_static_file` | `get` | 3 | 2 | true |
| Flask | `index` | `get` | 2 | 14 | true |
| Flask | `get` | `route` | 2 | 1 | true |
| Zod | `safeParse` | `mergeValues` | 3 | 1 | false |
| Zod | `parse` | `mergeValues` | 2 | 2 | false |
| Zod | `parse` | `safeParse` | 1 | 1 | false |

No path query reached a bound except the two expected skim file cuts. No path maximum exceeded a callers maximum for a shared counter. The highest chain count was 16, so D2 sets the bound to 32. The chain count uses one scalar per route. Its bound does not change the peak record bound.

## Pinned skim re-count

The spike counted 639 tracked files with code extensions on `b8a0a794`. It excluded two files: `crates/rskim-search/src/ast_weights.rs` (`too_large`) and `crates/rskim-search/src/weights.rs` (`parse_cap`). Thus it parsed 637 files and 13,562,409 bytes. No measured rule yields 635.

D1 excludes the seven SQL files. Of the 632 files with a call grammar, 631 passed the initial read and count as admitted. The parse then left out `weights.rs`. The new binary parsed 630 files and 13,558,087 bytes. The SQL files account for all 4,322 fewer bytes. These D1 counts replace the first gate's "630 (637 with SQL)". The parser returned trees with errors for 24 skim files. They still count as parsed and join the class A re-read.

| Seed | `complete`, depth 1 / 2 / 3 |
|---|---|
| `build_risk_rows` | true / false / false |
| `compute_stability` | true / true / false |
| `contains` | false / false / false |
| `fmt` | false / false / false |
| `format_duration_ms` | true / true / true |
| `guarded_transform` | true / false / false |
| `new` | false / false / false |
| `parse` | false / false / false |
| `path` | false / false / false |
| `run_parsed_command` | false / false / false |
| `strip_ansi` | false / false / false |
| `user_has_flag` | false / false / false |

## Anti-Patterns

- **KB-AP-1** A page cut is not a walk cut. Use `cost` and `bounds` to check that a measured maximum is not a cap. If a provisional cap fires or a measured count equals it, raise that provisional limit and repeat the count.

## Key Files

- `crates/rskim/src/cmd/graph/build.rs` — parse and record bounds.
- `crates/rskim/src/cmd/graph/walk.rs` — traversal bounds.
- `crates/rskim/src/cmd/graph/complete.rs` — pattern and re-read bounds.
- `crates/rskim-bench/scoreboard/corpora.toml` — full corpus pins.

## Related

- [Search command](../cmd-search/KNOWLEDGE.md) — shared file universe and contained read.
- [Search scoreboard](../search-scoreboard/KNOWLEDGE.md) — pinned corpus workflow.
