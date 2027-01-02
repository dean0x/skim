# Search

`skim search` finds a definition and its calls, or the files that hold a set of words. It reads the files at query time, so the answer always matches the code on disk.

| Command | Output |
|---|---|
| `skim search launchWorker` | The definition first, then each call |
| `skim search launchWorker --def` | The text of one definition, within the line and byte limits |
| `skim search launchWorker --tokens 450` | The usual text result, within a token limit |
| `skim search "temporal staleness check"` | A ranked list of the files that hold the words |
| `skim search "elision marker" --def --tokens 1500` | Whole bodies of the best definitions that fit |
| `skim search -E 'load[A-Z]\w+' -t ts` | A regex, in TypeScript files only |

In TypeScript, TSX and JavaScript, a function variable inside a block counts as a definition. It must have one name and a direct arrow function, function expression or generator function as its value. A plain local, destructured name, later assignment or wrapped value, such as `useCallback(...)` or a parenthesized function, does not qualify. Use `skim FILE --symbol NAME` to read the definition in one file. Skim prints a block for each match if the file has more than one.

A call inside that value has the named function or class around it as its holder, or has no holder. The variable itself is never the holder.

- **Scan engine** — `skim search NAME` reads the files at query time. There is no index, no build step, no cache and no git hook. A query uses 4 threads. It uses 2 when the machine is busy: the load average of the last minute is at or above the number of CPUs. Windows gives no load average, so a query there always uses 4. Set `RAYON_NUM_THREADS` to a number from 1 to 8 to replace this choice. Skim never uses more threads than the machine has CPUs. The answer is the same for each number. Each query lists or counts every matching line. Every bound is a named constant, and each bound that fires prints a marker with exact counts. `skim search` records no analytics row.
- **Labelled view** — a bare identifier (`skim search launchWorker`) gives the definition first, with its line range. Each call follows, with its holder if it has one. Imports, strings, comments, text and partial matches are counted by role (`--all` lists them, `--full` prints the text of long sections). When a name has two or more definitions, a call line can show `(def N)`. N is the definition's name line. Every call match on that line must fit the one definition of the name in its own file. A plain call needs a free function and no import of that name. A `self`, `this` or `Self` call needs a method. This rule covers Rust, TypeScript, JavaScript, Python and Go only. In TypeScript, TSX and JavaScript, if the definition is a nested function or a function variable inside a block, the call must be inside that block. A direct function in TypeScript `declare global` has no such limit. Other calls stay not split. If any call line is assigned, the clash note counts assigned and other call lines, not individual calls. With none assigned, the note gives the definition count and states that no calls are split. Roles come from syntax, not from types.
- **Word view** — a quoted argument with several words (`skim search "temporal staleness check"`) lists the files that hold the words. It ignores case and common words. See [file order and result details](#word-view) below.
- **Flags in the rg style** — `-i`, `-S` (smart case), `-w`, `-F`, `-E` (regex), `-g GLOB` and `-t TYPE` (repeat them; a leading `!` leaves files out), `-l` (paths; for a list of words, the files that hold all the words), `-c` (counts per file; one pattern only), `-C N` (context lines), plus `--all`, `--full`, `--json`, `--limit N`, `--tokens N`, `--offset N` and `--root DIR`. Short boolean flags can join (`-iwF`). The pattern is a literal. It is case sensitive by default, except for a list of words. The flag set is closed: an unknown flag exits 2, and `skim search` starts no other program. `-l` and `-c` print in path order. `-C`, `--all` and `--full` apply to the labelled view only: the word view exits 2 with them.
- **Rust macro blocks** — skim reads plain Rust items in a brace macro block in item position, such as `cfg_rt! { }`. It does not expand macros. It reads at most two levels of blocks, in a file of at most 1 MiB. For a name, the answer names the macros of the definitions that come from a block, and JSON gives `definitions.sites[].macro`. The answer names at most 10 macros and gives the count of the rest. Skim cuts a macro name above 256 bytes and states the number of bytes cut. If a block that holds the name was not read, the answer gives the count. JSON gives it in `definitions.macro_blocks_not_read`. Skim counts unread blocks only for a bare name. For each other query, the JSON has no such field.
- **Universe** — every tracked text file, plus the untracked files that the ignore files allow. There is no language list and no file cap. A file that is binary, not UTF-8, above 5 MiB, unreadable, missing, a link, or outside the root is not read. It is counted with its reason in the last line of the output (`total: …; N files searched, M left out`).
- **Limit while a query runs** — a query checks each folder before it reads the files in it. A folder that another process replaces with a link while a query runs can make the query read outside the root. `rg` and `grep` have the same limit. Do not change the work tree while a query runs.
- **Hidden and secret-bearing files** — tracked hidden files and tracked files that may hold secrets (`.env`, key files) are searched and listed like other tracked files. `--def` can print definition text from these files. `--def --tokens N` can print whole bodies from them, also for a list of words. A Markdown answer can print the heading above a matching line, and a word search can print the best heading. Use `-g '!NAME'` to leave one out. A later release can change this default to leave such files out; the rule sits in one function (`sensitive_admission`) and one constant (`SENSITIVE_PATH_POLICY`) in `crates/rskim/src/cmd/search/universe.rs`. Untracked hidden files are not searched.
- **Root** — without `--root`, the root is the repository that holds the current folder. The lookup stops at `GIT_CEILING_DIRECTORIES` and never takes the home folder or `/` as the root. It adopts a repository above the current folder only when you own its `.git` entry, as git does by default; otherwise it searches the current folder only and prints a note. When `GIT_CEILING_DIRECTORIES` has more than 64 entries, the lookup reads the first 64, does not go up, and prints a note with the number of entries dropped. Outside a repository, only the current folder is searched. A subfolder given with `--root` limits the search to that subtree; the same rules and notes apply to it, and its tracked hidden and ignored files are searched.
- **Output and exit codes** — `--json` prints one compact object on one line (an error is `{"error":"…"}`). `definitions.sites` holds only definition lines that `definitions.count` counts, for the listed files and the others. It holds at most 100 lines of one file and 10,000 lines in all. `definitions.sites_not_listed` gives the number of counted definitions that it does not hold, so the two add up to the count. `--limit N` and `--offset N` page the files in rank order. Exit codes: `0` a line matched, `1` no match, `2` an error (an unknown or removed flag, a bad value, an invalid regex, a bad `--root`, a git index or repository state that cannot be read), and `141` on unix when the reader of stdout stops.
- **Old search data** — skim 2.x built an index and installed git hooks. `skim init` and `skim init --uninstall` remove the old hook block and keep every other line of the hook files. `skim init` needs an installed agent and changes nothing without one; `skim init --uninstall` removes the block with no agent, but it removes skim completely. A hook that cannot be read gets its own note and the other hooks are still cleaned. `skim --clear-cache` removes the old index data under the cache folder, including the journal and temp files that a crash left, and prints a note with the count of every entry it leaves in place. It does not enter a folder that another user owns. `skim doctor` reports both as advisory lines, and says so when it cannot read a hook or the old index folder. A query never deletes a file.
- **Removed flags** — each exits 2 with a message that names the replacement, and prints nothing on stdout. `--ast`: use ast-grep. `--hot`, `--cold`, `--risky` and `--blast-radius`: use `skim heatmap`. `--phrase` and `--near`: use `-F 'exact words'` or `-E`. `--lang`: use `-t TYPE`. `-j`: use `--json`. `--weights`, `--build`, `--rebuild`, `--update`, `--stats`, `--install-hooks` and `--remove-hooks` have no replacement, because there is no index.

## Word view

A list of words ignores case. It also ignores common English words such as `the`, `is` and `where`. If fewer than two other words remain, all words count. A query can have at most 16 words that count. With `-i`, `-S`, `-w` or `--def`, this rule is off: no word is ignored. There is also no second list and no added or extra definition.

The page mixes two lists. The first list has the order of skim 3.19.0. The second list uses only the words that count. Skim takes one file from each list in turn: place one of the first list, place one of the second list, then place two of each, through place ten. A file shows one time, at its first place. Then the rest of the first list follows. If a file is not in the first ten of the first list, it needs at least two of the words that count to use its place in the second list. If fewer than two words count, it needs all of them. Here, a hit inside a longer word counts too. A place that a file can not use stays empty. Thus the first five files of the first list are always in the first ten files. With `--limit 5`, at least its first three are in the answer.

The first list has two groups. First come the files of the exact rule, which reads each word as typed, with its case. Then come the files that match only without case and common words. The exact rule is not used for more than 16 typed words. A file that holds only ignored words is not listed. Each group adds files with fewer words only if fewer than three of its files hold all its words. Thus a file with only some of the typed words can be before a file with all words.

The view lists ten files by default. Use `--limit N` to list more. If files with all the words are after the page, skim gives their count and the flag that lists them. With `--json`, `ignored_words` lists the ignored words, and `case` is `insensitive`.

When this rule is on, `score` in the JSON gives only the order: it is the length of the list minus the position. The second list can add files, so `total_files` can be up to ten higher than for the first list alone. An answer can be longer than in 3.19.0: a short list can now get more files, up to ten from the second list, and a file can show one more `def` line.

A listed line with only ignored words is not in the counts, and with `--json` its occurrence has `"counted": false`.

In each group of the first list, for the first five files, skim sorts by the number of words matched first. It then uses these keys in order:

1. File kind: source, test, docs, changelog, generated.
2. The most query words in one definition name, if the name holds at least two.
3. A file stem that holds a query word.
4. Word counts, then path.

From place six, skim sorts full matches by word counts. It gives a penalty to changelogs and generated files. For a tie, skim sorts by path. Partial matches keep the same sort keys as the first five files.

The second list ranks each file that has a word that counts at the start of a word part. It also ranks a file with only some of the words, also when three or more files hold all of them. In `getCache` and `get_cache`, `cache` starts a word part. In `mycache`, it does not. Skim ignores ASCII case for this test. It sorts by these keys:

1. File kind, in the same order as above. In this list only, some more files have the kind generated: `.min.js`, `.min.css`, `.po` and `.pot` files, and all files in a folder named `vendor`, `vendored`, `third_party`, `third-party`, `node_modules` or `bower_components`. These names are case-sensitive. The files stay in the results.
2. A sum over the words. A word adds more if more lines of the file have it, and if fewer searched files hold it.
3. Path.

`-g` and `-t` can change the order of the second list, because the weight of a word uses the number of searched files.

A file that skim does not parse gets no rank benefit from definition names. Comment and heading matches count as ordinary text for file order. Skim reserves stored match lines for the first page before it gives the remaining space to other files.

Skim parses at most 500 files or 32 MiB to label matches. Files that match only without case and common words have a separate reserve of 10 files or 10 MiB. The reserve applies when the exact rule is used. A note names the budget or the reserve that a file without labels did not fit. If files are past both, the note counts them under the budget, so that the note does not grow. With `--json`, `files[].unlabelled_reason` is `budget` or `counted_budget`, and `parse.budget_hit` is `true` in both cases.

The first ten files of the second list have a reserve of their own. Each gets one parse, also when a budget or a reserve above is used up. Each can also get up to two stored lines. The limit of 1 MiB for the parse of one file stays. The reserve adds at most ten parses and 20 stored lines.

### Best definition in a code file

Skim counts distinct query words in the definition name and the comment directly above it. A definition needs at least two of these words. For a tie, skim prefers more words in the name, then the earliest name line. The word test ignores ASCII case and matches whole tokens. Fields, enum variants, modules, Python variables and Go type aliases do not count.

Definition selection and `doc:` leave out the common English words, also with `-i`, `-S`, `-w` and `--def`. If fewer than two distinct words remain, skim counts all the query words. For example, `from str` still finds `from_str`.

Skim uses consecutive comment lines that start before any code on the line. A blank line outside a block comment or an intervening statement ends the group. Attributes and decorators can go between the comment and the definition. In Java, Kotlin, JavaScript and TypeScript, the comment can follow the annotation or decorator. A comment in the body does not describe the declaration. Only the added definition and the extra definition count words in a body.

A comment above `export`, a C `typedef` of a named aggregate, a C++ template or a Ruby `private def` can count. Ruby also accepts `public`, `protected` and `module_function` before `def`. An assignment such as `module.exports = function run() {}` does not count. In a JavaScript or TypeScript variable list, a comment that touches a variable takes priority over the list comment. A comment above a Go declaration group does not count for its members. A Rust inner doc comment does not count and ends the group.

Skim skips a whole comment if its first text is a known linter or formatter directive. If the directive starts a block comment, skim skips every line of that block. Recognized forms cover ESLint, Prettier, Biome, TypeScript, Deno, `noqa`, and `type: ignore`. They also cover `pylint:`, `mypy:`, `pyright:`, `pytype:`, `ruff:`, `isort:`, `yapf:`, and `fmt:` on, off, or skip. Other forms include `clippy:`, `rustfmt:`, `nolint`, `NOLINT` forms, `rubocop:`, ShellCheck, and ktlint enable or disable. They also include `swiftlint:`, `swiftformat:`, `checkstyle:`, `noinspection`, ReSharper disable or restore, and `clang-format` on or off. A directive name in the middle of prose does not cause a skip.

Skim also skips `//` comments whose entire text is a bare ASCII identifier followed by `();`, such as `// fetch_data();`. Other code in comments can still count. This includes calls with arguments, assignments, declarations, and blocks of disabled code. A TODO is normal text. Skim does not check whether a comment is true.

In C and C++, function comments give words to the function, not to its return type. Skim reads named declarators with a compound body in the word view. This rule does not add name-only matches or change file rank. Prototypes and type names with no body get no comment evidence. C++ operators, destructors and functions with try blocks do not get function comment evidence.

In Python, skim uses only the docstring for evidence apart from the name, except for the added definition and the extra definition. The first statement of a function or class must be one string literal. A bytes literal, an f-string or joined strings do not qualify. Skim checks at most the first 40 lines and 4,096 bytes of a comment group or docstring. It does not count a word that the byte limit cuts.

Each file keeps the line of its best name match. The name must hold at least two counted query words. The most words win, then the earliest name. If a limit clips the name, `def PATH:FIRST-LAST: NAME` identifies it. If no literal match occurs on the name line, skim also shows the source line. It does not count that line as a match.

A comment or docstring can add a `def` pointer. It does not replace the best name line. The pointer lists words that only the comment supplies after `doc:`. A limit that cuts the evidence adds `[doc limited]`. JSON keeps the definition pointer in `definition`, with `doc_words` and `doc_limited` when applicable. The optional `name_match` identifies a separate name match. It also supplies `text` for a name line that is not a literal match.

In a code file, skim can point to one more definition. Skim adds it only if the file shows fewer than two definitions, so it never replaces one. The added definition has a query word in its name. Its name, comment and body hold at least two query words as whole tokens. It is not around or inside a shown definition. A body above 200 lines gives no words. The most words in name, comment and body win. Markdown headings and C and C++ functions get no added definition. With `-i`, `-S`, `-w` or `--def`, there is none. JSON gives it in `added_definition`. Text prints no `def` line for it if a listed line shows the name and the line would have no `doc:` words and no `[doc limited]` mark.

In a code file, skim can also point to one more definition, the extra definition. Its name, comment and body hold at least two words that count, as whole tokens. It needs no word in its name. It is not around or inside a shown definition or the added definition. A body above 200 lines gives no words. The definition with the most words in name, comment and body wins. If two are equal, more words in name and comment win, then more words in the name, then the shorter definition, then the first one. A file thus has at most three `def` pointers. Markdown headings and C and C++ functions get no extra definition. With `-i`, `-S`, `-w` or `--def`, there is none. JSON gives it in `extra_definition`. The text output follows the same print rule as for the added definition.

The `called:` block lists callable definitions that the listed source files call when the definition name holds a word that counts. An ignored word such as `is` gives no link. Each definition appears once, with its source range and first caller. Skim skips definitions that the page shows, every definition in a file that the first group of the first list puts on the page, and function variables inside blocks. The block uses only files that skim already parsed. A file that is not in the list because it holds only ignored words gives no `called:` pointer for its calls. It links by name and does not resolve imports or calls. Bounds give exact counts and a remedy.

The block shows at most ten links, so their order decides which links stay. First come the links of the first group. Then come the other calls of files that have a place in the first list. Among these, links to a definition that skim parsed only for the second list come last. Then come the calls of the other files.

### Markdown sections

Each match under a Markdown heading has a `[NAME]` prefix for its innermost section. The heading line itself and lines before the first heading have no prefix. A heading in a block quote or list item stops at the end of that quote or item. After that, skim uses the outer section name, if there is one.

In the word view, a heading name must contain at least two distinct query words as whole tokens. Skim ignores ASCII case. The heading with the most words wins. For a tie, a heading inside the current best section wins. Otherwise, the first one stays. This test uses the section ranges of `skim FILE --symbol NAME`, not the quote or list item limits for prefixes.

If the selected heading name does not show in the match lines, skim prints `def PATH:FIRST-LAST: NAME`. This is a pointer to a heading, not a code definition. A heading does not take a place from the best match lines. Skim never prints a Markdown section as a body.

For example, put this text in a tracked `guide.md` file:

```markdown
# Guide

> # RetryDelay
>
> Use the retry delay for this client.

The retry delay is five seconds.
```

In the result from `skim search "retry delay"`, these lines show the pointer and the two matches:

```text
def guide.md:3-7: RetryDelay
guide.md:5: [RetryDelay] > Use the retry delay for this client.
guide.md:7: [Guide] The retry delay is five seconds.
```

With `--json`, a file can have a `definition` with `name`, `line`, `first_line`, and `end_line`. There is no separate heading flag. Use the file extension, not the `prior` field, to tell a heading from a code definition. An occurrence in a section has `holder` and `holder_range` even on the heading line. The range uses inclusive line numbers. In the example, `definition` is `{"name":"RetryDelay","line":3,"first_line":3,"end_line":7}`. The match on line 5 has `"holder":"RetryDelay"` and `"holder_range":[3,5]`.

In text labels, skim keeps balanced brackets in heading names. It checks the name after any byte cut. Skim escapes all brackets if a bracket has no pair or the name contains `[doc limited]`. Skim also escapes `doc:`, an initial `def` word, control characters, bidirectional text controls, and Unicode line separators. JSON keeps the unescaped names.

Skim caps a heading name at 256 bytes before it adds a cut marker. It does not choose a name above this limit as the best heading. If a file has more than 10,000 headings or two headings on one line, skim omits its section names. Skim keeps the other labels and counts the affected files in a note.

## Definition text (`--def`)

Use `skim search NAME --def` to read a definition in the search result. Without `--tokens`, use a bare identifier. Skim prints the body after `def PATH:FIRST-LAST:` only if it finds exactly one definition and labels every file with a match. It must also stay within the parse budget. If skim cannot print the body, it keeps the usual result and exit code, and adds one note on stderr. If a function variable adds a second definition in a different file, use `-g FILE` to select one definition. For a list of words, add [`--tokens N`](#token-limit---tokens).

For example, if `lookup` is on lines 2–4 of `a.rs`, the result starts with:

```text
def a.rs:2-4:
fn lookup() {
    step();
}
```

Skim limits the body to 200 lines, with one line for the cut marker if needed. The body also has a 24,000-byte limit. Skim cuts on whole lines. For a 450-line definition cut by the line limit, the marker is:

```text
[skim] lines elided beyond 199 of 450 — use skim FILE --symbol NAME
```

Text output uses LF line ends and escapes control characters and bidirectional text controls. The byte limit applies after escapes. A stderr note counts the escaped lines. With `--json`, `definitions.sites[0].text` holds the exact source bytes up to the limits, with CRLF intact. If the body does not fit, `definitions.sites[0].text_lines_hidden` gives the number of omitted lines.

`--def` exits 2 with `-l`, `-c`, `-E`, `-F` or `--offset`. If the pattern is not a bare identifier, it must be a list of words with `--tokens N`. On these errors, text mode leaves stdout empty. With `--json`, stdout holds one error object.

## Token limit (`--tokens`)

`--tokens N` without `--def` sets a ceiling on the usual text result. Skim keeps whole output groups, such as a file block in the word view or a line of call numbers. It gives exact counts for the results it leaves out. In the word view, the `not listed:` line counts each file that holds all the words and is not listed. It tells how many of them need a larger `--tokens N` and how many also need a larger `--limit`. With `-i`, `-S` or `-w`, only the `files:` line tells how many files match and how many are listed. With `--def`, the `bodies:` line gives the counts. If no body qualifies, `--def` gives the word view, and its `files:` line gives them. If skim cuts the result of a bare identifier, regex or exact text, the `total:` line says `not all listed or counted`. It also counts the summary lines that skim cut, such as `other:` or a note. If the usual result fits, it does not change. The limit does not change the exit code.

With `--def --tokens N`, skim tries all equal best name matches first, in base file and source order. If none fits, skim tries the next name score. It then tries all equal best comment answers, in the same file and source order. A comment answer needs two counted words in the name and comment together. Most total words win, then most name words. A body above a limit does not set this score. If a best name match already has the best pair, skim adds no comment answer. If nothing qualifies, the file list stays. For a bare identifier, the whole name must match the query. `--limit` does not limit the body set.

Skim never cuts a body. The note on stderr names up to three omitted bodies by path, range and name. It gives the exact count of the rest. This note does not use the stdout budget. The `bodies:` list gives counts by reason. When space permits, it names up to 20 omitted bodies. Use `skim FILE --symbol NAME` to read an omitted body. The cut marker does not add omitted bodies to match lines. It names a larger N only if a larger N can show more. If only the site caps cut bodies, narrow the query or use `-g GLOB`. The limits are 200 lines and 24,000 bytes per body, 24,000 body bytes per file, and 20 bodies. The byte limits apply after text escapes.

For a list of words, if a body prints, no usual match line prints. Skim counts the matching lines of all files outside the printed bodies. It directs you to the same search without `--def`. For a bare identifier, skim keeps the usual lines that fit after the bodies. If no body prints, skim keeps the usual output groups that fit.

N must be from 1 to 10,000,000. It limits stdout only. Notes on stderr do not count. N counts cl100k tokens and is an estimate for other tokenizers, which can give different counts. A very small N can be smaller than the required marker and `total:` line. Skim still prints those lines. If the complete answer is not larger than those lines, skim prints the complete answer. Skim does not start the tokenizer if the result fits in N bytes. If skim needs the tokenizer but it is not available, skim applies N as a byte limit and gives a note on stderr. It then prints a body only as part of a complete answer.

`--tokens` exits 2 with `-l`, `-c`, `-C`, `--full`, `--offset` or `--json`. `--def --tokens N` also exits 2 with `--all`. The other rules for `--def` and the word view still apply. For regex or exact text, use `--tokens N` without `--def`. To use a flag that `--tokens` refuses, omit `--tokens N`. For `-l`, `-c` or `--offset`, also omit `--def`.

## Agent trial

This trial compares `skim search` with three code search tools for agents. Each run gives one question to an LLM sub-agent (Claude Sonnet), with one search tool and a file read tool. Each task ran 3 times for each tool: 4 lookup tasks, 8 multi-site tasks, 2 same-name tasks and 2 pattern tasks, on one Rust repository and two TypeScript repositories. A scorer compares each answer with a fixed answer key, and the pattern class is for information only. The trial ran from 2026-11-14 to 2026-11-17. The re-check ran only the skim arm again, on the lookup and same-name classes, with the search changes of 3.1.0, on 2026-11-18, with the same prompts, repository versions and scorer.

Median calls counts the search calls in the wrapper log of each run; file reads are not in that log. Median tokens is the size of the last model turn above the fixed prompt, so it is a lower bound of the real cost. The prompt showed the subcommand word, so some skim calls typed it twice; each such call exits 2 and the agent calls again. These calls are in the skim counts: lookup 14 of 35 calls (trial) and 7 of 23 (re-check), same name 4 of 11 (trial) and 4 of 10 (re-check). Without them, the skim median calls is 1.0 in lookup and in same name, in both runs.

| Class | Run | Tool (version) | Right | Median calls | Median tokens (lower bound) |
|---|---|---|---:|---:|---:|
| Lookup | re-check | skim 3.1.0 | 10/12 | 2.0 | 3,768 |
| Lookup | trial | skim 3.0.0 pre-release | 9/12 | 2.0 | 3,548 |
| Lookup | trial | ast-grep 0.51.2 | 10/12 | 3.0 | 8,447 |
| Lookup | trial | Semble 0.7.3 | 6/12 | 1.0 | 3,634 |
| Lookup | trial | Serena 2.1.0 | 9/12 | 1.5 | 5,724 |
| Multi-site | trial | skim 3.0.0 pre-release | 24/24 | 1.0 | 2,596 |
| Multi-site | trial | ast-grep 0.51.2 | 19/24 | 2.5 | 7,018 |
| Multi-site | trial | Semble 0.7.3 | 7/24 | 4.0 | 22,218 |
| Multi-site | trial | Serena 2.1.0 | 18/24 | 1.5 | 5,240 |
| Same name | re-check | skim 3.1.0 | 6/6 | 2.0 | 3,504 |
| Same name | trial | skim 3.0.0 pre-release | 6/6 | 2.0 | 3,176 |
| Same name | trial | ast-grep 0.51.2 | 5/6 | 2.5 | 12,886 |
| Same name | trial | Semble 0.7.3 | 1/6 | 4.5 | 29,623 |
| Same name | trial | Serena 2.1.0 | 6/6 | 1.0 | 3,948 |
| Pattern (info) | trial | skim 3.0.0 pre-release | 6/6 | 3.0 | 7,342 |
| Pattern (info) | trial | ast-grep 0.51.2 | 6/6 | 3.0 | 7,168 |
| Pattern (info) | trial | Semble 0.7.3 | 3/6 | 7.5 | 96,104 |
| Pattern (info) | trial | Serena 2.1.0 | 6/6 | 1.5 | 8,536 |

skim loses in these cells: lookup right answers in the trial (9 against 10 for ast-grep), median calls in lookup (against Semble and Serena), in same name and in pattern (against Serena), lookup tokens in the re-check (against Semble), and pattern tokens (against ast-grep).
