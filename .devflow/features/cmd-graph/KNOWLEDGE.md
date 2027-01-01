---
feature: cmd-graph
name: Code Graph
description: "Use for skim graph callers, impact, shortest call chains, the shared read or walk, or corpus counts. Keywords: impact PATH, call graph, use rows, name_only, complete, bounds."
category: architecture
directories: [crates/rskim/src/cmd/graph/]
created: 2026-12-03
updated: 2026-12-29
---

# Code Graph

## Rules

- **KB-INV-1** Count admitted files only after the extension has a call grammar and the contained read returns text.
- **KB-INV-2** Derive graph bounds from the largest uncapped count across the pinned corpora and frozen inputs, not from a single query.
- **KB-INV-3** Keep `MAX_COMPLETENESS_REREAD_BYTES` equal to `GRAPH_PARSE_BUDGET_BYTES`.
- **KB-INV-4** Use the shared root, universe and contained read through `graph/read.rs`. Never open a path from the walk or completeness check.
- **KB-INV-5** Reuse the search assignment predicate. Keep `assigned` local to one file. Keep each family and namespace separate in the walk.
- **KB-INV-6** Apply class A and class B coverage rules before page or text cuts. An incomplete query can still find calls or a chain.
- **KB-INV-7** Select a single shortest path from the A end. Count alternatives by layer, not by enumeration.
- **KB-INV-8** Keep source text and trees inside the parse task. The result carries bounded names and numeric records only.
- **KB-INV-9** Verify the file stamp before text can print. A failed verification must not discard the edge or disclose the new text.
- **KB-INV-10** Keep non-call rows and their hidden-holder counts in the impact seed hop. Do not assign them or read them on later hops.
- **KB-INV-11** Charge cycles bounds on raw specifier rows. Resolve the first listed target before you check endpoint eligibility. Keep all kinds on each retained pair.
- **KB-AP-1** Do not use the served page to measure traversal work. Use the unpaged counters.
- **KB-AP-2** Do not use print or debug macros in graph. A closed stderr must not change the exit code.
- **KB-AP-3** Do not use `UsageError` with `Display` in graph. That form adds the search prefix.

## Overview

`skim graph` reads and parses code files for each query. Call and use walks follow edges in reverse.
`cycles` resolves static imports and finds groups in the directed file graph. Each operation checks files with incomplete coverage.
Graph starts no program, writes no file and records no analytics row. `graph` is both KNOWN and META, so passthrough does not start a PATH program named `graph`.

## Read and build

1. `GraphSource::open` in `read.rs` calls the shared `resolve_scan_root` with `GRAPH_ROOT_WORDS`, then calls `list_universe_with`.
2. It filters by extension and `has_call_grammar` before it creates `Containment`. It does not read a `parse.not_code` candidate or use a shebang for admission.
3. The build first reads code candidates through `GraphSource::read`. Only `Read::Text` contributes to `parse.admitted`.
4. The planner uses path order and charges the parse budget from the first read's lengths. It uses search's `PER_FILE_PARSE_CAP` (1 MiB).
5. Each parse task re-reads with the same owner. It checks length and digest before extraction. `Extract::Calls` leaves use extraction off. `Extract::CallsAndUses` borrows the seed set and requests seed-name use rows from the same cursor walk as calls.
6. `parse_window` gives the scan pool up to 32 jobs. Each queued, active or completed job holds one slot. The caller merges the oldest slot in path order, then submits a new job. The total call cut gives `edge_cap` to that file and all later jobs. At that cut, the read and per-file counters include the rest of the counter group. This group controls counters only, not task starts.

Call, use and seed reads parse Rust with `parse_macro_items`, so they see the items in brace macro blocks. The two-tree rule and its bounds are in [symbol-read](../symbol-read/KNOWLEDGE.md#rust-macro-blocks-macro_itemsrs). Cycles uses the plain parse. The graph parse byte counters do not include the extra parses.

Use the same candidate index for the build, coverage re-read and usage re-read. See cmd-search KB-INV-6 and KB-INV-12.
`not_code + out_of_scope + code left_out + admitted = candidates`, before the count of paths left out during enumeration.
`out_of_scope` is zero for operations other than cycles.
`files + sum(unparsed) = admitted`. A recovered syntax tree counts in `files` and `parse.syntax_error`. A file that loses use rows counts in `files`. Neither belongs in `parse.unparsed`.

`TaskResult` uses a name table of `Name` values and numeric rows. `Name::new` enforces `MAX_NAME_BYTES` (256 bytes).
A task drops its source and tree before it returns. It does not keep a source slice, path string or usage line.
`graph_source_enforces_the_read_owner_and_shared_assignment` in `contract_tests.rs` checks production modules throughout `cmd/graph`, including subfolders.
The guard requires the shared predicate call and rejects direct I/O, subprocesses, and print and debug macros.
The guard rejects file and folder symlinks, production `#[path]` redirects and `include!`. It skips a `*_tests.rs` file only when a top-level declaration has `#[cfg(test)]` and resolves to that file in `cmd/graph`.
It bans `exists`, `try_exists`, `is_file`, `is_dir`, `is_symlink`, `metadata`, `symlink_metadata`, `read_link` and `absolute`.
It bans `dirs`, `libc`, `ignore` and `tempfile` paths and imports. The grouped `use` check also rejects `fs`, `process`, `gix` and `env`.
Only `read.rs` may use `std::env::current_dir`. The guard permits `env!` and `option_env!`.
It rejects `Plain` and `OwnMember` tokens in graph production code. The shared predicate owns that rule.
It checks `TaskResult` field types against an allow-list of `Name`, `Reason`, integers, integer ranges and vectors of permitted types.

## Nodes, keys and edges

- A node identifies a holder by candidate path, name and first line. An edge at file scope has no holder node.
- A callee key is `(family, namespace, name)`. TypeScript, TSX and JavaScript share one family. C and C++ do not share a family.
- The function (`fn`) and `macro` namespaces stay apart. Constructor calls count as function calls. A call inside a Rust macro argument is not in the macro namespace.
- The graph skips C++ qualified calls and template calls, scoped Java constructors, and C# generic calls. These forms are outside `complete`.
  `pending_call` rejects the C++ and Java compound keys. The graph does not add wrapper rules that would change search labels.
- Each edge is a site with a path, a one-based line and a zero-based byte column. Its `EdgeRole` is `Call`, `Ref` or `Import`.
- `TaskResult.rows` stores fixed-width integer records. Use `Row::call` or `Row::use_site` to write them and `Row::decode` to get a typed `RowView`.
  `RowView::Use` has a `UseRole`, not a definition or call namespace. `RowHolder` distinguishes absent, long and named holders.
- The merge puts calls in `Graph.edges` and non-calls in `Graph.uses`. It keeps separate hidden-holder maps for the two sets.
  See cmd-graph KB-INV-10. A callable holder of a ref or import can lead to a call that callers alone cannot find.
- The build borrows the `SeedSet`. The shared `walk_layers` takes it by move and returns it in `Walk`.
  The seed constructor returns a usage error if the name exceeds the byte limit. It does not return an empty set.
  Completeness reads the seeds first, even if no key exists. The report reads the same seeds.
- `assigned` adds the same-file definition line if the unique declaration and shared shape, import and block rules permit it (cmd-search KB-INV-5).
  If the declaration has `scope`, the callee must lie inside it. Every other edge is `name_only`. A link between files never resolves an import or a type.
- In NAME mode, each seed name starts all matching family and namespace keys, even keys with only hidden long-holder edges.
  PATH mode starts only eligible keys (see Impact PATH).
  Only a callable holder can start the next hop, with a function key in the same family. A container or file-scope edge is terminal.
- `walk_layers` marks an edge to a fully expanded key as a back edge. It does not expand that key again.
  In PATH mode, a later hop can visit target-file calls that hop 1 did not visit. Skipped keys do not return in a later hop.
  The walk counts hidden long holders first to keep its hidden counts separate.

## Command contracts

```text
skim graph callers NAME [--depth N] [--limit N] [--offset N] [--json] [--root DIR]
skim graph impact NAME|PATH [--depth N] [--limit N] [--offset N] [--json] [--root DIR]
skim graph path A B [--json] [--root DIR]
skim graph cycles [--json] [--root DIR]
```

For names, use a bare identifier of at most `MAX_NAME_BYTES` bytes. Omit `!` from a macro name. Use `--` to end flags.
Bare `skim graph` prints help. Use `skim ./graph` to read a file named `graph`.
The parser refuses unknown flags and out-of-range numbers; it does not clamp them.

### Callers

`callers` walks one hop by default. `--depth` accepts 1 to `MAX_DEPTH` (3).
`--limit` accepts 1 to search's `MAX_LIMIT` (1,000,000), with a default of 100. `--offset` accepts 0 to `u32::MAX`.
After hop 1, a local assignment must match a callable holder from the preceding hop in that file. A function variable inside a block is a call target, not a holder. Its calls show under an enclosing named function or container, or at file scope if neither holds them. The renderer orders each hop by assigned edges first, then path, line, column and key.
The page spans the hops. JSON `nodes` lists only holders on the page; `hops` and `bounds` account for the rest.
An offset can leave an empty page after a successful walk. The exit code depends on the unpaged result.

### Impact NAME

`impact NAME` uses the callers depth and page rules. It starts in every family and namespace that has a matching key.
Hop 1 gives a call, reference or import for each non-definition use. A function variable's declared name is not a reference. Two symbols with the same name both count.
Hop 2 and later use the callers walk from the callable holders in the preceding hop. These keys stay in the same family.
File scope and non-callable holders stop the walk. A file-scope use has `holder: null`.
If a holder is not callable, the JSON holder has `callable: false`. A ref or import has `definition: null`.

The text groups rows by hop and path, then lists assigned rows first, then sorts by line and byte column.
The JSON `query` names the input and its depth and page. `seeds` lists the seed names.
The text and JSON file summaries count roles and distinct holders across the unpaged walk.
For test marks and JSON `file_kind`, see cmd-search KB-INV-14.
The text bound can cut edge rows or file summaries. See cmd-graph KB-INV-6 and cmd-graph KB-AP-1.

### Impact PATH

`skim graph impact PATH` uses top-level declaration names from one listed code file as seeds. It uses the same depth and page flags as NAME.
A bare identifier selects NAME. Other arguments select PATH. Use `./` to force PATH.
PATH is UTF-8 text relative to the graph root. Skim strips one initial `./` and refuses absolute paths and `..` components.
Use `--` before a PATH that starts with a dash. A subfolder `--root` limits the answer to that subtree.
Barrel re-exports, anonymous default exports and members do not supply seeds. Use `impact NAME` for a member.
PATH impact does not list the files that import PATH.
Two symbols with the same name both count. Skim does not resolve imports or types.
Only callable holders start the next hop. The walk stops at file scope or at a non-callable holder, such as a class or struct body.

**Lookup.** `GraphSource::target` checks `MAX_TARGET_PATH_BYTES`, then refuses control characters and invalid path components.
It searches the listed code and non-code paths. It requires an exact byte match after the initial `./` strip.
It neither probes the disk nor canonicalizes the argument. A folder or an absent path has no match.
A listed non-code path has no call grammar. A listed code path uses `GraphSource::read` by candidate index.
A contained read can still leave the target out. See cmd-graph KB-INV-4 and cmd-search KB-INV-6.

**Seed scan.** The read must return text within `PER_FILE_PARSE_CAP`. `Labels::seed_scan` uses the shared parser input guard.
Exclude declarations within unnamed functions, closures, classes, object literals and TS or JS blocks while the tree is still available. A Python def under a module-level `if`, `try` or `with` stays a seed.
A Go blank identifier and a TS or JS loop-local name do not supply seeds. A `var` in a module-level `for` initializer remains a file binding.
C and C++ function declarators have no direct name field under the shared declaration rule. Use `impact NAME` for these functions.
Call the public `rskim_core::scan_top_level_declarations` with a syntax tree and its source text.
Its private range sweep uses source order and a stack of open non-leaf ranges.
Remove ranges that end at or before the current start. Keep a declaration only if it has no container and the stack is empty.
This is one extra parse of one file. Charge its bytes to `parse.seed_bytes`, not to `parse.bytes` or `parse.files`.
Keep only names, loss flags and the seed stamp after the scan. See cmd-graph KB-INV-8.

| Scan state | Result |
|---|---|
| `Failed` | A lookup, read or parse error gives `TargetMiss` and exit 2. Skim quotes the argument in the error. No build runs. |
| `Verified` | The scan completes with no syntax error and no name loss. The result can still lose seeds at selection or fail target checks. |
| `Partial` | Truncation, a syntax error or a name that exceeds `MAX_NAME_BYTES` gives partial names, even if the set is empty. |

`SeedSet::select` sorts valid names by bytes and removes duplicates. It keeps the first `MAX_SEEDS` for the build, walk, matcher and report.
`SeedLoss` counts distinct valid names before the cut as `demand`. It also records `kept`, `cut`, `long`, scan flags and `target_changed`.
JSON `query.path` gives the quoted listed path. `query` also gives `seed_demand`, `seed_kept`, `seed_cut`, `seed_long` and `seed_scan`.

**Target status.** `TargetFile` keeps the candidate index, family and seed stamp. `TargetStatus` records change evidence from the build.
Compare the first build read with the seed stamp. A left-out result or a different stamp sets `changed`.
A parse read error with reason `changed` also sets it, even if the build discards that job's rows after a cut.
If a class A re-read of the target occurs, compare it with the seed stamp as well.
With no names, skip class A matches but still check the stamp of a class A target. A change after the final read can go undetected.

**Hop 1.** Only a site outside the target file and in its language family can enter the seed hop or spend its limits.
Apply the same rule to hidden long-holder counts. The build keeps the target file's calls and keeps their long-holder counts apart.
The build does not extract references or imports from the target or from other families. These rows do not spend `MAX_USES_PER_FILE` or `MAX_USES_TOTAL`.
Later hops can list target-file calls. If an `ExpandedOutsideTarget` key recurs as a callable holder key, visit only its target-file calls.
References and imports stay at hop 1. See cmd-graph KB-INV-5 and cmd-graph KB-INV-10.
Test marks use only file paths. A Rust inline test module counts as source unless the file path marks it as a test.

**Empty answer.** Run the build for every non-failed scan, even with no seeds. Decide the empty answer after the coverage check.
With no seeds and `complete:true`, exit 1 and give the note `0 top-level declarations in PATH`.
With no seeds and `complete:false`, exit 1 and give the coverage notice.

### Path

`path A B` requires two different names. Equal names exit 2 with a hint to use `callers`.
The `--depth`, `--limit` and `--offset` flags each exit 2 for `path`. It uses `MAX_DEPTH` (3).
The walk starts at all keys for B. It stops after the first full layer that contains a visible holder named A in that family's walk.
The selected chain runs from A to B. Its hop numbers still refer to the distance from B, so they decrease in `chain`.
The walk does not cross families. Each intermediate holder must be callable.
A function variable inside a block cannot start a chain as a holder. If no chain exists and A has such a definition, exit 1 and report the local count out of all callable definitions of A. The notice explains the holder rule. It appears on stderr and in JSON `notices`, even if `complete` is false.

If several shortest chains exist, compare their `(path, line)` sequences from A. Select the first sequence, then use walk order if the sequences match.
The chain is `name_only` if any hop is `name_only`. A hop to a holder in another file cannot use a local definition of that name. The result does not prove the calls resolve at run time.
`select_chain` uses a saturating sum per callable key and layer. It retains a first edge for reconstruction and never lists alternative chains.
`MAX_CHAINS_COUNTED` caps the total at 32. The extra internal count value distinguishes exactly 32 from more than 32.
Above the cap, text says `at least 31` other shortest chains and prints a notice. JSON gives `other_chains: 31` and `other_chains_capped: true`.
This cap does not change `complete`. Use `callers` on each hop for more sites.

### Cycles

`cycles` accepts `--json` and `--root`. It takes no positional argument. The depth and page flags do not apply.
`build` selects `Extract::Specifiers`. It filters to TS, JS and Python before the first read. The other call-grammar candidates count as `out_of_scope`, not `not_code`.
The filter keeps the original candidate indices. Parse jobs and coverage re-reads still use `GraphSource::read` with those indices.
The resolver uses dense vertex IDs for parsed in-scope files. It assigns them in native path byte order. Groups convert them back to candidate indices for output.

The raw-row limits apply before resolution, rejection counts and pair deduplication. See cmd-graph KB-INV-11.
The per-file walk runs until `MAX_SPECIFIERS_PER_FILE`. Above it, `SpecifierCap` leaves the file unparsed with reason `specifier_cap`.
The path-ordered merge charges `MAX_IMPORT_EDGES_TOTAL` on every extracted row of each retained file, even a rejected row or a later duplicate.
If the next file would exceed the total, that file and all later parse jobs get `import_edge_cap`.
These cuts make `complete` false even without a match in the re-read. See [Cycles bounds](#cycles-bounds) for the count basis.

`cycles.rs` uses an iterative Tarjan pass on the retained pairs. It reports a group for each cyclic strongly connected component.
A singleton with a self-edge goes in `self_imports`. A self-edge inside a multi-file group stays in that group's `pairs`.
Members are sorted by native path bytes. Each list of groups is sorted by the first member.
Pairs are sorted by `(from, to)` in the same order. Each pair keeps the union of all its kinds.
The kind order for each pair and group is `value`, `type`, `load`, `type_checking`, `local`.

The example is the shortest return to the group's first member. A breadth-first walk visits neighbors in path order to break ties.
The text view closes the example with its first member if the full example fits. JSON omits the closing repeat.
`example_edges` is the edge count, which equals the length of the JSON `example` array.
The text view lists at most `MAX_GROUPS_LISTED` multi-file groups, then self-imports. The group limit does not count self-imports.
Per block, `MAX_MEMBERS_LISTED` caps the member list and `MAX_EXAMPLE_EDGES_LISTED` caps the example.
Each limit that cuts the list gives an exact `N more` marker with its own unit.
At `MAX_STDOUT_CHARS`, omit whole cycle blocks with a separate count and a `--json` hint. Keep the footer with full totals and `complete`.
JSON gives the full retained lists, with no text cut. A text cut does not change `complete` or the exit code.

#### Resolver rules

- Resolve against a map from exact root-relative path text to candidate index. Join normal path components with `/` on every OS.
  Do not create keys from lossy path text. A relative probe can move up past a folder with no exact text.
  Use only the candidate map and importer data. Do not probe the file system, read the environment or join a file path with raw specifier text.
- For TS and JS, accept a string source with exactly one named `string_fragment` child. An empty string, an escape,
  an HTML character reference or any other shape gives no target. Do not decode percent forms.
  Refuse raw controls, a leading `/`, and a fragment with `\` or `:`. An accepted specifier above 256 bytes is dropped and counted.
- Resolve only `./` and `../` in TS and JS. Split on `/` and drop empty and `.` parts. Pop one part for `..`.
  A pop above the root gives no target. Try these paths in order and stop at the first listed match:
  1. Literal path, if it has a TS or JS extension.
  2. Extension swaps: `.js` to `.ts`, then `.tsx`; `.jsx` to `.tsx`; `.mjs` to `.mts`; `.cjs` to `.cts`.
  3. Append `.ts`, `.tsx`, `.d.ts`, `.js`, `.jsx`, `.mts`, `.cts`, `.mjs`, `.cjs` in that order.
  4. Try `index` in that folder with the same list.
- TS and JS forms: `import ... from`, side-effect `import "x"`, `export ... from`, `export * as ns from`, and TS `import x = require("x")`.
  Standalone `require()` and dynamic `import()` give no edge. A direct statement `type` token gives `type`. An inline `{ type X }` stays `value`.
- For Python, split a module name at dots. An alias does not change the target. In a relative `from` with `k` dots,
  start at the importer's folder and go up `k-1` levels. A step above the root gives no target. The prefix dots count toward the specifier byte limit.
- For `a.b`, try `a/b.py`, then `a/b/__init__.py` at the base. For absolute imports only, try the same paths under `src/` next.
  Repeat in the same order with `.pyi` if the `.py` probes find no target. First listed match wins.
- For `from . import x, y`, try the module and package paths for each name at the relative base. If no match exists for a name,
  try the base package `__init__.py`, then `__init__.pyi`. Charge a package fallback at most once per statement, not once per member or line.
  `from pkg import name` and `from pkg import *` target the module only. `from . import *` targets the base package.
  Do not add implicit parent package edges. `importlib`, `__import__`, `exec`, string imports and `from __future__` give no edge.
- A Python import is `local` inside a function body. Otherwise, an exact `TYPE_CHECKING` or `X.TYPE_CHECKING` test in an `if` sets
  `type_checking` only in its true branch. The kind passes into nested blocks. `elif` and `else` restore the outer kind.
  No other test sets a kind. A `try` or class does not set a kind. Without an outer kind change, the import is `load`.
- Only parsed in-scope endpoints of the same family can form a pair. TS and JS share one family. Python is separate.
  If the first listed target has no eligible vertex, increment `target_not_parsed` and keep no edge. Do not try a later spelling.
  A probe with no listed match counts as `unresolved`.
- A second group pass keeps only pairs with `value` or `load`. Mark `load_time` on the full group if this pass finds a cycle inside it.
  This includes a load-time self-edge, even if it is not on the example and does not involve its first member.

### Exit codes

| Exit | Result |
|---|---|
| `0` | Skim found a call, chain, use or import cycle, or printed help. |
| `1`, `complete:true` | No call, chain, use or import cycle; one no-result note. |
| `1`, `complete:false` | No call, chain, use or import cycle; unconditional coverage marker. |
| `2` | Usage error, invalid root, unreadable repository, or Skim cannot write the result. |
| `141` (Unix) | The stdout pipe closed. |

A closed stderr pipe does not change the exit code. A successful result can still have `complete:false`.

## Completeness

The text result ends with `complete`. See `args::COMPLETE_RULE` for the help text.

complete is false when a walk bound or a holder name above 256 bytes hides an edge, or when an admitted code file was not parsed and a contained re-read of that file finds a whole-word match of an expanded name. A parsed file whose tree has a syntax error keeps its edges, and it is read again in the same way. A failed re-read, a file that is now left out, a re-read above its byte bound, a name set above its pattern bound, or a matcher that does not compile counts as a match. An admitted code file is a file in the universe whose language has a call grammar. Other files and universe left-out files are outside complete.

For impact PATH, complete is also false when the seed set of PATH is not verified:
the seed bound cuts a seed, a seed name above 256 bytes is dropped, the declaration scan of PATH is truncated or has a syntax error,
or PATH changes or leaves the universe between the seed read and the graph read.

Seed loss does not require a word match and does not change `Walk::cut`. See `args::IMPACT_PATH_RULE`.
A use cut also makes `complete` false. Skim re-reads the affected file for the coverage report. If the file also has a syntax error, Skim reads it once and reports both reasons.

| Coverage class | Inputs | Effect |
|---|---|---|
| A: check by file | `budget`, `parse_cap`, `parse_failed`, `walk_cap`, `call_cap`, `use_cap`, `changed`, `edge_cap`, `use_edge_cap`, and `syntax_error` | An unparsed file adds no edges. A recovered tree keeps its edges. A use cut keeps call rows and makes the result incomplete even if the re-read does not match. Re-read these files through `GraphSource::read`. |
| B: cut in the walk | Names not expanded, node or edge cuts, or hidden long holders on a visited hop | Mark the answer incomplete without a match test. Count hidden edges by reason and hop. |
| Outside coverage | Initial `left_out`, `not_code`, page cuts, text cuts, path chain count cap, and usage text that fails verification | Count or mark the omission, but do not change `complete`. |

If the file counts do not balance, Skim sets `complete` to false and reports the counts. Skim keeps the edges it found.

The class A matcher uses a case-sensitive literal trie with the same Unicode word boundary as `search -w`.
The pattern byte count still charges the escapes and separators of a regex alternation.
The matcher includes the seed (`NAME` or B) even if no seed key exists.
It also includes the names of the keys that the walk expanded. It does not add A only because A is an endpoint.
A re-read failure or a file that is now left out counts as a match for that file.
A planned byte cut, pattern cut or matcher failure counts all class A files as matches. An actual byte cut counts that file and all remaining files.
An overlap candidate cut counts only that file as a match. The check continues with the next file.
The notice gives the exact file count for each cut, even when both cuts occur during one re-read pass.
The whole-word rule can give `complete:false` for a word that is not a call. It does not use the old file digest to skip the check.

### Cycles coverage

The cycles operation uses `args::CYCLES_COMPLETE_RULE`:

complete is false when an admitted TypeScript, JavaScript or Python file was not parsed, or has a syntax error, and a contained re-read of that file finds the whole word import or export; or when a specifier or edge bound hides an edge, or a specifier above 256 bytes is dropped. A failed re-read, a file that is now left out, a re-read above its byte bound, an overlap candidate cap, or a matcher that does not compile counts as a match. Specifiers that the resolver does not resolve, the import forms it does not read, universe left-out files and code files of other languages are outside complete.

`check_cycles` uses the shared class A re-read with the case-sensitive words `import` and `export`, not a walk's seed names.
A recovered tree keeps its edges. A whole-word hit does not have to be an import or export statement.
A row cut or long specifier gives direct evidence of loss. The re-read can add coverage counts, but cannot cancel that loss.
The same file-account check applies, with `out_of_scope` as a separate term. It keeps the groups if the counts do not balance.

## Output and diagnostics

- All results use one JSON object with `version: 1`, `op`, `complete`, `parse`, `bounds`, `left_out` and `notices`.
  The call and use views add `query`, `cost` and `hops`. Path also adds `chain`, `chain_name_only`, `other_chains` and `other_chains_capped`.
- Cycles adds `groups`, `self_imports` and `counts`. `counts` gives the five specifier outcome counters, all retained pairs, vertices and `out_of_scope`.
  Each block has `members`, `member_count`, `pairs`, `edge_count`, `example`, `example_edges`, `kinds`, `load_time` and `path_lossy`.
  `pairs` lists all internal directed endpoints with their kind sets. `counts.pairs` also counts pairs outside the reported groups.
  The cycle renderer uses `quote_path` for text and JSON. The JSON block sets `path_lossy` if any member is not UTF-8.
  Cycles reads no usage text. It does not print specifier text or source lines.
- `UsageRead` keeps at most one re-read file. It compares length and digest with the build stamp. The digest is a change check, not proof of equal text.
  If verification fails, keep the edge or chain hop and omit the usage text. JSON sets `text: null` and `text_reason: "changed"`.
- Text uses `quote_path`, `escape_text`, `clip_line` and `shown_text`. The `MAX_STDOUT_CHARS` bound reserves the footer and an exact cut marker.
  A text cut does not change the walk or coverage result. Path JSON still gives the full selected chain.
  A printed text row with a cut usage line gives one `cut lines: skim FILE --mode full` notice on stderr before stdout.
  JSON keeps its cut byte count and does not get the notice.
- JSON values carry the exact source text; a reader that shows them to a person escapes format controls itself.
  This covers names, holders and PATH `seeds`. The text view escapes C0, C1 and bidi controls; JSON does not.
- Quote paths in root notices. Put the root notice on stderr and in JSON `notices`. Send notices to stderr after stdout flushes or reports a closed pipe, except for unread macro notices on a hit.
- Count unread Rust macro blocks with the whole queried name during the verified parse read. Edge caps do not discard counts from parse tasks that ran.
- For a name or endpoint count, on a hit, send it to stderr before stdout. On a miss, add it to the miss notice. Keep the coverage verdict and exit code.
- In JSON, add `query.macro_blocks_not_read` only for a nonzero count. A path gives `from` and `to` counts in this field. Impact by file counts all unread blocks of the file from the seed scan; its notice goes before stdout on a hit and on a miss. Cycles does not count blocks.
- Errors use the `skim graph: ` prefix. If Skim cannot start the query, `--json` also gives an `error` object.
  Use `UsageError::message()`. Use `write_line_to_stderr` for best-effort diagnostics, also for `skim graph [debug]: ` lines.

## Graph bound basis

B5a used the pinned clones below and the debug binary at `91202fef`. Each seed ran at depths 1, 2 and 3 with `--json --limit 1`. These counters do not use the clock or the page size. The lane record `graph-bounds-2026-12-03.md` holds the seed list, full pins, commands and completeness results. Its adjacent data directory holds the raw output and exit codes.

The first nine rows show callers maxima. The tenth row shows the overlap-candidate maxima of the separate probe below. The last row shows path maxima from the P2a run.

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
| Overlap candidates per file → `MAX_REREAD_CANDIDATES_PER_FILE` | 228 | 949 | 34 | 151 | 8,192 |
| Shortest chains → `MAX_CHAINS_COUNTED` | 13 | 16 | 14 | 2 | 32 |

D2 uses the smallest power of two at or above twice the largest count. It replaces the first gate's "smallest round value". This margin can approach four times the measured count. The graph edge bound is about 3.9 times 133,685. D6 limits the parse budget to 2,048 files and 48 MiB. Neither cap lowers the D2 result. The re-read bound follows the parse byte bound by D7.

A separate probe counted all literal overlaps before the word check in tracked source files up to the universe byte cap.
For each pin, it used the union of the frozen graph seeds and the names from callers at depth 3.
The per-file maxima were 228 for skim, 949 for ripgrep, 34 for Flask and 151 for Zod.
`MAX_REREAD_CANDIDATES_PER_FILE` is 8,192, more than eight times the largest observed count.

The peak record rule is `MAX_EDGES_TOTAL + PARSE_WINDOW × MAX_CALLS_PER_FILE`. It includes kept records and the row allowance for every reserved slot.
At these bounds the rule gives `524,288 + 32 × 8,192 = 786,432` records. On arm64, this is at most 32 MiB of record payload.
Names, container spare capacity and parser state are separate. The largest walk cell (`new`, depth 3 on pinned skim) had a debug RSS of 127,959,040 bytes.
Record peak memory when the bounds change. The measured RSS is not a memory limit.

The spike measured about 16 ms per MB for parse and extract on one machine. At that rate, 48 MiB takes about 0.8 s. These are bounded defaults, not empirical thresholds or timing guarantees.

### NAME use bounds

C8 counted 72 NAME cells at the same pins. Use `use_rows_extracted_max_file` and `use_rows_extracted_total`, not retained or served rows.
The extracted counters include all raw use sites in accounted parse tasks, before either use cap.
Charge raw ref and import rows from files whose uses fit. Do not charge use rows that a cap drops.
Both `use_cap` and `use_edge_cap` drop only use rows from the affected file. A later file can use the remaining allowance.
The seed hop gives calls priority over use rows across all keys. The page order does not change.
Apply cmd-graph KB-INV-2 to the uncapped counts. Accept an omission only if the count spec lists the exact pin, path and reason and an independent census gives its demand.
The only omissions at the skim pin were `crates/rskim-search/src/ast_weights.rs` (`too_large`) and `crates/rskim-search/src/weights.rs` (`parse_cap`).
Both add zero use rows. No other code file was omitted. No relevant cut occurred. A recovered syntax tree is not an omission.
The lane record `impact-name-count-2026-12-10.md` gives the counts, omissions and census evidence.

| Counter | skim | ripgrep | Flask | Zod | Chosen bound |
|---|---:|---:|---:|---:|---:|
| Raw use rows per file → `MAX_USES_PER_FILE` | 60 | 10 | 1 | 49 | 1,024 |
| Raw use rows over kept files plus omitted demand → `MAX_USES_TOTAL` | 146 | 87 | 2 | 89 | 4,096 |

The NAME counts alone gave 128 and 512. The PATH counts below raised both bounds.
At 128 and 512, `skim/new/depth 3` had the largest NAME debug RSS at 85,508,096 bytes.

### PATH use and seed bounds

C22 counted 24 PATH cells: 8 targets at depths 1, 2 and 3 on the same pins. The census and the product counts agree for every seed and use count.
The largest demand is Zod `packages/zod/src/v4/core/schemas.ts`: 301 seeds, 413 raw use rows in one file and 1,394 in all.
KB-INV-2 gives `MAX_SEEDS` 1,024, `MAX_USES_PER_FILE` 1,024 and `MAX_USES_TOTAL` 4,096. The old use bounds were 128 and 512.
The Zod `core/schemas.ts` target has a syntax error that the 2026-12-03 syntax inventory lists. Its seed loss is classified, not a cut, because its seeds and use counts equal the census. Any other seed loss stays a cut.
At the new bounds the largest PATH debug RSS was 81,641,472 bytes. The NAME outputs at the new bounds are byte-identical to the C12 record.
The lane record `impact-path-count-2026-12-11.md` gives the cells, the census comparison and the re-check.

| Counter | skim | ripgrep | Flask | Zod | Chosen bound |
|---|---:|---:|---:|---:|---:|
| PATH seeds → `MAX_SEEDS` | 255 | 211 | 90 | 301 | 1,024 |
| PATH raw use rows per file → `MAX_USES_PER_FILE` | 3 | 68 | 4 | 413 | 1,024 |
| PATH raw use rows in all → `MAX_USES_TOTAL` | 10 | 629 | 5 | 1,394 | 4,096 |

The peak record rule for impact is `524,288 + 4,096 + 32 × (8,192 + 1,024) = 823,296` records. At 128 and 512 it was 791,040.

### Cycles bounds

D9 counted four `skim graph cycles --json` cells, one per pin, with the debug binary at `d1583e55`. The census and the product counts agree for every counter. This covers raw rows (largest file and total), retained pairs, group members, pair kind sets, the largest group, the longest example, and the in-scope path set. No cut occurred. No in-scope file was omitted.
Count raw specifier rows before dedupe, not resolved edges or distinct pairs. KB-INV-2 gives the five bounds. Each equals its provisional value, so no constant changed.
Zod gives `complete: false` because 4 parsed files have a syntax error and a whole-word `import`. A syntax-error tree is not an omission, and its rows stay in the count.
The product reads only in-scope candidates, so `left_out` is zero in every cell. The 72 universe exclusions of the census all lie outside TS, JS and Python.
No text listing limit fired on any pin. The lane record `cycles-count-2026-12-12.md` gives the cells and the comparison.
The bounds use the smallest power of two at or above twice the largest count. The count confirms the values in `cycles-bounds-2026-12-12.md`.

| Pin | Parsed files | Retained pairs | Multi-file group sizes | Complete | Exit |
|---|---:|---:|---|---|---:|
| skim | 19 | 0 | None | true | 1 |
| ripgrep | 0 | 0 | None | true | 1 |
| Flask | 83 | 175 | 20 | true | 0 |
| Zod | 409 | 502 | 8, 66 | false | 0 |

| Counter | skim | ripgrep | Flask | Zod | Chosen bound |
|---|---:|---:|---:|---:|---:|
| Raw specifier rows per file → `MAX_SPECIFIERS_PER_FILE` | 4 | 0 | 63 | 52 | 128 |
| Raw specifier rows in all → `MAX_IMPORT_EDGES_TOTAL` | 13 | 0 | 650 | 1,106 | 4,096 |
| Groups → `MAX_GROUPS_LISTED` | 0 | 0 | 1 | 2 | 4 |
| Members of one group → `MAX_MEMBERS_LISTED` | 0 | 0 | 20 | 66 | 256 |
| Edges of the longest example → `MAX_EXAMPLE_EDGES_LISTED` | 0 | 0 | 3 | 3 | 8 |

The peak record rule for cycles is `4,096 + 32 × 128 = 8,192` records, far below the impact allowance of 823,296. The largest measured peak was 5,121 records (Zod). The largest debug RSS was 32,784,384 bytes. `MAX_MEMBERS_LISTED` is below `GRAPH_PARSE_BUDGET_FILES` by a compile-time assert.

### NAME release timing

C12 measured impact and callers on the pinned skim corpus. Each cell used a warm release binary, one discarded run and ten measured runs under the shared lock.
The lane record `impact-name-timing-2026-12-10.md` holds the raw times, spreads, pass thresholds and binary identity.
Its SHA-256 is `3630752e32dd9afe8e58834a9db7b6f3527b418f1493ad18c32322bb0c54ed95`.

| Seed | Depth | Impact median | Callers median | Impact ceiling |
|---|---:|---:|---:|---:|
| `new` | 2 | 289.500 ms | 266.500 ms | 327.795 ms |
| `new` | 3 | 280.500 ms | 273.000 ms | 334.295 ms |
| `parse` | 2 | 275.500 ms | 287.500 ms | 348.795 ms |
| `parse` | 3 | 281.500 ms | 268.500 ms | 329.795 ms |
| `fmt` | 2 | 301.500 ms | 272.500 ms | 333.795 ms |
| `fmt` | 3 | 307.500 ms | 264.500 ms | 325.795 ms |

All six impact comparisons and all three depth-2 callers comparisons with the AC-30 record passed.
All twelve medians stayed below 1,000 ms. These are local checks, not CI ratchets.

### PATH release timing

C25 timed all 36 impact cells in one session with the B12 method, at the use bounds 1,024 and 4,096 (build head `c24a45e9` plus those bounds, binary SHA-256 `4f5103942515d3e7c0a9e4b55a9958e80edcc84d0506ee221c47e1788506dc34`).
The six NAME impact cells and the three depth-2 callers cells passed their ceilings again. The largest median of the 36 cells was 299.5 ms.
PATH cells have only the absolute stop of 1,000 ms. The table gives the JSON median and spread (maximum minus minimum of ten runs), in ms.
The lane record `impact-timing-2026-12-11.md` holds all samples. Its SHA-256 is `27bcc10721135eb8897e6f868076c5b55dd5ef03962b496d00e201b928bd00b4`.

| Pin | PATH | Depth 1 | Depth 2 | Depth 3 |
|---|---|---:|---:|---:|
| skim | `tests/fixtures/go/large_doc_blocks.go` | 274.0 (57) | 278.5 (61) | 269.5 (47) |
| skim | `crates/rskim/src/tokens.rs` | 296.0 (34) | 285.5 (44) | 274.0 (62) |
| ripgrep | `crates/core/flags/defs.rs` | 99.0 (9) | 102.0 (12) | 103.0 (12) |
| ripgrep | `crates/globset/src/pathutil.rs` | 78.5 (11) | 79.0 (12) | 81.0 (10) |
| Flask | `tests/test_basic.py` | 34.5 (5) | 32.5 (3) | 33.0 (4) |
| Flask | `src/flask/logging.py` | 27.0 (2) | 26.5 (5) | 27.0 (4) |
| Zod | `packages/zod/src/v4/core/schemas.ts` | 125.5 (11) | 131.0 (12) | 128.0 (12) |
| Zod | `packages/zod/src/v4/core/config.ts` | 111.5 (10) | 114.5 (12) | 114.0 (11) |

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

No path query reached a bound except the two expected skim file cuts. No path maximum exceeded a callers maximum for a shared counter.
The highest chain count was 16, so D2 sets the bound to 32. Each route keeps one count and one edge for reconstruction.
The chain count bound does not change the peak record bound.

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

- **cmd-graph KB-AP-1:** Use `cost` and `bounds` to check for a cap. If a cap fires or the count equals it, raise the provisional cap and repeat the count.
- **cmd-graph KB-AP-2:** Use the best-effort stderr writer. The CLI tests close stderr and check the result and exit code.
- **cmd-graph KB-AP-3:** `RootWords` changes only phrases and path display. Keep root discovery and repository errors with the shared owner.

## Gotchas

- **cmd-graph KB-INV-1:** Graph skips `not_code` before any source read, so graph and search can give different `left_out` counts for the same root.
  A subtree root limits `complete` to that subtree. Tracked hidden and secret-bearing files can supply usage text.
- **cmd-graph KB-INV-5:** A `.h` file selects C. It does not supply a C++ join.
  Search counts assignment by line. Graph can assign one call on a line with mixed shapes even when search assigns none.
- **cmd-graph KB-INV-6:** Long holder names can hide edges at any visited hop. Long callee and import names have separate diagnostic counts.
  Page cuts, text cuts and chain count cuts do not imply missing graph coverage.

## Key Files

Paths in this list are relative to `crates/rskim/src/cmd/graph/` unless noted.

- `args.rs` — closed grammar, help, `COMPLETE_RULE`, `IMPACT_PATH_RULE` and `CYCLES_COMPLETE_RULE`.
- `mod.rs` — dispatch, exit codes and stderr.
- `read.rs` — root, universe, contained reads and verified usage text.
- `build.rs` — path-ordered build, parse and record bounds, and edge types.
- `walk.rs` — iterative hop and path walks, and chain count bound.
- `seeds.rs` — owned `SeedSet` shared by build, walk, completeness and report.
- `cycles.rs` — pure resolver, pair kind sets, group passes and shortest examples.
- `complete.rs` — coverage rules, pattern and re-read bounds.
- `render.rs` — callers and impact pages, path chain, cycles, JSON and notices.
- `args_tests.rs` — exact completeness rule in the help and docs.
- `contract_tests.rs` — shared-owner and task-result checks.
- `crates/rskim/tests/cli_graph.rs` and `cli_graph_security.rs` — CLI behavior and trust-boundary checks.
- `crates/rskim-bench/scoreboard/corpora.toml` — full corpus pins.

## Related

- [Search command](../cmd-search/KNOWLEDGE.md) — shared file universe and contained read.
- [Search scoreboard](../search-scoreboard/KNOWLEDGE.md) — pinned corpus workflow.
