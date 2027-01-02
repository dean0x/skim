---
feature: symbol-read
name: Symbol read (skim FILE --symbol NAME) and the rskim-core declaration rule
description: "Use when you change --symbol, Markdown sections, declaration rules, Rust macro blocks, parser helpers or the symbol cache. Keywords: markdown_sections, Declaration, DeclScan, parse_macro_items, parse_bounded, new_for_extension."
category: domain-knowledge
directories: [crates/rskim-core/src/, crates/rskim/src/]
created: 2026-11-12
updated: 2026-12-29
---

# Symbol read and the declaration rule

## Rules

- **KB-INV-1** The cache key of a symbol read holds `symbol:<byte length>:<name>|` between the schema version and the path. With `--language`, `language:<canonical language>|` follows the symbol name segment. Whole-file reads and symbol reads without `--language` keep their keys. A default whole-file read adds `|char_budget:<limit>`; a typed mode and `--symbol` have no character budget. A schema change gives every read a new key. Schema 4 invalidated older entries because token cuts with line numbers keep their cut and marker. Schema 5 invalidates schema 4 entries because the transform modes parse a `.tsx` file with the TSX grammar. Schema 6 invalidates schema 5 entries because skim prints Markdown unchanged when its nesting estimate reaches the limit. Schema 7 skips schema 6 entries because tree-sitter-md 0.5.4 can change Markdown output.
- **KB-INV-2** A successful symbol read prints its stderr notice on every run, warm or cold, because the reader sees part of the file. The notice is stored in the cache entry, and the read records no analytics row.
- **KB-INV-3** A function variable inside a block is a declaration in TypeScript, TSX and JavaScript. It must have one name and a direct function value. Other local variables stay out, as do Go locals. Top-level variable declarations follow the existing language rules.
- **KB-INV-4** The search engine reuses `Declaration.name_bytes`, `DeclScan.truncated` and `Parser::new_for_extension`. Its code holder index agrees with `enclosing_declaration`. Keep these signatures and their meaning. Search parses with `parse_macro_items` and has no time bound.
- **KB-INV-5** Keep Markdown sections out of `declarations`. Share the heading walk with the Markdown transform views, not the section ranges.
- **KB-AP-1** Never treat a name that is missing from `DeclScan.decls` as absent from the file when `DeclScan.truncated` is true. The walk may not have reached it.
- **KB-AP-2** Do not expect a declaration for a C or C++ function. Its name sits under the `declarator` field, the generic rule needs a `name` field, so the scan finds nothing.

## Overview

`skim FILE --symbol NAME` prints the raw source lines of a named declaration or Markdown section. The work has two halves.

- `rskim-core` owns the declaration rule (`decl.rs`), the Markdown section rule (`markdown_section.rs`) and the Rust macro block parse (`macro_items.rs`). The first two read a tree and its source. None reads the file. `Parser` in `types.rs` gives two helpers for declaration reads: `new_for_extension` and `parse_bounded` (only tests call `parse_bounded`).
- `rskim` owns the reader. `symbol.rs` holds the pure parts (select, render, notice, errors). `process.rs` holds the pipeline (read, parse, scan, cache). `main.rs` holds the argument checks. `cache.rs` holds the cache identity.

No mode transform runs. The output is the lines `git show` would show for that range. The read uses `Mode::Full` only as a cache-key value.

## The declaration rule (`decl.rs`)

### API

- `declarations(&Tree, &str, Language) -> DeclScan`. It returns declarations in source order. An outer declaration comes before the declarations nested in it. A declaration whose name range lies outside `source` is dropped. A wrong source gives fewer results, not a wrong name.
- `Declaration` fields: `name`, `kind` (the tree-sitter node kind), `name_bytes` (range of the name), `first_row`, `last_row` (0-based; a node that ends at column 0 of the next row does not count that row), `container` (name of the holding impl type, trait, module, struct, enum, class or interface; `None` at the top level and in a function body), `byte_range` (range of the whole declaration), `scope` (the nearest enclosing block's byte range for a block-scoped function declaration or function variable in TypeScript, TSX or JavaScript; `None` otherwise).
- A direct function declaration or signature in TypeScript `declare global`, with or without `export`, has `scope: None`. It is not a top-level seed.
- `DeclScan { decls, truncated }`. `truncated` is true when the depth cap or the node cap cut the walk. The walk uses `AstWalkConfig::default()` (`DEFAULT_MAX_DEPTH`, `DEFAULT_MAX_NODES`). It walks one node past the node cap, so a tree of exactly the cap size is complete. Tests `declarations_above_the_node_cap_are_truncated`, `declarations_below_the_depth_cap_are_not_truncated` and the matching pair pin the edges.
- `enclosing_declaration(&[Declaration], byte) -> Option<&Declaration>`. It returns the innermost function or container that holds the byte. `decls` must be in `declarations` order, because the function uses `partition_point` on `byte_range.start`. `byte_range` is half-open. The function uses `Declaration::holds_bytes()`. It skips leaf kinds and function variables inside blocks. The named function or container around them can hold the byte.

### Kinds by language

| Language | Declaring kinds | Container / scope |
|---|---|---|
| Rust | `function_item`, `function_signature_item`, `struct_item`, `enum_item`, `union_item`, `trait_item`, `type_item`, `const_item`, `static_item`, `mod_item`, `macro_definition`, `enum_variant`, `field_declaration` | Containers: `impl_item` (the container name is the impl type, with references, generics and path prefixes peeled), trait, mod, struct, enum, union, enum variant. Scope: `block`. |
| TypeScript, TSX, JavaScript | `function_declaration`, `generator_function_declaration`, `function_signature`, `class_declaration`, `abstract_class_declaration`, `interface_declaration`, `type_alias_declaration`, `enum_declaration`, `method_definition`, `variable_declarator` | Containers: class, abstract class, interface, enum. Scope: `statement_block`. |
| Python | `function_definition`, `class_definition` | Container: class. Scope: function. |
| Go | `function_declaration`, `method_declaration`, `type_spec`, `const_spec`, `var_spec` | No container node. A method takes its receiver type as its container. Scope: `block`. |
| Every other tree-sitter language | A node of structural priority 4 or 5 (functions, type definitions) or 2 (containers) that has a `name` field | Containers: priority 2 or 5. Scope: priority 4. |

### The local-variable rule

The scan finds the nearest ancestor that is a container or a scope. A container gives `Placement::Member(name)`. A scope gives `Placement::Nested(block)`, except for a direct function in TypeScript `declare global`, which gives `Placement::Member(None)`. The scan drops a nested `variable_declarator`, `var_spec` or `const_spec` unless it is a function variable inside a block. Other nested declarations stay, with `container: None`.

`is_function_variable` tests the direct `value` for `arrow_function`, `function_expression` or `generator_function` in the TypeScript and JavaScript declaration rule. The test does not unwrap parentheses, `as`, `satisfies`, `!`, angle-bracket type assertions or call results. A later assignment does not set the declaration's value. A destructured name does not qualify. Top-level variable rules and Go's rule stay the same.

## Markdown sections (`markdown_section.rs`)

- `rskim_core::markdown_sections` returns a `DeclScan` for symbol reads and search. Search uses it for hit holders and the best heading in the word view, not for definition bodies. `declarations` returns no Markdown declarations. The CLI fixture for `heatmap --map` still gives no Markdown symbols.
- `collect_markdown_headings` walks the block tree for sections and for `extract_markdown_headers_with_spans` in `transform/structure.rs`. Sections use levels 1–6. The transform applies its own level range before the heading cap. The structure and signatures snapshots stay unchanged.
- For an ATX heading, use its text without the opening `#` marks or a closing `#` run after a space or tab. The name has no CR characters. For a setext heading, use the first text line above the underline. Skim trims the name and the query, then matches case exactly. `container` is `None`, so a heading has no qualified name.
- A section starts at the heading line. It ends just before the next heading of the same or a higher level, or at EOF. The section keeps subsections, trailing blank lines, prefixes, and original line ends such as CRLF.
- Headings in block quotes and list items count. Inside a fence or front matter, a `#` line does not count as a heading. `section_list_includes_setext_quote_and_list_but_not_fence_or_front_matter` pins these parse facts.
- If the shared walk stops, `markdown_sections` keeps the sections it found and sets `truncated`. The transform instead returns the stop error. The symbol notice or not-found error discloses the stop. It names the heading cap when the walk returns `MAX_MARKDOWN_HEADERS` headings.

## `Parser` helpers (`types.rs`)

Both `parse` and `parse_bounded` check the grammar limits before they parse. Each returns `SkimError::ComplexityLimit` if the Markdown nesting estimate reaches the limit.

### `Parser::new_for_extension(language, ext)`

For `Language::TypeScript` and the extension `tsx` (any case) it loads the TSX grammar. Every other pair behaves like `Parser::new`. The plain TypeScript grammar reads JSX as a type assertion and loses every declaration after it. `Language::from_extension` does not change: there is no TSX language. `grammar_extension(path)` is the one helper that reads the grammar extension off a path. `Parser::new_for_path` (the symbol read) and `transform_with_line_map_for_path` (the transform modes) both call it, so `--language typescript` on a `.tsx` file also gets TSX.

### `Parser::parse_bounded(source, limit) -> Result<Option<Tree>>`

- The clock starts after the input limit check. The progress callback returns `true` when the elapsed time reaches `limit`.
- A stop gives `Ok(None)`. The caller has no tree and must treat the file as unlabelled.
- A stop calls `reset()` on the parser. Without it, the next parse would resume at the stop point, whatever source it gets. Test `parser_after_a_stopped_parse_gives_the_tree_a_new_parser_gives` pins this.
- If the check passes but the parser returns no tree and the callback does not stop it, the result is `SkimError::ParseError`.
- The callback runs only about once per 100 parse steps. A source short enough to finish before the first call always parses, even with `Duration::ZERO`. A test that wants a stop needs a large source (`many_rust_functions(5000)` in `tests/decl.rs`).
- No production code calls it. The symbol read (`process_symbol_file`) and `skim search` (`roles.rs`) use `parse_macro_items`, which has no time bound. Only tests call `parse_bounded`.

## Rust macro blocks (`macro_items.rs`)

`parse_macro_items(&mut Parser, &str)` exposes the plain items of a brace macro call in item position (file level or a `declaration_list`), such as `cfg_rt! { }`. It does not expand macros. For a language other than Rust, it is a plain parse.

- **Two trees.** The first tree is the plain parse. The second tree is the parse of a temporary copy, where the path, the `!` and the outer braces of each accepted block are spaces. The copy has the length and line ends of the source, so each byte and row of the second tree refers to the source. Use the returned `tree` with the original source. The copy does not leave the helper.
- **Accepted block.** The body parses with no error and holds at least one plain item, and nothing else but attributes, comments and macro calls. `bitflags!`, `lazy_static!`, `proptest!` and `cfg_if!` stay unread.
- **Bounds.** The file is at most `MAX_FILE_BYTES` = 1 MiB. `MAX_LEVELS` = 2 levels of blocks are read; a deeper block goes to `not_read`. The body slices and the copy (`extra_bytes`) use at most 3 times the file length. If the reuse of the first tree gives an error, the copy is parsed a second time, and `extra_bytes` does not count it.
- **Stop after an error (`Parser::parse_clean`).** The byte bound does not limit time: a parse with an error can cost the square of the body length. So a body parse stops soon after an error, with no clock, and the block is unread. A body with no error is never stopped. The parse pauses after each `PLAIN_CHECKS` = 32 progress checks, goes on for `WATCHED_CHECKS` = 1 check with the parser log set, and stops if it sees the log line `resume version`. It never starts again, and the log is off for most of it, because the log costs much CPU. `ParseState::has_error` alone is not enough: it can stay false for a whole long parse. A tree-sitter upgrade can change that line; the unit tests in `macro_items.rs` then fail. The copy parse does not stop early.
- **Fallback.** The first tree stays when the file is above 1 MiB, the byte bound is reached, a walk is cut, the copy fails its length or line end check, or the second tree has an ERROR or MISSING node that the first does not have. The nodes are compared by kind and byte range, not by one flag for the file.
- `calls` lists the replaced calls, and `not_read` lists the ranges of the unread calls, both in source order.
- `may_hold_blocks` is a text test that skips the walk. Its `false` must be certain.
- `--symbol` and the search and graph labels (`parse_for_labels`) use this parse. The mode transforms, `heatmap` and `skim graph cycles` use the plain parse.

## The reader

### Order of checks (`main.rs`, then `process.rs`)

1. clap parse. `mode_given` is true only when `--mode` was typed, because the default mode `structure` would look like a conflict on every symbol read.
2. `validate_args`, then `--clear-cache` returns.
3. No FILE: bail with `FILE argument is required`. This is exit 1 (see Gotchas).
4. `validate_symbol_args` (all `SymbolError::Usage`, exit 2): empty name; not exactly one file, or the file is `-`; `--mode` typed and not `full`; `--tokens` given.
5. One argument goes to `process_single_arg`. `SKIM_PASSTHROUGH=1` is checked first and prints raw bytes, so `--symbol` is ignored.
6. `run_symbol_read`: a directory, or a glob that is not an existing file, is `Usage` (exit 2). An existing file with glob characters in its name (`pages/[id].tsx`) is read as a file.
7. `process_symbol_file` calls `require_supported` before the cache read if the flag or path gives the language. On a miss, it calls `read_and_validate` and checks the shebang if it still needs a language. No language gives `Unsupported` (exit 3). It checks support and calls `parse_macro_items` with `Parser::new_for_path(..)`. The helper only modifies the tree for Rust. The reader calls `markdown_sections` for Markdown and `declarations` for code. It passes the original source to both. Then `select` runs. An empty selection gives `not_found` (exit 1). Then the reader calls `render_markdown` or `render`, applies `bound_and_number`, counts tokens if `--show-stats` is set, and writes the cache.
8. `main` prints a `SymbolError` as `skim: <message>`, with no `Error:` prefix, and exits with `exit_code()`. Any other error takes the generic path (`Error: ...`; a `ParseError` gives exit 2, `UnsupportedLanguage` gives exit 3, the rest exit 1).

### `SymbolError` and exit codes

| Variant | Exit | Cause |
|---|---|---|
| `Usage` | 2 | The command line cannot mean a symbol read. |
| `Unsupported` | 3 | JSON, YAML, TOML, no detected language, or the Markdown nesting limit. |
| `NotFound` | 1 | The scan found no declaration or heading with that name. |

For an unknown language, the error suggests `--language`. For the Markdown nesting limit, `process_symbol_file` maps only the complexity error tagged `MARKDOWN_NESTING_WHAT` to `Unsupported`. It prints no file text. The message names the limit and gives the remedy: `omit --symbol, or use --max-lines`.

If a regular file is too large or is not UTF-8, the read gives the full-output hint. Passthrough gives the whole file, not the symbol.

`SymbolRead` is not a `ProcessResult`. `ProcessResult` feeds the analytics row, and that row would count the selection as a token saving. `run_symbol_read` records no row.

### Selection and rendering (`symbol.rs`)

- `select`: an exact name match wins first, so a declaration whose whole name holds a dot (`sales.orders`) still matches. If no exact match exists, the query splits at the last `::`, or else the last `.`, into container and name. The match is every declaration with that name and that container. There is one qualifier level only: `a::b::c` matches nothing. Matching is exact and case-sensitive.
- One match prints its lines only. Two or more print one block each, in source order, with a `==> path:A-B name (k of n) <==` header and an empty line between blocks. A source line is printed once: `render` keeps a `next_unseen` cursor (the test `notice_for` uses), and a block prints `lines[first.max(next_unseen)..=last]`. When an earlier block printed some or all of the range, the header ends with `, lines shown above` (all of it) or `, lines A-B shown above` (the head of it). This bounds stdout to the file size plus one header per match, for nested same-name declarations and for a minified one-line file. The `-n` line map holds `0` for a header or separator line. Lines keep their terminators, so CRLF stays CRLF.
- `not_found` lists at most `MAX_NEAREST_NAMES` unique names. Names that contain the query (case ignored) come first, then the other names in source order. An ellipsis marks a cut. The list quotes each name with `{:?}`. For Markdown the error says `heading` and `headings`, not `declaration` and `declarations`.
- On a miss, the Rust reader counts unread macro blocks that contain the whole name, once per block (`unread_macro_blocks_with_name`). It checks the name without its qualifier because the block has no declaration data. It adds the count to the error only when the count is not zero. A successful read has no macro block notice. Above 1 MiB, the first tree still finds declarations outside macro blocks.
- Markdown block headers and the not-found name list use `quoted_heading_name`. It caps the label at `MAX_HEADING_NAME_CHARS` = 120 source characters, with the ellipsis inside that limit, then quotes and escapes it. The block header prints the path as given. The source lines are unchanged.
- `--max-lines` and `--last-lines` apply to the selected text. An elision marker counts toward the bound: `--max-lines N` means at most N lines in total, marker included, with N=1 as the one carve-out. Header lines count as lines. `-n` numbers come from the source: `compose_line_maps` maps the bounded text back to the selected text, and then to the source. Test `symbol_read_max_lines_bounds_the_slice_with_its_marker_included` pins it.

### Cache identity (`cache.rs`)

`CacheKeyParams` has a `symbol: Option<SymbolKey>` field. `SymbolKey` holds the name and optional explicit language. The same record serves `read_cache`, `write_cache` and `cache_key`, so a component is in the key on both paths or on neither. The hash input is `cache_schema_v{N}|{symbol_part}{canonical path}|{source_sha256}|{mode}|...`. `source_sha256` comes from the same source bytes that Skim uses for the symbol selection. `symbol_part` is empty for a whole-file read. `TruncationOptions.char_budget` adds a tagged suffix only when present, so default and typed-mode reads have separate entries. A budgeted entry must carry `NotFired` or a valid `Fired` state. Whole-file notices use typed bound state. Symbol notices use `CacheEntry.notice`.

Why the name goes first and has a length prefix: the name is free text. If it came last, a file whose own name spells the trailing numeric fields could make a whole-file input read exactly like a symbol input, and the two reads would share an entry (silent wrong stdout). With the name first, a whole-file input has an absolute path after the version, and that never begins with `symbol:`. Inside the symbol family the length prefix fixes where the name ends. Tests: `test_cache_key_symbol_cannot_collide_with_a_file_name_that_spells_it`, `test_cache_key_without_symbol_has_no_prefix`, `test_cache_key_separates_symbol_reads`.

`CacheEntry.notice: Option<String>` stores the stderr notice. It uses `serde(default, skip_serializing_if)`, so old entries load with `None`. `cached_symbol_read` does not serve a hit without a notice. A symbol read writes its entry with `view_differs: true` and no mode or tier. Only a read that succeeded writes an entry: a failed read writes nothing. A cache write failure is not fatal. If `--show-stats` is on and a hit lacks token counts, Skim counts tokens from the source bytes it already read and the cached view.

Markdown sections use the same cache schema. Earlier Markdown refusals wrote no entry. Schema 19 skips schema 18 entries because a Rust symbol read can now find declarations inside macro blocks.

## Anti-Patterns

### KB-AP-1, a partial scan read as a complete one

For code, `declarations` sets `truncated` when the node or depth cap stops its walk. Declarations before the cap stay in `decls`; those after it are absent. The reader uses the flag in two places. A successful read adds "more declarations with this name may exist" to the notice (`notice_for`). A failed read skips the name list and says "syntax-node or depth cap" (`not_found`). `DeclScan` has no field for the kind of cap, so the message names both. Do not add one: PR 3 relies on `truncated` keeping its signature and meaning. Any new consumer (PR 3) must carry the flag the same way and must not print a partial set as if it were the file.

### KB-AP-2, expecting a name from the C family

The generic rule needs `child_by_field_name("name")`. In C and C++ the function name sits under `declarator`. The scan returns nothing for those nodes, and a symbol read exits 1 with "(none)" or only the names it can find. `a_language_whose_declarations_have_no_name_field_gives_an_empty_scan` pins the empty scan. A fix needs a per-language name rule in `decl.rs`. It must also keep `name_bytes` as the range of the name, because PR 3 depends on it.

## Gotchas

- **KB-INV-1**: `--language` separates cache entries for symbol reads of the same file. The key also includes the SHA-256 of the source bytes, the line-number flag, and the truncation options. Test cache key changes at the CLI: a wrong key serves another read's stdout without an error.
- **KB-INV-2**: the notice is loss-bearing, so it is unconditional and is not behind the debug gate. A lossless notice would be debug-gated, but this one never is. Do not move it behind `debug_log!`. Tests drive the real binary through `common::skim_sandboxed`, which gives each child its own parser cache and turns analytics off. A test that passes warm and fails cold is a cache-state problem: isolate the cache.
- **KB-INV-3**: a block in an arrow function body can supply the scope for a nested function variable. The variable itself never holds a call. An enclosing named function or container can hold the call. Without such a holder, the call has no holder. A cache schema change invalidates old symbol results without a user step.
- Code walk stop: `not_found` and the match notice both name the "syntax-node or depth cap", because `DeclScan.truncated` is true for either cap. Test `no_match_in_a_file_deeper_than_the_depth_cap_does_not_blame_only_the_node_cap` pins the depth case.
- `--max-lines` and `--last-lines` notice: the notice is built before the bounds run, so it states the whole selected range (for example "lines 3-8 shown") even when the bound hid some of those lines. The marker in stdout gives the number of cut lines.
- `SKIM_PASSTHROUGH=1` ignores `--symbol` and prints the whole file.
- No-FILE stdin: `skim --symbol NAME < file` has no FILE, so the "FILE argument is required" check fires first and the exit is 1. Only an explicit `-` reaches `validate_symbol_args` and exits 2.
- A code read prints only the declaration node. It does not include attributes, doc comments or decorators above the node.
- A Markdown file with CR-only line ends reads as one line. The renderer splits source lines at LF, not bare CR.
- A parse failure on the main path (`Parser::parse`) is a generic `SkimError::ParseError`, not a `SymbolError`: it prints with `Error:` and exits 2.

## Key Files

- `crates/rskim-core/src/decl.rs`: the declaration rule (`declarations`, `enclosing_declaration`, `Declaration`, `DeclScan`).
- `crates/rskim-core/src/markdown_section.rs`: section names and ranges, the shared heading walk, and its parse tests.
- `crates/rskim-core/src/macro_items.rs` and `crates/rskim-core/tests/macro_items.rs`: the macro block parse and its bounds.
- `crates/rskim-core/src/transform/structure.rs`: the transform caller of the shared heading walk.
- `crates/rskim-core/src/types.rs`: `Parser::new_for_extension` and `Parser::parse_bounded`.
- `crates/rskim-core/src/parser/grammar_limits.rs`: `MARKDOWN_NESTING_WHAT` and the Markdown parser limit.
- `crates/rskim-core/src/lib.rs`: re-exports for declaration and Markdown section reads.
- `crates/rskim-core/tests/decl.rs`: per-language kinds, locals, caps, TSX, `parse_bounded`.
- `crates/rskim/src/symbol.rs`: `select`, `render`, `not_found`, `SymbolError`, `SymbolRead`.
- `crates/rskim/src/process.rs`: `process_symbol_file`, `cached_symbol_read`, `bound_and_number`, `write_symbol_result`.
- `crates/rskim/src/main.rs`: the `--symbol` flag, `validate_symbol_args`, `run_symbol_read`, the `SymbolError` exit path.
- `crates/rskim/src/cache.rs`: `CacheKeyParams.symbol`, `cache_key`, `CacheEntry.notice`.
- `crates/rskim/tests/cli_symbol.rs` and `cli_cache.rs`: the case table and the cache identity.
- `docs/usage.md`: the "Symbol Read" section for users.

## Related

- `.devflow/features/file-wrapper-fidelity/KNOWLEDGE.md`: elision markers, the unconditional loss-bearing notice class, byte fidelity.
- `.devflow/features/analytics/KNOWLEDGE.md`: why a symbol read records no row; `SKIM_CACHE_DIR` and test isolation.
- `.devflow/features/cmd-search/KNOWLEDGE.md`: the search layer that uses `declarations`, `enclosing_declaration` and `new_for_extension`.
- `crates/rskim-core/src/ast_walk.rs`: `AstWalkIter` and `AstWalkConfig`, the walk primitive that `declarations` uses, and the cap constants.
