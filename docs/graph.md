# Graph

Use `skim graph` to trace calls and uses by name or find static import cycles. Each query reads the current files. It starts no other program, writes no file and records no analytics row.

```text
skim graph callers NAME [--depth N] [--limit N] [--offset N] [--json] [--root DIR]
skim graph impact NAME|PATH [--depth N] [--limit N] [--offset N] [--json] [--root DIR]
skim graph path A B [--json] [--root DIR]
skim graph cycles [--json] [--root DIR]
```

For names, use bare identifiers of at most 256 bytes. Omit `!` from macro names. Use `--` to end flags.

## Callers

`callers NAME` lists calls of `NAME` at hop 1. At later hops it lists calls of the named functions that contain those calls. It marks back edges instead of expanding them again. Constructor calls count as calls. Language families stay separate, as do the function and macro namespaces.

The default depth is 1. Set `--depth N` from 1 to 3. The default page lists up to 100 edges across the hops. Set `--limit N` from 1 to 1,000,000. Set `--offset N` from 0 to 4,294,967,295. Page cuts do not change `complete`. JSON includes only nodes for the edges on that page.

An `assigned` edge points to the one same-file definition when the call shape and import rules permit it. In TypeScript, TSX and JavaScript, if the definition is a nested function or a function variable inside a block, the call must be inside that block. A direct function in TypeScript `declare global` has no such limit. Other edges are `name_only`. Every edge between files is `name_only`. Skim does not resolve imports or types.

## Impact by name

`impact NAME` lists calls, references and imports of `NAME` at hop 1. It lists one use per site, not definitions.
The declared name of a function variable inside a block is not a reference.
Two symbols with the same name both count. The query starts in all language families.
Only callable holders start the next hop. Later hops list calls of those holders in the same language family.
The walk stops at file scope or at a non-callable holder, such as a class or struct body.
Use rows omit `self`, `this`, `crate` and predefined types. Test marks use only file paths.
An overlap candidate cap in the re-read also counts as a match.

Impact uses the same depth and page flags as callers. The text lists rows by hop and path, then assigned rows first, then by line and byte column.
A row has the form `path:line: [holder] (role) text`. The per-file totals cover the walk before page cuts.
JSON adds `query`, `seeds` and `files`. Each edge includes `role`, `holder` and `definition`.
The `holder` is null at file scope. A non-callable holder has `callable: false`. References and imports have `definition: null`.
Each file summary gives the role counts, holder count and `file_kind`.

For example, set `--root` to a clean clone of skim at `b8a0a794`:

```sh
skim graph impact compute_stability --root /path/to/pinned-skim --limit 2
```

The page shows two calls in `crates/rskim/src/cmd/heatmap/metrics.rs`. The file totals also show an import in `crates/rskim/src/cmd/heatmap/mod.rs`.
The result ends with `complete: true` even though the page omits three uses.

## Impact by file

Use `skim graph impact PATH` to list uses by name for the top-level declarations in one listed code file.
A bare identifier selects NAME. Other arguments select PATH. Use `./` to force PATH.
PATH is UTF-8 text relative to the graph root. Skim strips one initial `./` and refuses absolute paths and `..` components.
Use `--` before a PATH that starts with a dash. A subfolder `--root` limits the answer to that subtree.

```sh
skim graph impact --depth 2 -- src/lib.rs
```

Barrel re-exports, anonymous default exports and members do not supply seeds. Use `impact NAME` for a member.
The shared declaration rule does not extract C or C++ function names from declarators. Use `impact NAME` for those functions.
PATH impact does not list the files that import PATH.
Hop 1 lists calls, references and imports of the seed names outside the target file, in its language family only.
Two symbols with the same name both count. Skim does not resolve imports or types.
Later hops list calls of callable holders in the same family. These calls can come from the target file.
Skim shows no references or imports from the target file. The walk stops at file scope or at a non-callable holder, such as a class or struct body.

Skim exits 2 if it cannot find, read or parse the target for the seed scan.
If the file has no seeds and the result is complete, Skim exits 1 and reports no top-level declarations.
If the result is incomplete, Skim gives a coverage notice even when it finds no uses.
JSON gives the matched path in `query.path` and the separate seed parse cost in `parse.seed_bytes`.

For impact PATH, complete is also false when the seed set of PATH is not verified:
the seed bound cuts a seed, a seed name above 256 bytes is dropped, the declaration scan of PATH is truncated or has a syntax error,
or PATH changes or leaves the universe between the seed read and the graph read.

## Path

`path A B` prints one shortest chain from A to B within three hops of the call walk. A and B must differ. The walk starts at calls of B in each family and namespace, and matches A by the holder name in the same family. If two chains have the same length, compare their sequences of `(path, line)` pairs from A. Skim prints the first chain in that order. If any hop is `name_only`, the chain is `name_only`.

If no chain starts at A and A names a function variable inside a block, Skim exits 1 and prints a notice. Look for its calls under the named function or class around it, or at file scope. JSON includes the notice in `notices`.

Skim counts the other shortest chains but does not list them. The count cap is 32 chains total. Above that cap, the text says `at least 31` other shortest chains. In JSON, `other_chains` is 31 and `other_chains_capped` is `true`. The cap does not change `complete`. The `--depth`, `--limit` and `--offset` flags apply only to `callers` and `impact`.

## Import cycles

Use `skim graph cycles` to find static import cycles in TypeScript, JavaScript and Python.
It takes no name or file argument. The depth and page flags do not apply.

```sh
skim graph cycles --root packages/my-package
skim graph cycles --root packages/my-package --json
```

The root sets the scope for both ends of an edge. Skim reads only candidates with a TypeScript, JavaScript or Python extension.
TypeScript and JavaScript share one family. Python is a separate family.
An edge joins two parsed files in the same family. A listed target that did not parse gives no edge.

**TypeScript and JavaScript.** Skim reads static imports and re-exports with a string source. This includes side-effect imports,
`export * as ns from` and TypeScript `import x = require("x")`.
Only `./` and `../` sources resolve. Skim removes empty and `.` parts, and uses `..` to go up one folder.
A step above the root gives no target. Skim uses the first listed path in this probe order:

1. Try the literal path if it has a TypeScript or JavaScript extension.
2. Try extension swaps: `.js` to `.ts`, then `.tsx`; `.jsx` to `.tsx`; `.mjs` to `.mts`; `.cjs` to `.cts`.
3. Try the suffixes `.ts`, `.tsx`, `.d.ts`, `.js`, `.jsx`, `.mts`, `.cts`, `.mjs`, `.cjs` in that order.
4. Try `index` in that folder with the same suffixes.

Bare specifiers, `tsconfig` paths and package exports do not resolve. Standalone `require()` and dynamic `import()` give no edge.
Skim does not decode escapes, HTML character references or percent forms. Empty strings and strings with escapes or references give no edge.
A `type` token at statement level gives kind `type`. Other statements give `value`, even with an inline `{ type X }`.

**Python.** Skim reads `import` and `from` statements. An alias does not change the target.
For `a.b`, Skim tries `a/b.py` before `a/b/__init__.py`. For an absolute import, it then tries the same paths under `src/`.
Skim repeats these probes with `.pyi` only if no `.py` path matches.
In a relative import, one dot starts at the importer's folder. Each extra dot goes up one folder. No probe goes above the root.

`from pkg import name` and `from pkg import *` give one edge to the module, not to its members.
For `from . import x, y`, Skim tries each submodule first. Names without a submodule can give one edge to the package per statement.
Skim adds no implicit parent package edges. `importlib`, `__import__`, `exec`, string imports and `from __future__` give no edge.

An import in a function body is `local`. Otherwise, the true branch of `if TYPE_CHECKING` or `if X.TYPE_CHECKING` gives `type_checking`.
An `elif` or `else` branch uses the kind from outside the `if`. With no guard or function body, the kind is `load`.
A negation, compound condition, parenthesized test or qualifier with more than one part does not set `type_checking`.
A `try` or class body does not change the outer kind.

**Groups and output.** A group contains files that can all reach each other by import edges.
A file that imports itself but belongs to no multi-file group goes in `self_imports` in JSON.
For each group, Skim selects the shortest cycle through its first member by path order. Ties go to the first path sequence in byte order.
The text example repeats its first path at the end if it shows all edges. The JSON `example` omits that repeat.

JSON gives the members and all internal `pairs` of each group or self-import.
Each pair record has `from`, `to` and `kinds`. Several imports between the same ordered endpoints give one pair with all its kinds.
The group `kinds` list is the union of its pair kinds. `load_time` is true if `value` and `load` edges alone form a cycle inside the group.
That cycle need not match the example. Skim prints paths and counts, not specifier text or source lines.

The text lists at most four multi-file groups, 256 members per block and eight example edges per block.
It gives exact counts for omissions. The text size limit can also omit whole blocks, but it keeps the totals and `complete`.
Use `--json` for the full retained groups, self-imports and pairs. Text cuts do not change `complete` or the exit code.

## Scope and completeness

The graph uses the same file universe and root rules as [search](search.md). Keep the work tree unchanged during a query. With `--root DIR` on a subfolder, the answer covers only that subtree. The file extension must identify a language with a call grammar. Cycles also applies its language filter before any read. Skim does not read other candidates for the graph. Tracked hidden and secret-bearing files follow the same rule as other tracked files. Their call and use lines can print. Skim skips untracked hidden files. It counts universe left-out files separately.

Skim uses a 32-file parse window and merges results in path order. Callers and path keep at most 786,432 edge and task records. Impact keeps at most 823,296 records, with an extra allowance for references and imports. A per-file call bound leaves that file unparsed. The total call bound cuts that file and all later parse jobs.

The per-file and total use bounds drop only references and imports. Skim keeps the file's calls. A later file can use any allowance that remains.
The impact walk gives hop-one calls priority over references and imports. Page order does not change.
Files that lose use rows count in `parse.files`, not `parse.unparsed`. The notice and `bounds.class_a` give their counts under `use_cap` or `use_edge_cap`.

Read `complete` in JSON or on the last line of the text result. For call and use queries, it refers to the graph by name, not to resolved calls. It does not promise that a page shows all edges.

Skim can read plain Rust items in brace macro blocks without macro expansion. It reads at most two levels of blocks, in a file of at most 1 MiB. For a name query, it counts unread blocks that contain the whole name in the files it parses. A path query counts each endpoint name separately. On a hit, the count goes before the result on stderr. On a miss, it goes in the no-result note. JSON adds `query.macro_blocks_not_read` when any count is nonzero. For `path`, the value is an object with `from` and `to` counts. These counts do not change `complete` or the exit code. `impact PATH` also gives this count, for all unread blocks of PATH, because their items are not seeds. Its notice goes before the result on a hit and on a miss.

Skim skips qualified C++ calls such as `ns::f()` and template calls such as `f<int>()`. Skim also skips scoped Java constructors such as `new a.B()` and C# generic calls such as `F<int>()`. These forms are outside `complete`.

complete is false when a walk bound or a holder name above 256 bytes hides an edge, or when an admitted code file was not parsed and a contained re-read of that file finds a whole-word match of an expanded name. A parsed file whose tree has a syntax error keeps its edges, and it is read again in the same way. A failed re-read, a file that is now left out, a re-read above its byte bound, a name set above its pattern bound, or a matcher that does not compile counts as a match. An admitted code file is a file in the universe whose language has a call grammar. Other files and universe left-out files are outside complete.

A use cut also makes `complete` false. Skim re-reads the affected file for the coverage report. If the file also has a syntax error, Skim reads it once and reports both reasons.

A re-read checks at most 8,192 overlap candidates per file. Above that bound, Skim counts the file as a match. The notice gives the number of files that exceed the bound.

If the file counts do not balance, Skim sets `complete` to false and reports the counts. Skim keeps the edges it found.

For example, on the pinned skim corpus (b8a0a794), 631 code files passed the initial read and 630 parsed. In the callers count run, `compute_stability` had `complete: true` at depths 1 and 2, but `complete: false` at depth 3. `format_duration_ms` had `complete: true` at all three depths. `new` had `complete: false` at all three depths.

For import cycles, use this coverage rule:

complete is false when an admitted TypeScript, JavaScript or Python file was not parsed, or has a syntax error, and a contained re-read of that file finds the whole word import or export; or when a specifier or edge bound hides an edge, or a specifier above 256 bytes is dropped. A failed re-read, a file that is now left out, a re-read above its byte bound, an overlap candidate cap, or a matcher that does not compile counts as a match. Specifiers that the resolver does not resolve, the import forms it does not read, universe left-out files and code files of other languages are outside complete.

Cycles keeps the edges from a tree with a syntax error and still checks that file for possible missed imports.
The raw specifier bounds are 128 rows per file and 4,096 in all, before resolution and pair deduplication.
Read `parse` and `bounds` for coverage counts. Read `counts` for specifier outcomes, vertex and pair totals, and `out_of_scope`.

## Output and exit codes

`--json` prints one object on one line with `version: 1`, `op` and `complete`. A path result includes `chain`, `chain_name_only`, `other_chains` and `other_chains_capped`. Skim reports errors with the `skim graph:` prefix on stderr. If Skim cannot start a query, `--json` also gives `{"error":"…"}` on stdout.

| Code | Result |
|---:|---|
| `0` | Skim found a call, chain, use or import cycle, or printed help. Check `complete` even if Skim found a result. |
| `1` | Skim found no call, chain, use or import cycle. If `complete` is true, Skim gives a no-result note. If it is false, Skim gives an unconditional notice. |
| `2` | Usage error, invalid root, unreadable repository, or Skim cannot write the result. |
| `141` | The stdout pipe closed (Unix). |

A closed stderr pipe does not change the exit code. To read a file named `graph`, use `skim ./graph`.
