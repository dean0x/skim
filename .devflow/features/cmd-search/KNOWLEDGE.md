---
feature: cmd-search
name: Search CLI (skim search subcommand, the scan engine)
description: "Use when changing skim search flags, file listing, the bounded read in safe_fs, views, roles, ranking, output, exit codes, root discovery or old hook cleanup. Keywords: skim search, universe, Containment, safe_fs."
category: architecture
directories: [crates/rskim/src/cmd/search/, crates/rskim/src/cmd/safe_fs.rs]
referencedFiles:
  - crates/rskim/src/cmd/safe_fs.rs
  - crates/rskim/src/cmd/search/mod.rs
  - crates/rskim/src/cmd/search/args.rs
  - crates/rskim/src/cmd/search/filter.rs
  - crates/rskim/src/cmd/search/suggest.rs
  - crates/rskim/src/cmd/search/universe.rs
  - crates/rskim/src/cmd/search/matcher.rs
  - crates/rskim/src/cmd/search/scan.rs
  - crates/rskim/src/cmd/search/classifier.rs
  - crates/rskim/src/cmd/search/roles.rs
  - crates/rskim/src/cmd/search/rank.rs
  - crates/rskim/src/cmd/search/render.rs
  - crates/rskim/src/cmd/search/gitdir.rs
  - crates/rskim/src/cmd/search/hooks.rs
  - crates/rskim/src/cmd/search/legacy_cache.rs
created: 2026-06-21
updated: 2026-12-29
version: 16
---

# Search CLI (skim search subcommand, the scan engine)

## Rules

- **KB-INV-1** A query reads the files and builds nothing. It writes no file, keeps no cache and records no analytics
  row. It starts no other program: the git index is read in process.
- **KB-INV-2** The flag set is closed. `parse_flags` accepts only the flags in the help text. An unknown flag, a removed
  flag, a second pattern or a flag that cannot combine with another exits 2. A removed flag prints nothing on stdout, with or without `--json`. Any other usage error prints
  nothing on stdout, except with `--json`, where it prints one `{"error":"…"}` object.
- **KB-INV-3** Every file the query does not read is counted under one `LeftOut` reason and shown in the last line and
  in the JSON `left_out` object. No file leaves the universe silently.
- **KB-INV-4** Every bound is a named constant. A bound that hides lines prints a note with exact counts and the remedy.
  Nothing is dropped without a count.
- **KB-INV-5** Roles come from syntax. The `def` role uses the `rskim-core` declaration rule (`Declaration.name_bytes`,
  `DeclScan.truncated`). For code, `HolderIndex` agrees with `enclosing_declaration`. Markdown uses a separate section index, never `declarations`.
  Word-view comment evidence adds a pointer. It does not remove the best name line, and it does not change hit roles or file order.
  Search parses with `parse_macro_items` (through `parse_for_labels`), with no time bound. The parse budget counts files and
  file bytes, not the extra macro block parses. A call is a hit in callee position.
  A function variable inside a block can be a definition in TypeScript, TSX and JavaScript, but never a holder.
  In the identifier view, a call can name the one definition in its file if the shape, import and block rules permit it.
  Reuse `scan::call_fits_definition` for the shape and import rules and `roles::scope_holds` for the block test.
  The other calls are not split; a name with two or more definitions gets a note that counts both groups.
- **KB-INV-6** A tracked path and the work tree are untrusted. `Containment` canonicalizes each parent folder once, before
  any file is read, and requires it to stay inside the canonical root. It then reads the file by that canonical parent
  plus the file name, through `safe_fs::read_regular_bounded` (see `KB-INV-10`). Only the last part of the path is opened
  with no link followed (`O_NOFOLLOW`) and no block on a FIFO. The parent folders are checked before the open, not at the
  open: a folder that another process replaces with a link after the check is followed (`docs/search.md` names this limit).
  The opened handle is checked before a byte is read.
- **KB-INV-7** `output::quote_path` C-quotes file names with control characters or bidi format controls
  (U+202A to U+202E, U+2066 to U+2069). It also quotes names that start with a quote, so no name looks like the quoted
  form of another. `output::escape_text` escapes the same characters in line text, except TAB. Letters of a right-to-left
  script print as they are. JSON keeps the serde escapes and marks a path that is not UTF-8 with `"path_lossy": true`.
- **KB-INV-8** The hidden-file and secret-file rule lives in one function (`sensitive_admission`) and one constant
  (`SENSITIVE_PATH_POLICY`) in `universe.rs`. Today every tracked file is listed.
- **KB-INV-9** The old hook block and the old index data are removed only by `skim init`, `skim init --uninstall` and
  `skim --clear-cache`. A query never calls `hooks` or `legacy_cache`. `skim doctor` reports both and exits the same.
- **KB-INV-10** The one copy of the contained read and the atomic write is `crates/rskim/src/cmd/safe_fs.rs`:
  `read_regular_bounded` (`O_NOFOLLOW`, `O_NONBLOCK`, size check on the open handle, a read capped at the bound, text
  step `BoundedFile::into_text` in strict UTF-8) and `write_atomic` (random exclusive temp name in the same folder, mode
  set on the open handle, `sync_all`, then rename). Search uses them in `universe.rs` and `hooks.rs`. `skim init`
  guidance and config writes use them too, so a change there changes both.
- **KB-INV-11** Definition text comes only from the verified phase-B read. The scan owns both body cuts. `render` reads no file.
- **KB-AP-1** Do not add a flag that starts a program or reads a file the query did not list. The closed flag set and the
  `Containment` open are the trust boundary.
- **KB-AP-2** Do not decide a bound's behaviour in the output code, and do not infer the cause of a cut from sums. Phase A
  of `scan` assigns the stored-line quota from the exact counts, in parse order. If the word-view cap would cut lines, it first
  reserves records for possible first-page files. Parse eligibility and file order do not change. Phase B spends the context budget in
  parse order, on the lines each file needs. Each cap that cuts lines is recorded where it cuts (`CapsHit` in
  `ScanOutput`; `context_hidden` for the context cap), so the result does not depend on thread scheduling and the output
  only reads the record.
- **KB-AP-3** Do not treat a name that is missing from the code declaration scan as absent when `DeclScan.truncated` is true.
  The file gets `walk_cap` under `unlabelled`. A truncated Markdown walk drops only the sections.
- **KB-AP-4** Use `skim search: <message>` for search notices and `skim search [debug]: <message>` for search debug output. Add no sub-qualifier. Keep the shared walk-error prefix and elision marker (see The Universe and Output).

- **KB-AP-5** Do not open, read or write a file in search code with `std::fs` calls of your own. Go through `safe_fs`.
  A private copy drops one of the checks (link, FIFO, size, temp name, mode) and the shared tests do not cover it.
- **KB-INV-12** Use the shared root and line-text helpers in search and graph. Give each command its own root phrases.
- **KB-INV-13** Give each graph identifier site one final role in the cursor walk. Defer a Rust macro token until its next sibling decides the role.
- **KB-INV-14** Use `file_prior` for search ranks and impact file marks. Impact passes empty text to keep the rule path-only.
- **KB-INV-15** Take cycle specifiers from their static statements. Keep statement identity and kind on each raw site, not on its text or target file.
- **KB-AP-6** Do not let a debug write abort a walk. Use the shared best-effort stderr writer.

## Overview

`skim search PATTERN` finds where a name is defined and where it is used. It reads the files at each query. There is no
index to build and nothing is cached or written. Two views answer two kinds of question:

- **Labelled view** (one pattern, for a bare identifier the default): the `def` lines first with their line range, a
  clash note when a name has two or more definitions, then the calls with the function that holds each one, then the
  other roles as counts (`--all` lists them, `--full` prints long sections whole).
- **Word view** (a quoted argument with several words): `files: N hold all M words; K listed`, then word counts and the best
  lines for each file. The best code declaration or Markdown heading can lead its file block as a line or a `def` pointer.
  The default list of words ignores case and common words (see Word rule), and its page mixes two orders (see Rank).
  The `called:` block gives name links from listed source files to callable definitions that the page does not show.
  Each definition name must hold a counted word. These links do not resolve calls.

Exit codes of a query: `0` a line matched, `1` no line matched, `2` a usage or input error, `141` on unix when the reader
of stdout closed the pipe (`pipe_closed_exit`).

## Module Structure

`crates/rskim/src/cmd/search/`:

| Module | Job |
|---|---|
| `mod.rs` | Command entry and output. `run`, `build_query`, `search`, `emit`. |
| `args.rs` | `parse_flags`, `SearchAction`, `QueryFlags`, `QueryShape`, `REMOVED_FLAGS`, `SEARCH_HELP_TEXT`, `is_bare_identifier`. |
| `filter.rs` | `PathFilter`: the `-g` and `-t` filters, with the rules of `rg` from the `ignore` crate. |
| `suggest.rs` | `correction`: the command that a usage error prints. |
| `universe.rs` | `list_universe`, `first_listed`, `Containment`, `LeftOut`, `SensitivePolicy`, `sensitive_admission`. |
| `matcher.rs` | `Matcher`: one compiled pattern, the case rules, the whole-word rule, the word-part hit (`word_hit`), the regex size limits. |
| `scan.rs` | `count` (phase A) and `label` / `into_counts` (phase B), `Limits`, `ScanOutput`. |
| `classifier.rs`, `field.rs`, `fields/` | The syntactic field of a byte range: comment, string, code (a name or a body, kept so that the innermost range wins). The role rules read only the comment and string fields. Markdown and data formats have their own classifiers. |
| `roles.rs` | `Role`, `Labels`, `classify_line`, `Unlabelled`: hit roles, holders and word-view sites. |
| `doc_comment.rs` | `word_masks`: comment and Python docstring evidence for code sites. |
| `rank.rs` | `FilePrior`, `rank_labelled`, `rank_words`, `rank_word_view`, `rank_counted_view`, `rank_part_starts`, `merge_word_lists`: file order in parse and display. |
| `render.rs` | `render`: the text views, `-l`, `-c` and the JSON envelope. `usual_view` gives the same text as groups. Pure: it reads no file and writes no stream. |
| `budget.rs` | `render` for `--tokens N`: selects whole groups and bodies. Pure: the counter and the readiness test are arguments. |
| `token_parts.rs` | `TokenCount`, `PartCounter`: counts each long line once for the fill. |
| `gitdir.rs` | `RootRules`, `RootWords`, `resolve_scan_root`, `walk_up`, `find_repository`, `lookup_repository`, `resolve_git_dir`, `resolve_repo_toplevel`, `resolve_common_dir`. |
| `hooks.rs` | Removal of the search git hooks that skim 2.x wrote. |
| `legacy_cache.rs` | Removal of the index data that skim 2.x cached. |

`mod.rs` gives `args`, `gitdir`, `matcher`, `roles`, `scan` and `universe` visibility within `crate::cmd`.
Sibling commands under `crate::cmd` can reuse these `pub(in crate::cmd)` items without a copy:

- `args`: `USAGE_EXIT_CODE`, `MAX_LIMIT`, `UsageError::{new,message}`, `parse_number`, `is_bare_identifier`, `wants_json`.
- `gitdir`: `RootRules`, `RootWords`, `ScanRoot`, `resolve_scan_root`, `Repository`, `Repository::top`, `RepoLookup` and `lookup_repository`.
  `RootRules::from_env()` is the only production constructor. `lookup_repository` canonicalizes the root before the
  walk and returns `RepoLookup::Unresolved` if it cannot resolve the path.
- `matcher`: `PatternKind`, `CaseMode`, `MatcherSpec` and its `pattern`, `kind`, `case` and `word` fields,
  `MatcherError`, `Matcher`, `Matcher::new` and `Matcher::is_match`.
- `roles`: `Unlabelled`, `Unlabelled::key`, `CallShape`, `Labels`, `CallSites`, `CallSite`, `GraphDeclaration`, `has_call_grammar` and `unique_callable_declaration`.
- `scan`: `MAX_SCAN_THREADS`, `LINE_WIDTH_CAP`, `PER_FILE_PARSE_CAP`, `MAX_NAME_BYTES`, `pool_threads`, `digest`, `clip_line` and `call_fits_definition`.
  Graph uses these shared owners. Its read and output contracts are in [cmd-graph](../cmd-graph/KNOWLEDGE.md).
- `universe`: `LeftOut` and `LeftOut::key`, `LeftOutCounts` and its `add` and `iter` methods, `Candidate` and
  `Candidate::rel`, `Listing` and its `candidates` and `left_out` fields, `UniverseError`, `list_universe_with`,
  `Read`, `Containment` and its `new` and `read` methods. Use only `Containment::read` to read a candidate.
  Do not open `top.join(rel)` directly: this skips the parent check, the `O_NOFOLLOW` open and the size bound.

Outside this folder, `crates/rskim/src/cmd/safe_fs.rs` holds `open_no_follow`, `read_regular_bounded` (with
`ReadFailure`, `BoundedFile`) and `write_atomic`. Its tests sit in the same file. `universe.rs` and `hooks.rs` call it.

Tests: `*_tests.rs` beside each module, `run_tests.rs` (root rule, query compile, output form), and the integration
files `crates/rskim/tests/cli_search.rs` (the real binary on small git repositories), `cli_search_security.rs`
(untrusted input: flags that start a program, paths that leave the root, caps, odd path names, files that block a
reader) and `cli_search_legacy.rs` (every removed flag exits 2 with nothing on stdout and nothing written).

## CLI Flag Surface

`-i`, `-S` (smart case), `-w`, `-F`, `-E`, `-g GLOB`, `-t TYPE` (repeat both; a leading `!` leaves files out; at most
`MAX_FILTERS` = 64 together), `-l`, `-c`, `-C N` (0 to `MAX_CONTEXT` = 100), `--all`, `--full`, `--def`, `--json`,
`--limit N` (at most `MAX_LIMIT` = 1,000,000), `--tokens N` (1 to `MAX_TOKENS` = 10,000,000), `--offset N`, `--root DIR`, `-n` (accepted, does nothing). Short boolean flags join
(`-iwF`).

- A pattern with ASCII whitespace and no `-F` or `-E` is a list of words: split on whitespace, drop empty parts, keep the
  first copy of each exact word. One word left is a plain pattern. `MAX_WORDS` = 16 bounds the typed words under the legacy
  rule, and the counted words under the counted rule (see Word rule).
- `is_bare_identifier` (`^[\p{XID_Start}_$][\p{XID_Continue}$]*$`) selects the labelled view without `--all`.
  `-E` and `-F` turn this off. Every other single pattern gives the labelled view with `--all`.
- `-l` and `-c` list every file in path order and ignore `--limit` and `--offset`. The summary goes to stderr.
  They refuse each other, `-C`, `--all`, `--full`, `--def`, `--tokens` and `--json`. The word view also refuses
  `-C`, `--all` and `--full`. `-c` also refuses a list of words.
- `-l` with a list of words lists only the files that hold all the words (`words_matched`, the count of the word view
  heading). The summary counts the files that hold only some. If no file holds all, stdout is empty and the exit code is 1.
- `--def` needs a bare identifier, or a list of words with `--tokens N`. It refuses `-l`, `-c`, `-E`, `-F`,
  and an explicit `--offset` (even `0`). These refusals exit 2 with a stderr message. Stdout is empty unless
  `--json` is present, in which case stdout has one `{"error":"…"}` line.
- `--tokens` refuses `-l`, `-c`, `-C`, `--full`, `--offset` and `--json`. `--def --tokens` also refuses `--all`.
  `suggest.rs` adds `--tokens 1500` (`DEFAULT_DEF_TOKENS`) to `--def` with a list of words. For `-l` or `-c` with one
  pattern, and for `-l` with a list of words, it drops the budget. With a list of words it drops `-c`, and with `--def` also `-l`.
- `--def` uses the normal search scope, with and without `--tokens`. A body can come from a tracked hidden file or a tracked file that holds secrets.
- `REMOVED_FLAGS` holds the 15 flags that exit 2 with the replacement named: `--ast`, `--hot`, `--cold`, `--risky`,
  `--blast-radius`, `--weights`, `--phrase`, `--near`, `--build`, `--rebuild`, `--update`, `--stats`, `--install-hooks`,
  `--remove-hooks`, `--lang`. `-j` has its own message. The message quotes the flag name from the table, never the
  argument text, so an attached value cannot reach the terminal.
- An extra positional argument is a usage error whose text depends on the argument (`Draft::positional`). A number after
  `-n` and a repeated `search` word get fixed text that never echoes the argument. Any other extra argument is named once:
  `shown_argument` cuts it to at most 64 bytes (`SHOWN_ARGUMENT_BYTES`) on a character boundary, then Debug-quotes it, then
  adds `…[+N bytes]` with the exact count of hidden bytes after the closing quote. The remedy (`--root DIR`, `-g GLOB`) is
  fixed text.
- `suggest.rs` adds `; run: COMMAND` after the message of a usage error (`correction`). It splits the arguments as
  `parse_flags` does, changes only the known mistakes, and then checks its own answer: the new arguments must parse, the
  pattern and the filters must compile, and each path must hold a file that the search lists (`first_listed`). When one
  check fails, there is no command. Add a new form only with an integration test that runs the printed command.
- A path becomes `-g` relative to the root of the query. It becomes `--root` when it is outside that root, or when the
  user already gives a `-g` that keeps files, because two such globs keep the files of both.
- `output::shell_command` quotes each argument for sh, bash and zsh. It returns `None` for a control, format or invisible
  character and for a line above `MAX_COMMAND_BYTES`. Use it for every command that holds text of the user.

## Word rule (`args.rs`, `scan.rs`, `rank.rs`)

- `WordRule::for_flags` gives `Legacy` with `-i`, `-S`, `-w` or `--def`: the typed words, one group, no ignored word. Every
  other list is `Counted`. `suggest.rs` must use the same rule. The list or pattern shape comes first, from the exact words,
  so `Foo foo` stays a list.
- `counted_word_query` keeps one copy of each word by ASCII case. `definition_words` then drops the 60 `COMMON_WORDS`
  (`roles.rs`), unless fewer than two words remain. At most 16 words count. With more than 16 typed words
  (`TypedWords::TooMany`), there is no exact group.
- The new order, the added place and the extra place act only under `Counted`.
- Each file has two counts: the typed words with case (`ExactWordFile`) and the counted words without case (`word_lines`).
  `rank_counted_view` makes the list of `today`: the exact group first, then the counted files that are not in it. Each
  group ranks by the word view rules and applies `FALLBACK_MIN_FILES` (3) by itself. So a partial exact file can stand
  before a full counted file. `merge_word_lists` then mixes this list with the new order (see Rank).
- An exact match with no counted hit is not a row. It goes to `ScanOutput.link_only`: it takes part in the exact rank and
  gives no `called:` link, because a name that holds a counted word puts that word on its line.
- The first pass of an exact file (`collect_lines`, `roles_replaced`) asks for a role only for a definition line or a line
  that gets a record. It leaves the role counts empty: the second pass writes them, and no output reads those of a
  `link_only` file. A new reader of first-pass roles must change this rule.
- A new file or word must not remove a pointer or definition line of the exact group. `merge_counted_file` protects the
  exact definition lines (`protected_defs`) and keeps the exact best declaration.
- The scoreboard oracle has its own copy of this rule. Change both (see `search-scoreboard`).
- A protected definition line can have no counted word, or a counted role other than `def`. The text view lists it.
  `mark_uncounted_defs` records both cases from the lines themselves (`FileScan.ignored_only`, `.uncounted_defs`),
  because the caps can keep a counted line out of the records. JSON leaves uncounted lines out of
  `definitions.sites`, does not subtract an ignored-only line from `occurrences_elided`, and marks its occurrence
  with `"counted": false`. `best_word_lines` and `shortfall` do not read these fields: ignored-only lines can take
  both places of a file, with no note for the counted lines that the stored-line cap cut.

## Dispatch Flow (`mod.rs`)

1. `args::parse_flags` gives `Help`, `Removed(message)` or `Query(flags)`. A parse error is `fail`: exit 2, the message on
   stderr, and with `--json` the `{"error": …}` object on stdout.
2. `gitdir::resolve_scan_root` takes the canonical current folder, optional `--root`, `RootRules` and `SEARCH_ROOT_WORDS`.
   The explicit folder must exist. Without it, `walk_up` selects the repository root or the current folder alone.
   A notice on stderr names an implicit repository root when it differs from the current folder. The current folder `/` needs `--root /`.
3. `search`: `build_query` (compile the matcher, under the regex size limits), `PathFilter::new`, `universe::list_universe`,
   `listing.retain(filter)`, `scan::count` (phase A), then `label()` for the lines view or `into_counts()` for `-l` and
   `-c`, then `budget::render` with `--tokens`, else `render::render`. Per-stage timings go through `crate::debug_log!`.
4. `emit`: the notes on stderr first, then stdout, so a harness that shows only the start of a large output still shows the notes. A note that cannot be written stops the notes, not the result. A closed pipe at any write gives exit 141.

## The Universe (`universe.rs`)

- **The set.** Every git-tracked regular file, read from the git index in process through `gix` (gitlinks and
  skip-worktree entries are dropped), plus the files of an ignore-aware walk of the root (hidden and ignored files are
  skipped, links are not followed). A root that is a folder inside a repository (`--root`) lists the tracked files below
  it, read from the index of the repository that holds it (`tracked_source`). The lookup has three states
  (`Tracked`): a repository, no repository (the only state that gives a walk-only universe), and unresolved. Outside a
  repository the walk is the whole set. There is no language allow-list, no minified gate and no file cap. Hidden and secret-bearing tracked files
  are listed (policy A).
- **Left out.** `LeftOut`: `binary` (a NUL byte in the first `BINARY_PROBE_BYTES` = 8192), `not_utf8`, `too_large`
  (above `MAX_FILE_BYTES` = 5 MiB), `unreadable` (an I/O error, a permission error, or a handle that is not a regular
  file), `vanished` (tracked but absent, or replaced by a folder), `outside_root` (the real path leaves the canonical root, or the index names a
  path that is not a plain relative path) and `symlink` (a tracked mode `120000` entry or a walked link, counted and
  never read). `read_file` in `universe.rs` maps each `safe_fs::ReadFailure` to one reason (`left_out_for`) and does the
  NUL probe and the UTF-8 check on the bytes itself.
- **Policy A.** `SENSITIVE_PATH_POLICY = SensitivePolicy::List` and `sensitive_admission` admit every path. To leave
  hidden or secret-bearing tracked files out, add a variant, change the constant and the match in the function, and
  update the help text, `docs/search.md`, CHANGELOG and the scoreboard text universe together. `-g '!NAME'` leaves one file out
  today.
- **Opening the repository.** `own_index_options` lets gix read the configuration of the repository only, and nothing
  from the environment except the home folder. Its overrides fix the index path, switch replace refs off and remove the
  gix memory limit for a repository of another user. The ignore rules of the walk still use `core.excludesFile`.
- **Errors.** `UniverseError::GitIndex` when the root has a `.git` entry and its index cannot be read: exit 2.
  `UniverseError::Repository` when a repository holds the root but its state cannot be read (a `.git` entry that
  cannot be examined, a pointer or git directory that cannot be read, no readable `HEAD` file): exit 2, with
  `{"error":…}` on stdout under `--json`. A tracked file never leaves the answer with no count.
  `walk_entries` counts an unreadable entry even if stderr is closed. With debug on, it attempts a write with the exact
  prefix `skim [debug]: walk error: ` and the quoted error. It uses `write_line_to_stderr`, as do startup and `debug_log!`.

## Scan (`scan.rs`)

One rayon pool. `pool_threads` takes the smallest of `MAX_SCAN_THREADS` = 8, the hardware threads and the
`RAYON_NUM_THREADS` of the user. Without that variable, the limit is `DEFAULT_SCAN_THREADS` = 4, or `BUSY_SCAN_THREADS`
= 2 if the load average of the last minute is at or above the hardware threads. With no load average (Windows, an
error), it is 4. Zero or a value that is not a number counts as not set. `skim graph`, `skim discover` and the token
count of `--tokens` use the same function. The answer is the same for each thread count.
With `SKIM_DEBUG=1`, search and graph print `pool threads: N`. Two phases run one after the other.

- **Phase A (`count`)** reads every admitted file once. It counts the matching lines exactly (per word for a word
  query, and both counts for a counted list), notes whether a matching line holds a declaration keyword before the match,
  takes the file prior and a digest of the content. It keeps no line text, so memory is O(files). For a counted list it
  also counts, per word, the lines with a hit at the start of a word part (`part_lines`), and `mark_new_order` gives the
  first files of the new order their `new_place`.
- **Phase B (`label`)** visits the matched files in parse order. It reads each file with `Containment::read` and checks
  the length and digest against phase A. A file that fails this check has the `changed` reason. Phase B labels each
  verified file once (a Rust file with macro blocks can need more parses; see `symbol-read`). `cost.bytes_parsed` includes
  the extra bytes (`extra_parse_bytes`). It decides the role of every matching line and stores line records up to a fixed cap.
  Role counts are exact for every matching line, stored or not. With `-C` it then keeps the context lines of the stored records: the files run in waves of at most
  `MAX_SCAN_THREADS`, and after each wave the context budget goes to the files of the wave in parse order, on the lines
  each file needs. A wave holds the text of its files, so that memory is at most `MAX_SCAN_THREADS` files.

`Limits` (all named constants): `MAX_STORED_LINES` = 10,000; `MAX_CONTEXT_LINES` = 100,000; `PARSE_BUDGET_FILES` = 500;
`PARSE_BUDGET_BYTES` = 32 MiB; `PER_FILE_PARSE_CAP` = 1 MiB; `MAX_DEF_SITES_PER_FILE` = 100 (the
`Limits::max_def_sites_per_file` field); `MAX_DEF_SITES` = 10,000; `LINE_WIDTH_CAP` = 300. A file the budget leaves
unparsed keeps its lines under `unlabelled` with a reason (`Unlabelled`: `budget`, `parse_cap`, `parse_failed`,
`changed`, `walk_cap`). No bound reads the clock: the labels, and so the order, depend only on the files, so a page or
a repeat call under load gives the same answer.
With an exact group, its files take the parse budget first. The other counted files get a separate reserve:
`COUNTED_PARSE_FILES` = 10 and `COUNTED_PARSE_BYTES` = 10 MiB. A file past the reserve has the reason
`counted_budget`, and the note states the reserve. With files past both, `note_reasons` counts them under the
budget: a longer note would take lines from a `--tokens` answer. `parse.budget_hit` is true for the budget or the reserve.

**Reserve of the new order** (`reserve_new_order`). A new file can be far down in parse order, so each file with a
`new_place` (at most `NEW_ORDER_PLACES` = 10) gets one parse if a budget or a reserve is spent (`reserved_parse`), and
line records up to two. `PER_FILE_PARSE_CAP` stays. This is on top of all allocations of today and of
`MAX_STORED_LINES`, so it costs at most 10 parses, 10 MiB and 20 lines. A file that only the reserve parsed gives
today's order and the links of the exact group nothing, and it takes the shared definition budgets after all other files.
So the list of today stays as it is without the reserve.

The stored-line quota of a file counts every matching line, definitions included, because phase A cannot tell them
apart; the definitions have their own two caps. `ScanOutput.caps` (`CapsHit`) says which of three caps cut a line: the
stored-line cap, the per-file definition cap and the definition cap over all files. The note names them
(`stored-line cap`, `per-file definition cap`, `definition cap`) and the stderr marker joins the remedy of each cap that
fired. The per-file cap has its own remedy, `read the file with skim FILE --mode=signatures`, because `-c`, `-l` and a
narrower pattern do not show the cut definitions of one file.

`ScanConfig.definition_mode` selects the body store in one place: `Ordinary`, `Unique` (`--def`) or `Budgeted`
(`--def --tokens N`). In `Unique` mode, phase B records the declaration count for the query in `FileScan.def_declarations`.
It sets `FileScan.def_body` only for one declaration, one `def` role line and one stored site with a source range.
The `--def` note counts declarations across the scan. Normal search counts definition-role lines.
`DefBody` keeps the exact prefix (line ends intact), the hidden line count,
and the byte count of the cut from the line-limited prefix. Its `DefText` view keeps a separate prefix for text output.
Both come from the same verified source, with no extra read. The all-files site cap clears `def_body` if it removes
its definition record.

`DEF_TEXT_MAX_LINES` = 200 and `DEF_TEXT_MAX_BYTES` = 24,000. When the line cap cuts, reserve one line for the marker.
Then apply the byte cap on whole lines to each view separately. In text, `escape_text` escapes control characters and
bidi controls, and each line ends in LF. The byte cap counts these escaped lines and their LF ends, not the marker.
If the first line alone exceeds the byte cap for a view, that view has no body lines.

**Budgeted bodies.** `file_budget_definitions` keeps the eligible name sites and comment candidates in each file, up to the site limit.
A comment body needs two counted words in name and comment together. A bare identifier needs an equal whole name.
Sort by start line, then longest range on that line, then name position. Apply `MAX_WORD_DEFS_PER_FILE` after the sort.
`FileBodyStore` keeps only whole escaped bodies from the verified text. A body above the two caps, or past 24,000 stored
bytes in its file, stays as a site with a `BodyOmission`. Definitions that start on one line share the stored bytes.
`merge_budget_definitions` orders name sites by name word count. Ties go by file prior, base word rank, then site order.
It finds the best pair of total words and name words among the printable sites. It keeps all equal comment answers, unless a best name
match already has that pair. Apply `MAX_WORD_DEFS` last. A cut before the comparison can keep a weaker site.
Each site that is not stored is in exactly one count: `weaker_sites`, `file_site_cap` or `global_site_cap`.

**Best site.** For a word query, phase B calls `Labels::word_definitions` on the verified parse, once for each word list
(exact, and counted when it differs). At equal word evidence, a definition outside a macro block wins.
`best_word_declaration` supplies `FileScan.best_declaration`. `file_budget_definitions` reuses the scored code sites.
`best_name_declaration` selects a separate name site and excludes supplemental C sites. `collect_lines` gives the best name line
priority within its quota. It keeps an unmatched name line separately and does not change the match count. A heading takes no line slot.
A changed or unparsed file has no best site. The scorer skips and counts names and headings above `MAX_NAME_BYTES`.

Word-view name links use only files phase B already parsed. They add no file read or parse.
`MAX_CALLED_NAMES_PER_FILE` = 32 bounds distinct called names per file; each keeps its first call line.
`MAX_WORD_DEFS_PER_FILE` = 64 and `MAX_WORD_DEFS` = 5,000 bound callable definitions per file and across files in parse order.
`MAX_NAME_BYTES` = 256 bounds stored name bytes; `MAX_CALLED_SHOWN` = 10 bounds the displayed definitions.
`CapsHit.called_names`, `.file_word_defs`, `.all_word_defs` and `.name_bytes` record each scan cut where it occurs.
Text notes and JSON `notices` give exact counts and remedies. Display cuts say `not listed:` with the exact count.
When unmatched called names and unlabelled matched files both exist, a note counts them.
The note says `no stored definition` when a word-definition cap fired.
Only an unlabelled `budget` or `counted_budget` reason adds the remedy to narrow the pattern for more labels.

## Roles (`roles.rs`)

`Role` is in tier order: `def`, `call`, `ref`, `unlabelled`, `import`, `string`, `comment`, `text`, `partial`. A line takes
the best role among its matches. Rule order for one match: `def` when the match range equals the name range of a
declaration; `call` when the identifier is in a callee position; `comment` or `string` from the classifier field;
`import` when an ancestor is an import node; `ref` for any other code. A file with no grammar, and Markdown prose, is
`text`. A hit with an identifier character before or after it, in an identifier query, is `partial` (decided from the
line, no parse). `MAX_CALLEE_HOPS` bounds the call rule. The import rule uses the file's import ranges.
`Labels::holder` builds a `HolderIndex` at the first lookup in a code file or a Markdown file with valid sections.
A binary search finds the holder for a byte. For Markdown, the holder is the innermost section at the match, even for `partial`.
`MarkdownSections::new` takes selection ranges and optional holder ends from `rskim_core::markdown_search_sections`.
Selection uses the same ranges as `--symbol`. Only a heading in the same container can end a holder. A heading in a block quote or list
item ends at that container's end if no heading ends it sooner. Then the outer holder returns. With no such heading, the index uses
the selection ranges. It drops all sections if the walk stops or
starts do not strictly increase, as when two headings share an LF row. This does not make the file unlabelled.
It clips long heading names with `MAX_NAME_BYTES` and a byte marker. It does not add headings to `declarations`.

A Rust macro argument is a flat token tree with no call node. There `is_macro_argument_callee` labels an identifier
`call` when the next token is a parenthesised group and the token before it is not a definition keyword (`fn`,
`struct`, `enum`, `union`, `trait`, `type`). Every other identifier in the token tree is `ref`.

**Identifier-view call assignment** is narrower than the `call` role. It applies to Rust, TypeScript, JavaScript, Python and Go only.
The file must have exactly one definition-role line, its retained definition record, and exactly one declaration of the name.
The callee text must equal that name byte for byte, and the declaration must be callable.
`roles::unique_callable_declaration` takes all declarations of the name, not just the callable ones. Search and graph both use it.
`roles::decide_call_shape` returns `Plain`, `OwnMember` or `Other` for both consumers.
`scan::call_fits_definition(shape: CallShape, is_method: bool, imports_of_name: u64) -> bool` owns the rule in cmd-search KB-INV-5.
A plain call needs a non-method and no import of that name. A `self.`, `this.` or `Self::` call needs a method.
An import does not prevent a method assignment. Macros, macro arguments, generic calls, `Type::name` and other receivers do not fit.

Search counts import-role lines. `assigned_call_line` collects a distinct shape mask for all call matches on a line.
A different callee name or a call outside the definition's scope rejects the line. `collect_lines` counts each eligible line in `call_shape_counts` before the stored-line quota check.
After the file scan, `collect_lines` uses the final import count to test the shapes with the shared predicate.
It counts a mask only if all its shapes fit. Thus the clash note includes lines with no stored record.
Graph counts import identifier occurrences by name. It tests each site, so a mixed-shape line can give one assigned edge but no search assignment.
Any cut that removes the definition record clears the file's assignments. The per-file quota gives definitions without `scope` priority and keeps the retained records in source order. The global quota still cuts in source order.
`Declaration.scope` tests the nearest block for a nested function or a function variable inside a block in TypeScript, TSX and JavaScript. A direct function in TypeScript `declare global` has no scope. There is no name or container resolution. A shadow that the declaration scan does not see can still give a wrong mark.
In a non-strict `.js` file, a function declared inside a block is also visible after that block, but a call there gets no `(def N)` mark.

**Word-view name links** use `name_holds_word`: whole tokens, compared with `eq_ignore_ascii_case`.
Separators, lower-to-upper case, acronym ends and letter/digit boundaries split tokens. There is no plural rule or substring match.
`called_names` collects any `is_callee` shape. `word_declarations` keeps only callable declarations that hold bytes and whose name holds a counted word.
Callable kinds include Rust functions and signatures; TS/JS functions, generators, methods and function-valued variable declarations;
Python functions; Go functions and methods; and function or method kinds in other languages. A function variable inside a block is not a link target and uses no link quota. Fields, variants and type aliases do not count.
**Word-view code sites.** `Labels::word_definitions` uses `WordDefinition::score`: count distinct query words in the union
of the name and its comment evidence. Require at least two. For ties, `best_word_declaration` prefers more name words,
then the first name by byte position. `COMMON_WORDS` removes common terms from both evidence masks and `doc_words`.
If fewer than two distinct words remain, use all terms. `doc_words` keeps the order and spelling of the query.
`rank_name_words` uses the unfiltered name mask. It does not depend on a selected definition. This filter also applies with
`-i`, `-S`, `-w` and `--def`, where line matches and file word counts use all typed words.
`word_definition_kind` excludes fields, enum variants, modules and namespaces. Types and top-level constants can count.
The core scan misses TypeScript namespace names, the tested SQL table and function forms, C and C++ functions, Python variables and Go type aliases. The word view adds a C or C++ function site only when the comment adds a query word. The site has a compound body and a name from the bounded declarator walk. The site does not change hit roles, name-only matches or file rank. A return type, prototype or other type use with no body gets no comment evidence from the enclosing function or declaration.

`doc_comment::word_masks` walks the existing tree. It takes touching comment rows that start before code and end at the syntax anchor. Attributes and decorators continue a group, even on the definition row. A bounded declaration prefix scan also reads comments after annotations in Java, Kotlin, JavaScript and TypeScript. It does not read the body. A later comment on the same row gives no words but keeps the group. Blank rows outside a comment, other code and Rust inner doc comments break it.

A wrapper can pass evidence to its first child at the same byte. Explicit wrappers include exports, C aggregate typedefs, C++ templates and Ruby method modifiers. A JavaScript or TypeScript variable uses the list comment only if no comment touches the variable. A Go group does not pass its outer comment to its members.
`skip_comment` checks the first text of each comment span for a known linter or formatter directive. It skips the full span.
It also skips a plain `//` comment that contains only a bare ASCII identifier followed by `();`. Other disabled code can count.
`MAX_COMMENT_LINES` and `MAX_COMMENT_BYTES` bound the evidence. A byte cut drops the incomplete word.
`word_mask` splits each kept span once and compares whole name tokens without regard to ASCII case.
The scan carries a true `doc_limited` flag to the pointer and body header. JSON uses `definition.doc_limited`.

For Python, `python_docstring` uses only a single string literal as the first statement in a function or class body.
Only an empty prefix, `r` or `u` qualifies, in either case. Joined strings, bytes literals and f-strings do not qualify.

**Word-view headings.** `WordDefinitions::for_headings` needs two distinct query words in the heading name.
Most words win. An equally strong heading inside the current best section replaces it. Otherwise the first stays.
This comparison uses the selection ranges, not the container limits for holders.
A clipped heading cannot win. Headings have zero `def_words` and no `doc_words`. They supply no body or name link.

**Added place and extra place.** `added_search` and `AddedSearch::choose` (`roles.rs`) choose `FileScan.added_place`
(JSON `added_definition`) and `FileScan.extra_place` (`extra_definition`), only under the counted rule and only in a code
file with declarations. C and C++ functions and Markdown headings get neither.

- A candidate is a `word_definition_kind` declaration with a name within `MAX_NAME_BYTES` and at least two counted words
  in name, comment and body, as whole name tokens. It is not around or inside a shown place (`shown_places`).
- A definition of more than `MAX_BODY_WORD_LINES` = 200 lines gives no body words: a long body holds most words by chance.
- The added place also needs a counted word in its name, and fewer than `MAX_SHOWN_PLACES` = 2 shown places, so it never
  replaces one.
- The extra place needs no word in its name, because the definition that does the work can have a name without one. It is
  not around or inside the added place. It does not depend on the number of shown places, so a file shows at most three.
- For both: most words in name, comment and body win, then in name and comment, then in the name, then the shorter, then
  the first.
- Body words come from the line pass (`note_line`), with no second read or walk.
- These `rivals` stay apart from `matches`, which also supplies the `--def` bodies.

The link is by name, not import or type resolution. A renamed import can be missed; a same-name definition can be unrelated.
A file with no content match is not parsed. A file left unparsed by a bound cannot supply a definition.

### Graph call and use sites

`has_call_grammar` tests whether `call_kinds` has an entry for the extension-selected language.
`Labels::for_graph` selects the grammar variant and collects declarations without the search classifier or name index.
`Labels::seed_scan` shares the guarded parse with `Labels::for_graph`. It drops the tree and returns top-level names with truncation and syntax error flags.
Both use `parse_for_labels`, as search does. `MacroLookup` keeps the erased macro block tokens: the block macro name is a
call, and its path parts are references.
A parse failure returns an error. A truncated seed scan keeps partial names. `Labels::for_graph` still returns `WalkCap` for truncation.
Pass the same source to `Labels::call_sites`. Other label variants return `WalkCap`, not an empty `Complete` result.
One top-down cursor walk collects calls and import identifiers. The optional seed predicate selects ref and import rows in that same walk.
The cursor tracks open declarations to find each holder. Declaration name ranges do not become use sites.

A `CallSite` has a callee byte range, a one-based line, a zero-based byte column, and a shape.
It also has flags for macro namespace, macro argument and import context. Its optional holder indexes the returned declarations.
A `UseSite` has a byte range, line, column, optional holder and a `UseRole` of `Ref` or `Import`.
`Complete` keeps the sites and declarations. It counts import identifiers by exact name in `import_names`.
`long_names` and `long_import_names` count separate omissions. `syntax_error` reports a recovered tree without discarding formed rows.
`CallCap`, `UseCap` and `WalkCap` return no partial data.

For cmd-search KB-INV-13, `MacroTokens` holds a pending use. Drop it if the next sibling makes the token a call.
If the next sibling does not make a call, record the use. Also record it when the cursor leaves the token list without a sibling.
The parity test compares graph and search roles for identifier leaves. Its exceptions are `self`, `this`, `crate` and predefined types.

`graph_walk_and_shared_shape_use_no_per_identifier_lookups` checks both marked regions in `roles.rs`.
Keep per-identifier tree lookups out of the graph cursor and the shared shape decision.

**TP-7 callee field evidence.** The pinned schemas mark the callee fields as required and single in the assignment grammars.
Rust uses `function` and `macro`. Python and Go use `function`. JavaScript, TypeScript and TSX use `function` and `constructor`.
The probe tested 59 malformed fragments. In 49 trees with syntax errors, all 30 recovered call nodes had the callee field.
The probe found no fixture that distinguishes the field check. Keep the check and its recorded equivalence.

### Graph specifier sites

`Extract::Specifiers` calls `Labels::specifier_sites`, not `Labels::for_graph` or `Labels::call_sites`.
It parses through `parse_graph` and uses the same bounded cursor walker as calls. It does not scan declarations or collect calls and uses.
`CallSites::Complete` supplies the raw specifier vector and `syntax_error`. Its call, use and declaration vectors are empty in this mode.

- `SpecifierKind` is `Value`, `Type`, `Load`, `TypeChecking` or `Local`.
- `SpecifierTarget` keeps a JS source byte range, a Python module or member with a dot count and name, or a `Rejected` reason.
  Shape, refused and long rejections carry no text. A Python name borrows source unless the extractor must join identifier tokens.
- `SpecifierSite` adds a one-based line and `statement_byte`. The byte offset identifies one statement even if several share a line.
  The graph resolver uses it to charge a dots-only Python package fallback at most once per statement.

The TS and JS cursor frame owns the kind on the import or export statement. A direct `type` token changes that kind to `Type`.
An inline `{ type X }` is in a nested clause and does not change it. The TS import-require clause inherits the statement kind.
The source field supplies the target. A call expression does not create a specifier site.

A Python frame inherits the outer kind. It passes `Local` into the body of a function and gives it priority over guards.
It passes `TypeChecking` into the consequence of an exact `TYPE_CHECKING` or `X.TYPE_CHECKING` test in an `if`, unless `Local` applies.
It passes the outer kind to `elif` and `else`. An ordinary nested block keeps its inherited kind. A `try` or class does not set a kind.
The import statement chooses the kind for every row it produces. The name or alias does not change the kind.

The site limit counts raw rows, even rows with a `Rejected` target. Above the limit, `CallSites::SpecifierCap` returns no partial data.
A tree bound returns `WalkCap` instead. A recovered tree can return formed sites with `syntax_error` if no bound cuts the walk.
`build::pack_specifiers` converts the sites to owned, bounded task records. The resolver and output rules belong to [Code graph](../cmd-graph/KNOWLEDGE.md#cycles).

## Rank (`rank.rs`)

- **Labelled view** key: best-role tier ascending, file prior ascending, matched lines descending, path ascending.
- **Word view** base key (`rank_words`): words matched descending, file prior ascending, `def_words` descending,
  stem word match descending, sum of `ln(1 + count)` descending, path ascending. `name_holds_word` tests the stem without
  regard to case. Non-UTF-8 stems use `to_string_lossy`. `def_words` (`d`) is the most distinct query words in any eligible
  declaration name, or 0 if fewer than two. This count can come from a declaration other than the shown winner.
  `word_rank` makes the key and the score `20000*w + 4000*(4-p) + 200*d + 100*h + min(sum,99)` together.
  `plan_jobs` uses this base order with `def_words` = 0. The parse order does not depend on the page.
- `rank_word_view` keeps the first `WORD_VIEW_HEAD` (5) files and all partial matches in base order. It sorts the rest of the
  full matches by mean `ln(1 + count)` minus the file penalty, descending, then path ascending. A counted list applies it to
  each of its two groups (see Word rule). The penalties are
  `CHANGELOG_TAIL_PENALTY` (0.2) and `GENERATED_TAIL_PENALTY` (1.0). Other files have no penalty.
  `WORD_TAIL_KEY_SCALE` rounds the tail key to nine decimal places before sort and score. The score is
  `20000*w - WORD_TAIL_SCORE_OFFSET + key`. Full matches stay a prefix of each group. A stem hit alone cannot admit a file.
  The default is `WORD_VIEW_DEFAULT_LIMIT` = 10 files, `WORD_VIEW_BEST_LINES` = 2 lines each.
- `file_prior` gives the first rule that fits: generated markers (the first `GENERATED_PROBE_LINES` lines or file names),
  changelog names, docs folders and extensions, test folders or names, then source.
  Test names include `_test.go`, `_test.py`, `test_*.py`, `_tests.rs`, and names with a full `.test.` or `.spec.` part.
  Impact text and JSON use this shared function with empty content (cmd-search KB-INV-14).
  A Rust inline test module in a source file does not make the path a test path.
- One function per view computes the key and the score together, so the score never increases down the ranked list.
- **New order** (`rank_part_starts`, counted rule only). A hit counts if it starts a word part: `starts_word_part`
  refuses it only between two characters with case where `part_border` (the border rule of `name_tokens`) gives no
  border. Case is ignored. Key: `new_order_kind` ascending, then the sum over the words of
  `ln(1 + N/df) * ln(1 + count)` descending (rounded with `WORD_TAIL_KEY_SCALE`), then path. `N` = searched files,
  `count` = lines of the file with such a hit, `df` = files with such a line. A file with no such line is not in the
  order. It has no all-words or three-file condition. After a refused hit, `Matcher::word_hit` goes on one character
  later. If the next refused hit starts inside the one before it, the word overlaps itself: the search then goes on at the
  next start of a word part, because a hit before it is refused too. So a word of one repeated letter costs about one
  search of the line.
  The refused hits cover the line at most `REFUSED_HIT_READS` (4) times, then the line counts as a hit inside a word.
  Only a word that overlaps itself gets there, on a line where the refused hits hold the start of a word part.
- `new_order_kind` is `file_prior`, but a file below a `VENDORED_FOLDERS` folder, `.min.js`, `.min.css`, `.po` and `.pot`
  count as generated (case exact). Only the new order uses it: today's list and the labelled view keep their answers.
- **Mixed list** (`merge_word_lists`): place `i` of today, then place `i` of the new order, for `i` up to
  `NEW_ORDER_PLACES` = 10. A file outside the first ten of today takes its turn only if `WordInput::may_be_added` accepts
  it: `ADDED_FILE_WORDS` = 2 counted words (`words_matched`), or all words of a shorter query. A refused turn stays empty,
  no later file moves up, and the file keeps its place of today. It keeps its reserve too, because the scan runs before
  the list of today is known. Later copies go away, then the rest of today follows. So the first five of today stay in the
  first ten, and the list gets at most ten more files. `score` is the list length minus the position, because the two
  orders have no common key.
- `RankedList.today_places` gives no place to a file that stands after place ten of today and is in the new order with an
  accepted turn: the new order put it on the page. The `called:` block reads these places.

## Output (`render.rs`)

- Text: `def` lines, the clash note, the `calls:` section (each line `path:line: [holder] text`), an `other:` line for the
  roles the default view only counts, and the `total:` line (`N lines in M files, all listed or counted; K files
  searched, L left out`).
- JSON: one compact line. Keys: `query`, `match_mode`, `case`, `view`, `total_lines`, `total_files`, `has_more`,
  `definitions` (`count`, `at_least`, `sites_not_listed`, `sites`), `files` (`path`, `rank`, `score`, `prior`, `labelled`, `words_matched`,
  `words_total`, `line_count`, `roles`, `occurrences`), `searched_files`, `left_out` (the seven keys), `parse`, `cost`,
  `notices` and `duration_ms`. An error is `{"error": "…"}`.
- A word answer adds `words` and `files_with_all_words`. Under the counted rule it adds `ignored_words` (`[]` if none), and
  `words`, `word_counts`, `words_total` and `words_matched` hold counted words only; `case` is `insensitive`.
  `total_files` counts the mixed list, and `score` gives only its order.
- Under the counted rule, text names the ignored words in the heading. A mixed page can hold weaker files and files with
  all words after them. `word_heading` adds a note that says so. `UnlistedFull` counts all full files that the answer
  does not list: those after the page, and those of the page that a `--tokens` cut drops. Its note names each cause, and its
  flag reaches the last file (`--limit`, or `--offset` past `MAX_LIMIT`). `write_cut_prefix` writes the note again for the
  listed files. It adds the note if the uncut view has none, but not if no file is listed. The other files after the page
  are counted apart as `hold some of the words`.
- In a word search, the note about files with no labels gives the number of listed files with no definition or section name.
- `definitions.sites` holds counted definition lines of all matched files: the listed files in rank order, then the
  others by path. The two definition caps bound it. `count == sites.len() + sites_not_listed` holds in each view.
- `definitions.macro_blocks_not_read` is present only for a bare identifier (`ScanOutput.counted_unread_blocks`), and
  `definitions.sites[].macro` names the block macro of a site. In the labelled text view, stderr names these macros
  (`definitions from macro blocks: cfg_rt!`), at most `MAX_MACROS_SHOWN` = 10 and the count of the rest.
  `MacroLookup::from_parse` cuts a macro name above `MAX_NAME_BYTES` (`clip_name`, shared with long headings).
- `UnreadMacroBlocks::count` counts, for a bare identifier, the unread macro blocks that hold the whole name. With no
  definition, the count is on the miss line (`def: none found; …`); with one, it is a note on stderr. The rivals parser of
  the scoreboard reads both miss lines.
- With `--def` and no `--tokens`, `definition_answer` checks the whole scan, not the displayed page. It needs exactly one `def`,
  no parse budget hit, no unlabelled matched files, and a stored body for the site. If a check fails, the usual view
  and exit code stay the same. One extra stderr note starts `skim search: --def prints no definition text:`.
  Its reason gives the applicable counts or the absent body. A zero-hit query still prints its usual no-match note.
- Text puts the body after `def PATH:FIRST-LAST:`. A cut uses `elision_marker_with_remedy` on stdout with the shown
  and total line counts and `use skim FILE --symbol NAME`. The header does not count toward the body cap.
  If any printed lines needed escapes, a stderr note counts them and says `use --json for exact text`.
- JSON adds `text` only to the selected site in `definitions.sites`. It keeps the original line ends, including CRLF.
  If the body is cut, `text_lines_hidden` gives the exact omitted line count. Without `--def`, output stays byte-identical.
- With `--tokens N`, `budget::render` first joins the full answer. If it has at most N bytes, it prints and no tokenizer
  starts. If cl100k is not ready, N is a byte limit, a body prints only as part of the full answer, and a stderr note says so.
- `fill` tries at most `MAX_COUNTED_BODIES` = 20 stored bodies. First it tries all equal best names in base order. If none fits, it tries the
  next name score. Then it tries all equal best comment answers in base order. A body that does not fit is left out and the next one is tried.
  Then it adds names of left-out bodies (at most `MAX_OMISSION_NAMES` = 20), then a prefix of the usual groups, if there is space.
  Details of a left-out comment body can stay on stderr if they would use the space of a name body.
  A list of words with a printed body gets no usual group, only `N matching lines not shown`. N is `total_lines()` minus the
  distinct (path, line) pairs of `DefinitionSite.match_lines` in the printed bodies. The scan fills that field only for a word query and a stored body.
- The final joined text is counted again. If it is above N, `fill` drops the last group or body, at most
  `MAX_DROP_RETRIES` = 3 times. If nothing fits, `fill_or_full` prints the marker and `total:`, or the full answer if it is not larger.
  Both can exceed a small N.
- `Frame::marker` never adds left-out bodies to match lines: the `def` line of such a body can be in the usual view. The unit is `results` or
  `match lines` for cut lines, else `bodies`, else `output groups`. `Omissions::remedy` names a larger N only if the usual view or the budget cut something.
- A cut labelled answer ends with `not all listed or counted (N summary lines cut)`. Only an uncut one may say `all listed or counted`.
- `Omissions` gives each left-out body one `Reason`. `Inside` (a body in a printed body) is not a loss, so the marker does not count it.
  `N weaker` and `N unparsed files` are separate from the total. One body with nothing left out has no `bodies:` line.
- The notice on stderr is unconditional and comes before stdout. It names up to three left-out bodies with path, line range and name,
  and gives the exact count of the rest. N limits stdout only.
- Call assignments show only when the total definition count is at least two. Normal and `-C` call lines add `(def N)`.
  The compact layout separates assigned and other line numbers. An assigned JSON occurrence alone gets `def_line`; its role stays `call`.
  With no assignment, the clash note stays unchanged. Otherwise it adds `; call lines assigned to the one definition in their file: A; call lines not split by definition: U`.
  These are exact call-line counts, not counts of individual calls.
- `best_word_lines` puts the best name line first if it matches. The limit stays two matched lines. A comment or heading pointer does not replace a line.
  `word_definition_is_shown` tests the full name at its byte column. If the name is not visible or `doc_words` is not empty,
  text prints `def PATH:FIRST-LAST: NAME` under the file header, with `quote_path` and `escape_text`.
  For a Markdown pointer or holder, `heading_label` also escapes `doc:`, an initial `def` word and Unicode line separators. It keeps
  balanced brackets. It escapes all brackets if the printed name is not balanced or holds `[doc limited]`. JSON keeps the stored name.
  `append_doc_words` adds `, doc: WORD, WORD` when needed. A pointer does not count as a match or change any totals.
  The added and extra places get a pointer under the same test (`pointer_adds`).
- `file_json` gives a best site as `definition` (`name`, `line`, `first_line`, `end_line`). It adds `doc_words` only when not empty.
  A heading uses the same fields, with no heading flag, no `doc_words` and no body.
  Optional `name_match` gives the best name site if it differs or has no literal hit. In the second case, `text` holds the clipped source line, not a new occurrence.
  Budgeted body headers add `doc: WORD, WORD` after `def PATH:FIRST-LAST:`. `budget::identity` adds the same reason to the body lists.
  `added_definition` and `extra_definition` have the fields of `definition`. Each is set when the file has that place, also
  with no text pointer.
- For Markdown hits, `holder_prefix` puts `[HEADING]` before the text except on the rows of the heading itself. An empty
  heading gives no prefix. JSON keeps `holder` and `holder_range` on the heading line too.
- `markdown_sections_notice` counts the files whose sections are not shown and that have a printed line in the present view
  (`PrintedMarkdown`). Text puts the note on stderr before stdout and outside the token budget. JSON puts it in `notices`.
- Word-view `called_definitions` rows hold `name`, `path`, `line`, `first_line`, `end_line` and `caller: {path, line}`.
  Paths can also have `path_lossy`. Text and JSON show the same set once each. A definition in a listed file of the exact
  group of today (any listed file under the legacy rule) needs no pointer. In another listed file, only a definition that
  the page shows needs none (`page_shows`, which counts the added and extra places).
  No row joins `files[]`, and `occurrences` do not change. Names use `escape_text`, text paths use `quote_path`, and JSON paths use `insert_path`.
- The display cap cuts the end, so `called_definitions` sorts the links: those of the exact group of today, then other
  calls of a file with a place of today, then calls of files with no such place or that only the reserve parsed. In each
  of the last two groups, a definition that only the reserve parsed comes after the others. Thus a new link is cut before
  a link that the files of today give.
- Bounds print notes with the remedy: `CAP_REMEDY` ("use -c or -l for every file, or narrow the pattern") and
  `CONTEXT_REMEDY` ("use a smaller -C, or narrow the pattern").
- `--limit` and `--offset` page the files in rank order; `has_more` states whether more files follow.
- `scan::clip_line` removes a final CR and clips at a UTF-8 character boundary. It returns the count of bytes cut.
  Pass the result to `output::shown_text`. It escapes the text, trims leading blanks only when asked and appends the byte-cut marker.
  Search preserves context indent. Graph uses the same helpers for its usage lines (see cmd-search KB-INV-7).
  If a printed text group has a cut source line, stderr gives one `cut lines: skim FILE --mode full` notice before stdout.
  The token budget checks the first cut group against the prefix it prints. JSON does not get the notice.

## Root Discovery (`gitdir.rs`)

`walk_up(canonical, rules)` walks up at most `MAX_ANCESTORS` = 256 folders for the nearest `.git` entry and gives a
`Walk`: `Found`, `NotFound` or `NotOwned`. `RootRules` stops the walk: it never steps into a `GIT_CEILING_DIRECTORIES`
entry (absolute paths, at most `MAX_CEILING_ENTRIES` = 64, canonical forms added), never reaches the home folder from
below and never reaches `/` from below. When the variable holds more than 64 absolute entries
(`RootRules::ceilings_dropped` counts the entries past the bound), the walk does not go up at all. The start folder is
never excluded and its `.git` entry is not checked for an owner. An ancestor `.git` entry is adopted only when
`RootRules::owns` accepts it (`owned_by_current_user`, the ownership rule of git: the entry belongs to the current
user, or to `SUDO_UID`); a `.git` entry that another user owns ends the walk with `NotOwned`. A test puts a stand-in
in `owns`. With no match the start folder is the root.

`gitdir::resolve_scan_root` returns `ScanRoot { path, notice }` for search and graph. Keep `walk_notice` private to this owner.
`RootWords` supplies five phrases: `refusal`, `implicit_lead`, `not_owned`, `ceiling_reads` and `skipped`.
It also supplies `show_path`: search uses the debug form of a path, and graph uses `quote_path`.
Search prints the notice with a `skim search: ` prefix. The notice names an implicit repository root, a ceiling overflow or a foreign owner.
The ceiling notice gives exact counts of entries read and dropped. A root that holds its own `.git` entry has no notice.
For graph errors, use `UsageError::message()` with the graph prefix. The `Display` form uses the search prefix.

`find_repository(root, rules)` gives the lookup of `universe.rs`: `Within` (the `Repository` top and the root prefix),
`Outside` (no repository, or the walk stopped) or `Unresolved` (a `.git` entry that cannot be examined, an enclosing
git directory that cannot be read, no readable `HEAD` file). The search callers canonicalize `root` before this call.
Sibling commands use `lookup_repository` to resolve the path before the walk. For `skim search`, `Unresolved` is
exit 2 and never a walk-only answer.
`resolve_git_dir`, `resolve_repo_toplevel` and `resolve_common_dir` serve `hooks.rs` (linked worktrees, submodules and
plain repositories resolve the way git does). `resolve_repo_toplevel` is the soft form of `find_repository`: it gives
`None` for every state except `Within`.

## Old Data Cleanup

- **`hooks.rs`**: `find_search_hooks` and `remove_search_hooks` handle the block between `# skim-search-start` and
  `# skim-search-end` in `post-commit`, `post-merge` and `post-checkout` (`HOOK_NAMES`). Removal deletes the lines from
  the start marker to the end marker and no other byte. A marker counts only as a whole line. A hook that is a link, is
  not UTF-8 or is larger than `MAX_HOOK_BYTES` (1 MiB) is not skim's and stays (`read_hook` reads through
  `safe_fs::read_regular_bounded`). The rewrite goes through `safe_fs::write_atomic`: it keeps the file permissions and
  flushes the new file (`sync_all`) before the rename. The three hooks are independent: a hook that cannot be
  inspected, read or rewritten is a `HookFailure` (path, step, error kind) and the other hooks are still handled.
  `remove_search_hooks` lists the failures in `HooksOutcome::failures` (it returns `Err` only for the subdirectory
  refusal). `find_search_hooks` gives a `HooksFinding` (`block_found` and `unreadable`): an unreadable hook is
  unknown, never clean. Tests replace the reader (`ReadHook`) because a test may run as root.
  Callers: `cmd/init/install.rs` (`skim init` and `skim init --uninstall`, with a dry run; one note for each failed
  hook). `skim doctor` prints advisory lines through `cmd::init::old_search_hooks_finding` (the block line, and one
  line for each unreadable hook) and never changes its exit code for them. The block line names `skim init` first
  and says that it needs an installed agent: with none, `run_install_auto_detect` returns before the cleanup in
  `run_install_single`. `skim init --uninstall` is named only as the way to remove skim completely.
- **`legacy_cache.rs`**: `LEGACY_ARTIFACTS` names the 15 files skim 2.x wrote in `<cache>/search/<id>/` (`<id>` is 16
  lowercase hex digits). That includes the `-wal`, `-shm` and `-journal` files of `temporal.db`. The temp files of the
  old atomic writer (`.tmp` and 6 ASCII letters or digits, `is_temp_artifact_name`) go too. `clear_legacy_index_data`
  removes only those names, only as regular files in a folder with a valid `<id>`, then each empty project folder, then
  `<cache>/search` when empty. No step follows a link. It enters `<cache>/search` and a project folder only when
  `owned_by_current_user` (the ownership rule of git) accepts it, because `SKIM_CACHE_DIR` can name a shared folder; a
  folder it does not own is counted in `foreign` and left alone.
- **Bounds of one pass** (`Skipped`, exact counts): `MAX_SEARCH_ENTRIES` = 65536 entries listed in `<cache>/search`,
  `MAX_PROJECT_FOLDERS` = 4096 project folders worked on, `MAX_FOLDER_ENTRIES` = 1024 entries read in one project
  folder. A kept entry spends only the listing bound. The note to run `skim --clear-cache` again is printed only when
  the pass freed a place inside a bound (`LegacyCleanup.freed`: a project folder removed, or a file removed from a
  folder the bound cut short); otherwise the note names the folder for a check by hand.
- **Callers of `legacy_cache.rs`**: `cmd/mod.rs` (`skim --clear-cache`, text from `cleanup_lines`) and
  `cmd/doctor/mod.rs` (`legacy_index_report`, an advisory line with the size). The report gives `LegacyFinding::Found`
  (with `foreign` and `skipped`; the counts read "at least" when a bound fired) or `LegacyFinding::Unreadable` when
  `<cache>/search` cannot be inspected or listed. The doctor line offers `skim --clear-cache` only when it found old
  files; otherwise it names the folder for a check by hand. Neither changes the exit code.

## Gotchas

- `cargo test -p rskim` spawns nested cargo runs; scope with `--bins` or `--test cli_search`.
- The help text pins its policy wording in `args_tests.rs`. Change both together.
- `token_parts.rs` adds the counts of the parts of a text. The sum is exact only because `parts` cuts at a newline with no
  blank line after it. A different cut rule gives wrong counts with no error. `the_sum_of_every_part_equals_the_count_of_the_whole_text`
  guards it. `fits_whole` also counts each answer that prints as one text.
- A text of more than 128 × N bytes (`CL100K_MAX_TOKEN_BYTES`) is never counted: `lower_bound` rules it out.
- `REMOVED_FLAGS` and the legacy artifact list are data that tests pin (`cli_search_legacy.rs`, `legacy_cache_tests.rs`).
  Removing a row is a behaviour change.
- The gate for this module is the search scoreboard. A change to a view, a role rule, a bound, the universe or an exit
  code needs the scoreboard to stay green (see `search-scoreboard`).
- Known limit: with `-i`, `-S` or `-w` and fewer than three files with all words, the line
  `N more files hold the words` also counts files with only some words.
- Known limit: C and C++ functions get no extra place, because the core declaration scan misses them.
- Known limit: `-g` and `-t` can change the new order, because the rarity of a word uses the number of searched files.
- `SEARCH_PATHS` includes `cmd/safe_fs.rs`, `cmd/graph/` and `cmd/registry.rs`. An init change to `safe_fs.rs` also runs the gate.
  If search or graph adds a shared `crate::` import, check both filter copies (see search-scoreboard KB-INV-6).
- **cmd-search KB-AP-6:** The walk error still contributes to `left_out` if the diagnostic cannot reach stderr.
  The real-binary test `a_closed_stderr_pipe_does_not_abort_the_debug_walk` compares the JSON result with the open-stderr result.
- `hooks.rs` and `legacy_cache.rs` keep the old marker text and artifact names on purpose: removal must recognise what
  skim 2.x wrote.

## Key Files

- `crates/rskim/src/cmd/search/mod.rs`: dispatch and `emit`.
- `crates/rskim/src/cmd/search/gitdir.rs`: `resolve_scan_root`, root notices and repository lookup.
- `crates/rskim/src/cmd/search/budget.rs`, `token_parts.rs`: the `--tokens` fill and its counter.
- `crates/rskim/src/cmd/search/args.rs`: flags, `--def` and `--tokens` refusals, `REMOVED_FLAGS`, `SEARCH_HELP_TEXT`.
- `crates/rskim/src/cmd/search/suggest.rs`: the corrected command of a usage error.
- `crates/rskim/src/cmd/search/universe.rs`: the file set, `Containment`, `LeftOut`, policy A.
- `crates/rskim/src/cmd/safe_fs.rs`: the contained read and the atomic write, shared with init guidance.
- `crates/rskim/src/cmd/init/helpers.rs`: the `skim init` guidance text on when to use `skim search` or `rg` (the search
  section). It is not search code.
- `crates/rskim/src/cmd/search/scan.rs`: phase A and phase B, `Limits`, both bounded views of `DefBody`, and the `BudgetDefinitions` store.
- `crates/rskim/src/cmd/search/roles.rs`, `classifier.rs`: roles and fields.
- `crates/rskim/src/cmd/search/rank.rs`, `render.rs`: order and output, with the `definition_answer` gate in `render.rs`.
- `crates/rskim/src/cmd/search/hooks.rs`, `legacy_cache.rs`: old data removal.
- `crates/rskim/tests/cli_search.rs`, `cli_search_security.rs`, `cli_search_legacy.rs`: the real-binary tests.

## Related

- [Code graph](../cmd-graph/KNOWLEDGE.md): the consumer of the root, universe, line-text and call-site rules.
- Feature knowledge `search-scoreboard`: the gate that judges this module, and its independent oracles.
- Feature knowledge `symbol-read`: the declaration rule that the `def` role reuses.
- Feature knowledge `hook-binary-pinning`: the init guidance writes that share `safe_fs`.
