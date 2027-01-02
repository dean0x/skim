# Usage Guide

## Command Syntax

```bash
skim [FILE|DIRECTORY] [OPTIONS]
```

## Command wrapping

Only the Claude Code hook changes commands.
Cursor, Copilot, Gemini, Crush and Codex run commands as typed.
In these agents, use an explicit `skim <tool>` command or opt in to PATH wrappers with `skim init --wrappers`.
If no hook runs, a wrapper can shorten output that a program reads through a pipe.
Use `SKIM_PASSTHROUGH=1` when the program needs the exact bytes.

For old hook entries, doctor, init and uninstall check the global scope and the current project.
If doctor finds an old entry, it exits with code 1 and shows the `skim init --agent` command to remove it.
Doctor does not change the hook files. With `--agent`, init and uninstall check only the named agent.
Run init or uninstall in each project that has old Copilot hook entries.
For Cursor and Copilot, `skim init --project` keeps the script for one day after it removes an old entry.
The old global scripts for these two agents stay until `skim init --uninstall`.

The hook leaves installs, fetches, commits, pushes and in-place edits as typed.
For example, it does not add `skim` to `git fetch`, `npm ci` or `prettier --write src/`.
It can still wrap `git status`, `eslint .` or `black --check src/`.

Your own ask and deny rules in Claude Code also hold for commands that skim changes.
When a rule matches the typed command, the hook leaves the command as typed.
If skim cannot read a settings file with rules, it also leaves the command as typed.
In that case, Claude Code asks you before each `curl`, `env` or `printenv` command. To end this, repair the settings file.
Rules from command line flags or a server are not visible to skim.

Use an explicit `skim <tool>` command to request its output view.
The before-run rule does not remove explicit commands or wrapper links.
In Claude Code auto mode, a supported command can get an output view after it runs as typed.

## Agent setup

`skim init` sets up each agent it finds without a question.
Use `--agent <name>` to select one agent. Use `--project` to set up the current project.
In the home folder, the project folder of most agents is their global folder. There, `skim init --project` stops with an error and changes nothing.
An agent without a hook, such as Copilot, works there if you name it: `skim init --project --agent copilot`.
There, `skim init --project --uninstall` removes only the project instructions and keeps the global hook.
Skim works in Codex through the guide in `AGENTS.md`. For Cursor, it writes a rule in `~/.cursor/rules`.
The Cursor desktop app may not read that folder. For the app, run `skim init --agent cursor --project` in your project.
For global folders and override variables, see [Agent guidance](hooks.md#agent-guidance).
Each agent gets one result line. It names changes, new files and copies of settings files.

Install does not add allow entries or PATH wrappers by default.
Use `--wrappers` to install wrappers. Use `--no-wrappers` to omit the hint.
To add allow entries, type `skim init --permissions` at a terminal.
Use `--permissions-tier` to select `seed` (default), `mirror`, or `blanket`.
Skim lists the entries before it writes them. Codex requires `--agent codex` and does not accept `blanket`.
Use `--no-permissions` to omit the hint. Project installs cannot add allow entries or wrappers.

Use `skim init --uninstall` to remove skim from the agents and remove the user PATH wrappers.
It lists the changes, including old setup files of an agent, and asks once before it changes files.
If a variable moves an agent folder, it also removes the skim guide and allow entries from the default folder.
Use `--yes` to skip the question. An empty answer cancels the uninstall.
If skim cannot remove an old part, it does the other steps and ends with exit code 1.
A note names the file. If a hook script does not match its record, use `--force` to remove it.
Use `--dry-run` with install or uninstall to see the changes without a write or a question.

## Arguments

### Input Types

- **Single file**: `skim file.ts` (auto-detects language from extension)
- **Directory**: `skim src/` (recursively processes all supported files). Each file starts with a `// path` header, also if the folder has only one file.
- **Glob pattern**: `skim 'src/**/*.ts'` (processes matching files), with the same headers
- **Several arguments**: `skim b.ts 'src/*.ts' a.ts` prints the files in command-line order, each after a `// path` header. A glob or a directory is sorted by path inside its own argument. A direct `skim` list compares resolved path text and keeps the first match. `z.ts` and `./z.ts` count as two paths. A glob such as `'*.ts'` adds `./`, so `skim z.ts '*.ts'` can print the same file twice. Rewritten `cat`, `head`, and `tail` commands keep repeated operands, as the original commands do. `SKIM_PASSTHROUGH=1` uses the same order.
- **Stdin**: `skim -` (`--language` recommended; else skim tries a shebang, then raw text within the default bound)

### Paths and stdin

Skim reads an existing path literally, even if its name contains glob characters such as `[` or `*`.
If no literal path exists, skim can expand the pattern.
This rule also applies to file lists, `--symbol` and passthrough reads.
If a glob has no matches with ignore rules on, skim checks again with the rules off.
Skim suggests `--no-ignore` if this check finds a match.
If the check reaches its 10,000-entry limit before it checks all entries, skim reports the limit and suggests `--no-ignore`.

For wrapped tools, `--help` and `-h` after `--` belong to the tool.
A help flag that skim supports can show skim help before `--`.

On Unix, skim can wait up to 300 ms for data on stdin:

- An open socket: each command that can read stdin.
- An open pipe: only `npm ls`/`list`/`outdated`, `yarn outdated`, `pnpm outdated`, `pip list`, `ls` and `tree`. For other commands that can read stdin, skim waits until the pipe closes.

If no data or EOF arrives in time, skim runs the tool once with stdin set to null and prints one notice on stderr.
If data or EOF arrives in time, skim reads stdin as usual.
On Windows and other non-Unix systems, the read can still block.

## Options

### Transformation Mode

```
-m, --mode <MODE>
```

Transformation mode [default starting mode: structure]

#### Default single-input limit

With no `--mode`, `--max-lines`, `--last-lines`, `--tokens` or `--symbol`, `skim FILE` and `skim -` have a default bound.
Stdout plus its view notice stays strictly below **29,000 characters** (Unicode scalar values, not bytes).
The count includes source line numbers and the elision marker.
The bound applies to every output destination: terminals, pipes and file redirects.
Skim tries **structure → signatures → types** and serves the first non-empty view that fits, with one choice. When signatures fits, skim also tries types, and serves types when types fits and keeps more declarations (type definitions against signatures). A tie keeps signatures.
JSON, YAML and TOML keep their structure view instead of this step-down.

If no view fits, skim cuts the last non-empty view on whole lines.
Over-limit raw text also gets whole-line cuts.
The last stdout line counts hidden source lines with a complete source map, or hidden view lines without one.
One stderr notice names the served mode, the limit and any cut. Skim writes it before the view.
A warm cache read keeps the cold read's output and notice.

Use `--symbol NAME` for one declaration in a file.
Use `--max-lines N` for a line limit on files or stdin.
Use a typed `--mode`, such as `--mode structure`, to keep that mode without the character bound.
Use `SKIM_PASSTHROUGH=1` for raw file or stdin output.
Limits in other agents are not known.
Optional `--show-stats` and `SKIM_DEBUG` lines are outside the count.

#### Default multi-file limit

A default directory, glob or file list uses the same limit for the whole run.
A directory or glob with one match, or a list that resolves to one path, still uses the run limit.
The limit counts stdout, including headers, line numbers and markers, plus the view notice.
File errors, warnings, the `Processed` summary, `--show-stats` and `SKIM_DEBUG` do not count.

Skim tries structure, signatures and types for the run. When signatures fits, the run also tries types and serves the view that keeps more declarations over all its files. If none fits, skim cuts whole lines and can omit trailing files in command-line order.
Cut markers count hidden view lines. The last stdout line counts omitted files, even with `--no-header`.
Use `--tokens N`, a typed `--mode`, or fewer files for more content.
Use `SKIM_PASSTHROUGH=1` or `--passthrough` for raw output.

Typed modes, `--max-lines`, `--last-lines`, `--tokens` and `--symbol` do not use the default character limit.
`--max-lines` and `--last-lines` apply per file. Hook file rewrites select a mode or a line limit.

**Examples:**

| Command | Output |
|---|---|
| `skim file.ts` | Default bound |
| `skim - --language typescript` | Same bound on stdin |
| `skim file.ts --max-lines 50` | Explicit line limit |
| `skim file.ts --symbol parse` | One declaration (files only) |
| `skim file.ts --mode structure` | Explicit mode; no character bound |
| `SKIM_PASSTHROUGH=1 skim file.ts` | Raw file bytes |

**Values:**
- `structure` - Keep structure only (60-80% reduction)
- `signatures` - Function signatures only (85-92% reduction)
- `types` - Type definitions only (90-95% reduction)
- `full` - No transformation (0% reduction)
- `minimal` - Strip non-doc comments, keep all code (1.7% reduction)
- `pseudo` - Strip syntactic noise, keep logic flow (2.0% reduction)

Structure mode's only measured figure is 60.3%, on the production TypeScript
codebase in [Performance](performance.md#production-typescript-codebase); the range is stated wide
enough to contain it. The `minimal` and `pseudo`
figures are the saving over all tokens of 2,468 code files; the median file
saves 0% ([details](modes.md#mode-comparison)).
No CI gate defends any of these numbers — the only reduction ratio the test
suite asserts is `> 0.30`, on the JSON and YAML structure-mode fixtures.

**Example:**
```bash
skim file.ts --mode signatures
```

See [Transformation Modes](./modes.md) for detailed information.

### Language Override

```
-l, --language <LANGUAGE>
```

Override language detection (recommended for stdin; skim also checks a shebang)

**Values:** `typescript`, `javascript`, `python`, `rust`, `go`, `java`, `c`, `cpp`, `csharp`, `ruby`, `sql`, `kotlin`, `swift`, `bash`, `markdown`, `json`, `yaml`, `toml`

**Auto-detection:** Language is automatically detected from file extensions by default

**File name for stdin:** `skim - --filename=main.rs < main.rs` detects the language from the name.

**Use when:**
- Stdin without a shebang
- Processing files with unusual extensions (fallback)

**Examples:**
```bash
# Select the language for stdin
cat file.ts | skim - --language=typescript

# JSON from stdin
echo '{"api": {"key": "secret"}}' | skim - --language=json

# Fallback for unusual extension
skim weird.inc --language=typescript
```

### Parallel Processing

```
-j, --jobs <JOBS>
```

Number of parallel jobs for multi-file processing [default: number of CPUs]

**Example:**
```bash
skim 'src/**/*.ts' --jobs 8
```

### Output Control

```
--no-header
```

Don't print the `// path` headers of a folder, a glob or a file list

**Example:**
```bash
skim src/ --no-header
```

### Line numbers and line limits

```
-n, --line-numbers
--max-lines <N>
--last-lines <N>
```

- `-n` puts the source line number in front of each line, with a tab after it.
- `--max-lines N` prints at most N lines from the start, and `--last-lines N` prints at most N lines from the end. If skim leaves lines out, one of the N lines is the marker.
- With `N=1`, skim prints one content line and the marker.

### Whole-run token budget

With `--tokens N`, one budget covers the whole output of a run, not each file.
This applies to an explicit list of files, a glob and a directory.
The budget counts stdout, including headers, source line numbers and markers, but not stderr.

```bash
skim src/ --tokens 1000
skim 'src/**/*.ts' --tokens 1000
skim first.ts second.ts --tokens 1000
```

The mode order is **full → minimal → pseudo → structure → signatures → types**.
Skim starts at `--mode` if set, else structure.
When skim steps down to signatures and types also fits, it serves the view that keeps more declarations. A typed `--mode=signatures` is not changed.
If the run is too large, skim tries smaller views, then cuts whole lines with exact counts.
It can omit trailing files and count them on the last stdout line.
With `--last-lines`, a cut keeps the end of each file, and skim omits trailing files first.
A changed run gets one stderr notice.

For a tiny multi-file budget, only the omitted-files line prints.
That line can exceed N; this is the minimum output floor.
Use a larger `--tokens` value or fewer files for more content.
`SKIM_PASSTHROUGH=1` gives the full output for an explicit list of files, a glob or a directory.

### Raw output

```
--passthrough
```

Run the real tool with the arguments as typed, or print the raw file. `SKIM_PASSTHROUGH=1` does the same.

- `env` and `printenv` keep their credential redaction.
- `cargo test`, `cargo nextest`, `cargo audit`, `dotnet`, `go` and `swift` without more arguments first read stdin when it is a pipe, a file or `/dev/null`. If stdin has text, skim prints that text and does not start the tool. If stdin is empty, skim starts the command that you typed and prints its raw output.
- The build tools (`cargo build`, `check`, `clippy` and `fmt`, `make`, `gradle`, `mvn`, `tsc`) always start the tool.
- `skim -` and `skim log` copy the stdin bytes unchanged, also if the input is not valid UTF-8.

### Debug notices

```
--debug
```

Print a notice on stderr when skim falls back to raw output. Markers for left-out content always print.

### Symbol Read

```
--symbol <NAME>
```

Print the source lines of a named declaration or Markdown section. Use it when you need part of one file.

**Examples:**

| Command | Output |
|---|---|
| `skim src/lib.rs --symbol parse` | The declaration named `parse` |
| `skim src/lib.rs --symbol Point::norm` | Only `norm` inside the impl of `Point` |
| `skim src/app.ts --symbol Router.run` | Only `run` inside the class `Router` |
| `skim src/app.ts --symbol run -n` | Lines are numbered from the first line of the declaration |

**What it prints for declarations:**
- stdout: the raw source lines of the declaration, from its first line to its last line. Skim does not change them.
- stderr: one notice line, always. It states which lines you see and how many lines are not shown:
  `[skim] --symbol "norm": lines 12-15 of 35 shown (11 above, 20 below not shown) — omit --symbol for the whole file`
- If the search for declarations stopped at its limit (100,000 syntax nodes or a nesting depth of 500), the notice also states that more declarations with the name can exist.
- If the name matches two or more declarations, skim prints all of them in file order. A header line starts each block: `==> lib.rs:12-15 norm (1 of 2) <==`. An empty line separates the blocks. Skim prints each source line once. When a declaration lies inside an earlier one, or shares a line with it, the later header says `lines shown above` (or `lines 3-5 shown above` for a part), and the block holds only the lines not yet printed. With `-n`, a header line has no number.

**How a name matches:**
- The name must equal the declaration name. The match is exact and case-sensitive.
- Write `Type::name` or `Type.name` to select a declaration inside one container, such as an impl block or a class. Only one level of container is possible.
- The kinds of declaration depend on the language. They include functions, methods, classes, structs, enums, interfaces, traits, type aliases, modules, constants and fields.
- For Rust, skim can find plain items in brace macro blocks in item position. It does not expand macros. For a file above 1 MiB, it uses only the first parse. If no declaration matches, the error counts unread blocks that contain the name.

**Combine with other options:**
- `--max-lines N` and `--last-lines N` apply to the selected lines. The elision marker counts toward the limit.
- `-n, --line-numbers` prints the source line number of each line. The first number is the first line of the declaration.
- `--language` names the language of a file that has an unusual name.
- `--mode` must be `full`, or must not be set. Any other mode exits with code 2.
- Skim caches each symbol read apart from the whole-file read and apart from the reads of other names.
- A symbol read adds no row to the token statistics.

**Exit codes:**

| Code | Cause |
|------|-------|
| 0 | The name matches at least one declaration or heading. |
| 1 | No declaration or heading has that name. The message lists up to 10 names. If the walk stops at a limit, the message reports the stop instead. The name can be in the part of the file that skim did not read. |
| 2 | The command is not a symbol read: stdin, two or more files, a glob, a directory, an empty name, `--tokens`, or a `--mode` other than `full`. |
| 3 | The file is JSON, YAML or TOML, exceeds the Markdown nesting limit, or has no detected language. For an unknown language, add `--language`. |

**Markdown sections:**

```bash
skim guide.md --symbol "Install"
```

Use the heading text without the opening or closing `#` marks. For an underlined heading, use the text above the underline. Skim trims space at each end and matches case exactly.

Skim prints from the heading line to just before the next heading of the same or a higher level. If there is no such heading, the section ends at the end of the file. The section keeps its subsections, the blank lines before the next heading, and the original line ends, such as CRLF.

If two or more headings have the same name, skim prints them in file order. The first header can be `==> guide.md:2-3 "Usage" (1 of 2) <==`. Each header shows the path as given and quotes and escapes the heading label. The label has at most 120 source characters, with an ellipsis if skim cuts it. If blocks share source lines, skim prints those lines only once.

A successful read prints one notice on stderr. For example, two matches can give: `[skim] --symbol "Usage": 2 headings, 4 of 5 lines shown (1 not shown) — omit --symbol for the whole file`. If the walk stops at 10,000 headings, the notice or the error says so. For a miss after a complete walk, the error lists up to 10 distinct heading names with the same quotes, escapes and limit. At the Markdown nesting limit, skim names the limit and prints no file text. Omit `--symbol` or use `--max-lines` instead.

**Known limits:**
- `--symbol` prints raw source only. It has no structure, signatures or types view.
- For declarations, the walk stops at 100,000 syntax nodes or a nesting depth of 500.
- Functions in C and C++ files are not found. Their name is inside the declarator.
- The printed declaration range does not include attributes, doc comments or decorators above it.
- Headings inside block quotes and list items count as headings. A Markdown file with only CR line ends reads as one line.

### Caching Control

```
--no-cache
```

Disable caching (caching is enabled by default)

**Example:**
```bash
skim file.ts --no-cache
```

```
--clear-cache
```

Clear the parser cache and the old search index data, and exit. It keeps every other file in the cache folder, such as `analytics.db`.

**Example:**
```bash
skim --clear-cache
```

See [Caching](./caching.md) for detailed information.

### Token Statistics

```
--show-stats
```

Show token reduction statistics (output to stderr)

**Example:**
```bash
skim file.ts --show-stats
# Output: [skim] 1,000 tokens → 200 tokens (80.0% reduction)
```

### Help and Version

```
-h, --help      Print help
-V, --version   Print version
```

## Subcommands

### skim heatmap

Analyzes git commit history to surface risk hotspots: high-churn files, tightly coupled file pairs, fix-after-touch patterns, bus-factor concentration, and module boundary violations. The output is short and ranked, so an agent can read it before it starts work.

| Command | Output |
|---|---|
| `skim heatmap [OPTIONS]` | Short ranked view |
| `skim heatmap --detail <SECTION>` | 25 rows of one section |
| `skim heatmap --insights` | Ranked CRITICAL/WARNING findings |
| `skim heatmap --map [OPTIONS]` | Token-bounded repository map |
| `skim heatmap [OPTIONS] <FILE>...` | One "before you edit" card per file |

#### Default View

The default text view is 30 lines or fewer. The first line names the repository (no absolute path), the `since..until` dates, the commit count and the window strategy, for example `Heatmap: skim-search 2026-02-24..2026-11-12, 191 commits, dual window (count)`. Up to two warning lines follow (for example, the count of commits with more than 50 files that coupling did not pair). Then three sections:

| Section | Rows | Row content |
|---------|------|-------------|
| Hotspots | 10 | `commits x lines = score`, then the path. |
| Coupling | 5 | Confidence, shared commits, then the two paths. Code-to-code pairs only: a pair with a doc file (`.md`, `.rst`, `.txt`, …) is not shown. |
| Fix risk | 5 | Fix commits/commits, lift and base rate, then the path. Only files whose fix rate is above the repository base rate. |

A capped section ends with one line that gives the exact hidden count and the section to open. For example: `570 more (--detail coupling)`. When the non-code rule leaves out paths, the same line counts them. For example: `864 more (--detail hotspots); 847 non-code files left out (--include-docs)`.

Module health and bus factor are not in the default view. Use `--detail` to see them. The last line points to the per-file card: `Before you edit a file: skim heatmap <file>`.

#### Hotspot Rank

The score is commits in the window × text lines at HEAD. Skim sorts by score, then by commit count, both from highest to lowest. If both values match, skim sorts by path, lowest first. Skim uses Git to count text lines at HEAD, so uncommitted edits do not change the line count. Empty files have a score of zero. Binary files at HEAD stay out of the ranked lists, even if their history has text changes. In a partial clone, HEAD reads do not fetch objects. If Git cannot turn off these fetches or if HEAD data is not available, skim warns and ranks by commits.

Skim joins history across renames that Git reports. When HEAD data is available, hotspots, coupling, fix risk and bus factor omit paths that are not regular files at HEAD. The hotspot summary counts those paths. Modules and insights omit a module that has no file at HEAD. A file card can still show the history of such a path.

#### Repository Map (`--map`)

Use `skim heatmap --map` to get a text outline of the repository in [hotspot order](#hotspot-rank). The header gives the repository, window dates, commit count and window type. Each file block gives `path: C commits, L lines, score S`. If the file has a co-change partner, one `changes with: path` line gives the first partner.

Symbol rows have the form `kind name:line`, with the tree-sitter kind and a 1-based source line. A member name can have the form `Container::name`. Skim lists the first 12 eligible names per file in source order. A `+N more` line counts extra names from the scan. The rows have no signature text, bodies, initializers or default values.

| Language | Symbol rows |
|----------|-------------|
| Rust | Functions, methods, trait function declarations, structs, enums, unions, traits, modules and macros. No constants, statics, type aliases, fields or enum variants. |
| Go | Functions, methods and named types (`type_spec`). No constants or variables. |
| TypeScript (with TSX) and JavaScript (with JSX) | Functions, classes and methods, plus TypeScript interfaces and enums. A top-level `const`, `let` or `var` with one identifier gives a `variable_declarator` row. No local variables, even if they hold a function. No destructured names, computed method keys or type aliases. |
| Python | Functions, methods and classes. |
| Other tree-sitter languages | Named functions, type definitions and containers when the grammar gives the node a `name` field. For example, C and C++ function nodes use `declarator` instead, so these nodes give no rows. |
| JSON, YAML, TOML and unsupported formats | No symbol rows. The map can still show file stats. |

The map uses the original regular-file blobs at HEAD for file sizes, line counts and symbols. It does not read the work tree, symbolic links or submodule entries. Uncommitted changes do not affect the map.

In a partial clone, the map does not fetch missing blobs for HEAD reads. The history walk can still fetch objects. The parse budget covers at most 500 file attempts, 32 MiB in total and 1 MiB per file. These limits do not use a timer.

Use `--tokens N` to set the cl100k token budget. The default is 1,000. The allowed range is 1 to 10,000,000. The budget covers all of stdout, with the header, warnings, whole file blocks and trailer. If skim cannot fit the header or verify that the output fits, it prints only the trailer. This trailer alone can exceed a very small budget.

The trailer appears if the budget omits a ranked file, a shown file has no symbols, or a declaration scan stops early. In `[skim] S of T files`, `T` counts the ranked files after filters. The line also counts shown files by reason and points to `--tokens`. The reasons are `language`, `no declarations`, `parse budget`, `parse error`, `read error`, `size cap` and `truncated scan`. For example:

```text
[skim] 1 of 1 files; language: 1 — adjust the map budget with --tokens
```

Use `--path`, [window flags](#time-windows) and [exclude flags](#default-excludes) to set the scope. The map uses the same [non-code path rules](#non-code-paths) as the hotspot list. If the selected history has no commits, skim exits 1. If one commit is in scope and HEAD data is available, the map ranks files by line count. If the clone is shallow, the shallow history warning is part of the budget.

The map has no JSON form in v1. Do not combine `--map` with `--json`, `--format json`, `--detail`, `--insights`, `--diff`, `--top` or file arguments. `--tokens` requires `--map`. A conflict or an invalid token budget exits 1.

#### Sections (`--detail`)

`--detail <SECTION>` shows only that section, with 25 rows (or `--top N` rows), then one `N more (raise --top)` line. An unknown name exits 1 and lists the valid names. `--detail` can be given once, and it does not combine with `--insights` or with file arguments.

| Name | Description |
|------|-------------|
| `hotspots` | Files with the highest scores (see [Hotspot Rank](#hotspot-rank)). |
| `coupling` | Code-to-code file pairs that change together, with confidence and shared commits. |
| `fix-risk` | Files whose fix rate is above the repository base rate, with fix commits/commits, lift and base rate. |
| `modules` | Encapsulation of each module: the share of its commits that touch no other module. A change to a test file, a [non-code file](#non-code-paths), a `Cargo.toml` or a `package.json` of another module does not count as a touch. A commit that changes only these two files of a module does not count for that module. A module is the folder of a tracked `Cargo.toml` or `package.json`, else the top folder. |
| `bus-factor` | Files where one author has more than 80% of the commits. |

#### Noise Rules

| Rule | Value |
|------|-------|
| Fix commit | The subject says that the commit fixes something: a `[fix]` tag, a `fix:` / `fix(scope):` / `fix!:` type (also `bug`, `hotfix`, `patch`, `revert`; a path-style type such as `net/http:` counts as a type), or one of these words first in the subject, for example `Revert "..."` or `docs: fix link`. A word inside a description does not count (`docs: explain later-fix proximity` is not a fix). |
| Fix-risk and bus-factor support | 5 commits of the file |
| Coupling support | 3 shared commits |
| Module support | 5 commits of the module |
| Fix-risk lift | The 95% lower bound (Wilson) of the file's fix rate is above the base rate (fix commits / all commits after excludes). At a base rate of 0% or 100%, one reason line replaces the rows. |
| Bus-factor gate | 2 or more distinct authors in the window |
| Large commits | A commit with more than 50 files after excludes adds no coupling pairs. A warning line counts these commits and gives the touch count for each named file on the card view. If no shown file has a touch, the card view omits the line. |

`files[]` in the JSON keeps the raw per-file values (for example `churn.commits` and `fix_risk.keyword_pct`) for files below these minimums.

#### Non-Code Paths

Doc files (`*.md`, `*.mdx`, `*.markdown`, `*.rst`, `*.txt`, `*.adoc`) stay out of hotspots, fix risk and insights. This rule also applies to files under the top folders `docs`, `doc`, `.github`, `.devflow`, `tests` and `test`. These folders also stay out of modules. The folder rule does not apply to a nested folder such as `crates/x/tests/`.

The summary line counts the paths that the rule leaves out. In JSON, `left_out.hotspots` counts non-code files in the hotspot list before the cap. `left_out.fix_risk` counts only non-code files that pass the fix-risk support and lift rules. `left_out.modules` counts non-code folders. With `--insights --json`, `counts.left_out` counts non-code findings.

Use `--include-docs` to keep non-code paths. `--diff`, file arguments and a `--path` that is a non-code folder bypass this filter. Coupling never pairs a doc file.

#### Caps and `--top`

Use `--top N` to set the row caps in the default, detail, insights, card and JSON views. Each list has its own default cap:

| View | Default cap | "More" line |
|------|-------------|-------------|
| Default view | hotspots 10, coupling 5, fix risk 5 | `N more (--detail <section>)` |
| `--detail <SECTION>` | 25 rows | `N more (raise --top)` |
| `--insights` | 20 findings | `N more (raise --top)` |
| File cards | 5 cards; per card 3 owners, 4 partners, 3 fix commits | `N more files (raise --top)` (`1 more file` for one); one hidden-count line per card |

Fix commits on a card stay at 5 or fewer at any `--top`.

#### Time Windows

| Flag | Description |
|------|-------------|
| (default) | The wider of the last 90 days and the last 200 commits |
| `--window sprint` | Last 14 days |
| `--window month` | Last 30 days |
| `--window quarter` | Last 90 days |
| `--window half` | Last 180 days |
| `--window year` | Last 365 days |
| `--window all` | No date cutoff, the same as `--since 0` |

An unknown `--window` preset exits 1 and lists the valid names. With `--window all` or `--since 0`, the header still shows `1970-01-01` as the start. The usual history filters still apply.

Use `--since YYYY-MM-DD` to set the cutoff to 00:00 UTC on that date. Use a valid calendar date from `1970-01-01` through `9999-12-31`. `--since` also accepts epoch seconds and durations such as `30d`, `2w` and `24h`.

#### File Cards

`skim heatmap <FILE>...` prints one "before you edit" card per valid file, up to 5 by default. Use `--top N` to set the cap. Skim counts any cards above the cap in `N more files (raise --top)` (`1 more file` for one). A duplicate path gives one card. `--insights <FILE>...` prints the same bytes. A card is 12 lines or fewer at the default caps:

```text
crates/rskim/src/cmd/heatmap/view.rs: 7 commits
  partners, tests first (confidence, shared commits):
     69%   5  crates/rskim/tests/cli_heatmap.rs
    100%   7  crates/rskim/src/cmd/heatmap/mod.rs
     66%   5  crates/rskim/src/cmd/heatmap/output.rs
  fix commits from history (newest first):
    81a22ee 2026-11-12 "fix(heatmap): cap file_targets and count missing --diff files"
    ca69af4 2026-11-12 "fix(heatmap): address self-review issues"
```

- **Owners** (`owners: "A" 89%, "B" 11%`) show only when the file has 2 or more distinct authors. Each name is in double quotes.
- **Partners** are files with 3 or more shared commits and a confidence at or above `--coupling-threshold`. Test files come first. In each group, the order is confidence (highest first), shared commits (most first), then path. The header says `tests first`.
- **Confidence** of file A with partner B is the weighted share of the commits of A that also touch B. A commit with N files has the weight 1/√N, so a small commit counts more than a large one. Commits with more than 50 files after excludes count nowhere: not in the share and not in the shared commits. Shared commits is the plain count of the other commits of A that touch B. Thus 6 shared commits of 10 can give a confidence above or below 60%. A card shows the confidence from its own file to each partner. A coupling row (`A <-> B`) shows the higher confidence of the two directions.
- **Fix commits** use the fix-keyword rule: a 7-character SHA, the date and the quoted subject, newest first. In the text view, a `"` or `\` in a subject or an owner name shows as `\"` or `\\`.
- A file named on the command line gets its card even when the default excludes match it, for example `skim heatmap CHANGELOG.md`. If `--exclude` leaves out a named file, its card says `left out by --exclude; remove the matching patterns to keep it`. Otherwise, a file with no commits in the window prints `<path>: not in history window (N commits since DATE)` (`1 commit` for one). N and DATE describe the window. A file deleted or renamed before HEAD keeps its card from history.
- Skim prints one stderr line for each distinct failed path, in argument order. Each line names the full path. The other cards still print. A mixed run exits 1, but multi-file reads exit 0 on partial failure. If all paths fail, skim exits 1 and prints nothing on stdout.
- For folders and paths with no history, the message uses the path relative to the repository root. In a shallow clone, skim still refuses folders but cannot check the full history for files. The hint names the one tracked path within two edits, if there is exactly one. The hint can also follow a file that is on disk only. Example messages:
  - `'src' is a folder; a card takes one file; run: skim heatmap --path src`
  - `'notes.txt' is on disk but in no commit of HEAD or its history`
  - `'src/cor.rs' is not at HEAD or in the history of HEAD; did you mean 'src/core.rs'?`
- An error can end with `run:` and one full command, quoted for sh, bash and zsh. Skim prints it for a folder, the repository root, `--tokens` without `--map`, `--root DIR FILE`, `-C DIR FILE`, `--file FILE`, and a path that HEAD has at the repository root but not below the current folder. If skim cannot build a safe command, the error has no `run:` part.
- The large-commit warning gives the run count and the touch count for each named file. For example: `warning: coupling: 1 commit with more than 50 files not paired (1 touches src/main.rs)`. The line names up to three shown files in argument order, then gives the count of more names. If no shown file has a touch, skim omits the line.
- In subjects, author names and card partner paths, control characters, bidirectional characters and invisible format characters become U+FFFD. Skim limits each of these fields to 72 characters.
- `./x`, an absolute path under the repository root, a path relative to the current folder and a path with `..` give the same card. Skim does not open the file. Skim refuses an absolute path through a symbolic-link prefix such as macOS `/var`. If the paths select two repositories, skim exits 1 and prints no cards.

Metrics come from the full window; a card only narrows the display.

#### File Targeting

- **`--path <DIR>`**: Limit history and HEAD line counts to this path. Use it with file arguments if necessary.
- **`--diff <BASE>`**: The default view, scoped to the files changed vs `BASE` (three-dot diff). It warns for a changed file with no history in the window. Mutually exclusive with file arguments. Needs git 2.24 or newer.

#### Default Excludes

By default the analysis leaves out lock files, build and dist output, minified bundles, logs, `vendor/` and `node_modules/`, IDE metadata, coverage output, and, at any depth, `CHANGELOG.md`, `*.snap`, `snapshots/`, `*.pb.go`, `*_pb2.py` and `generated/` folders. These files are absent from every section and from `files[]`. A file named on the command line is the one exception: it gets its card, and the other files keep the default excludes. Use `--exclude <PATTERN>` to add a pattern. `--no-exclude` disables both the default patterns and any `--exclude` patterns. The patterns match paths only: a file marked "generated" only in a header line stays in.

Skim refuses an invalid `--exclude` pattern and gives the reason.

#### Insights Mode

`--insights` emits the CRITICAL/WARNING findings, one per line, ranked by severity, then score, then support, then path. Each finding kind has the support minimum of its section (see Noise Rules), so no CRITICAL finding comes from too few commits. The header line and up to two warning lines come first, as in the default view. The view shows 20 findings, then one `N more (raise --top)` line.

| Command | Output |
|---|---|
| `skim heatmap --insights` | Top 20 findings |
| `skim heatmap --insights --top 50 --json` | Top 50 findings as JSON |

#### JSON (version 2)

`--json` gives one compact line with `"version": 2`. This is a breaking change from version 1:

- The cap for each section limits its rows. `files[]` holds the hotspot rows. Each `files[].blast_radius` holds at most 5 partners.
- `file_targets[]` holds at most 20 targets, and `counts.file_targets` gives their full and shown count. `warnings[]` has at most one line for each kind of warning: the `--diff` files that are not in the window give one line that counts them and names the first 3. `excluded_patterns[]` is the fixed pattern list: the default excludes and the `--exclude` values.
- `counts.<section>.{total,shown}` gives the full and the shown count of each section (`hotspots`, `coupling`, `fix_risk`, `modules`, `bus_factor`).
- `files[]` keeps its per-file keys. No support minimum applies. `files[].lines` gives the text line count at HEAD, or zero if there is no count. `files[].score` gives commits × lines.
- `left_out.{hotspots,fix_risk,modules}` counts non-code paths. `left_out.not_at_head` counts history paths that are not regular files at HEAD. Skim omits `left_out` if all counts are zero.
- With file arguments, `cards[]` holds the cards (`path`, `in_window`, `commits`, `counts`, `owners`, `partners`, `fix_commits`) and `counts.cards` their counts. A card that `--exclude` left out has `in_window: false` and `excluded: "user"`. Other cards omit `excluded`. A named file of the default excludes gets a normal card and a `files[]` row: their numbers come from the commits that keep it. The numbers of the other files and `window` do not change.
- `card_errors[]` comes after `cards`. It has one entry per distinct failed path, in argument order. Skim omits `card_errors` if it is empty. A card run with no cards prints no JSON. Each entry has these fields:
  - `index`: First position among file arguments, from 0.
  - `arg`: Path as typed, with unsafe characters shown as U+FFFD.
  - `kind`: `outside`, `root`, `no_repository`, `folder`, `not_committed` or `git_error`. If Git gives messages in a language other than English, a path in no repository can give `git_error`.
  - `message`: Stderr line without the `skim heatmap: ` prefix.
- `--insights --json` gives `insights[]`, `top_files[]` and `flagged_modules[]` for the shown findings only, with `counts.insights`. Its `warnings[]` is the same list as in `--json`.
- `repository` gives the repository name, the same name as the text header, never the absolute path. This is the same in `--insights --json` and with file arguments.

#### Options

| Flag | Default | Description |
|------|---------|-------------|
| `--since <VALUE>` | — | Set the cutoff: epoch seconds, `YYYY-MM-DD` (00:00 UTC), or a duration (`30d`, `2w`, `24h`) |
| `--last <N>` | — | Analyze last N commits |
| `--window <PRESET>` | — | Select a preset (see [Time Windows](#time-windows)) |
| `--path <DIR>` | — | Limit history and HEAD line counts to this path |
| `--diff <BASE>` | — | Default view for the files changed vs BASE |
| `--detail <SECTION>` | — | Show 25 rows (or `--top N`) of one section: `hotspots`, `coupling`, `fix-risk`, `modules` or `bus-factor` |
| `--json`, `--format json` | false | Emit JSON version 2 instead of text; not valid with `--map` |
| `--map` | false | Show a text repository map in hotspot order |
| `--tokens <N>` | 1,000 | Set the map budget in cl100k tokens (1 to 10,000,000); requires `--map` |
| `--top <N>` | per list (see Caps and `--top`) | Set row caps; not valid with `--map` |
| `--no-exclude` | false | Disable the default and explicit exclude patterns (see [Default Excludes](#default-excludes)) |
| `--include-docs` | false | Keep non-code paths in the map, hotspots, fix risk, modules and insights (see [Non-Code Paths](#non-code-paths)) |
| `--exclude <PATTERN>` | — | Add a glob pattern to exclude (repeatable); `--no-exclude` disables it |
| `--coupling-threshold <FLOAT>` | 0.5 | Coupling confidence threshold (0.0–1.0) |
| `--fix-window <N>` | 5 | Proximity window for fix-after-touch detection (commit count) |
| `--insights` | false | Show ranked findings only |
| `--debug` | false | Enable debug output to stderr |
| `-h`, `--help` | — | Show help message |

#### Examples

```bash
# Default: short ranked view of the dual window
skim heatmap

# All coupling pairs, or the top 20 fix-risk files
skim heatmap --detail coupling
skim heatmap --detail fix-risk --top 20

# 3 rows per section
skim heatmap --top 3

# Analyze last 200 commits
skim heatmap --last 200

# Analyze last sprint
skim heatmap --window sprint

# Analyze the last 30 days
skim heatmap --since 30d

# Analyze commits from 00:00 UTC on November 1, 2026
skim heatmap --since 2026-11-01

# Get a repository map with the default budget
skim heatmap --map

# Set a 300-token budget for files under crates/rskim/src/
skim heatmap --map --tokens 300 --path crates/rskim/src/

# JSON output for programmatic consumption
skim heatmap --json

# Scope analysis to src/ directory
skim heatmap --path src/

# Default view for the files changed vs the main branch
skim heatmap --diff main

# "Before you edit" card for one file
skim heatmap src/main.rs

# Combine path-scope with a card
skim heatmap --path src/ src/main.rs

# Top 20 ranked findings
skim heatmap --insights

# Top 50 findings as JSON
skim heatmap --insights --top 50 --json

# Keep lock files, changelogs, snapshots and generated code
skim heatmap --no-exclude
```

## Common Usage Patterns

### Single File Processing

```bash
# Default (structure mode)
skim src/app.ts

# With specific mode
skim src/app.ts --mode signatures

# Show stats
skim src/app.ts --show-stats
```

### Directory Processing

```bash
# Process entire directory
skim src/

# Current directory
skim .

# With parallel processing
skim src/ --jobs 8

# Without file headers
skim src/ --no-header
```

### Glob Patterns

```bash
# All TypeScript files
skim 'src/**/*.ts'

# Multiple extensions
skim '*.{js,ts}'

# Specific subdirectory
skim 'src/components/*.tsx'
```

### Stdin Processing

```bash
# From pipe (language required)
cat file.ts | skim - --language=typescript

# From redirect
skim - --language=python < script.py

# With other commands
curl https://example.com/code.ts | skim - -l typescript
```

### Piping Output

```bash
# To syntax highlighter
skim src/app.ts | bat -l typescript

# To LLM CLI
skim src/ --no-header | llm "Explain this codebase"

# To file
skim src/ --mode signatures > api-docs.txt
```

## Exit Codes

- `0` - Success
- `1` - General error (invalid arguments, file not found, etc.)
- `2` - Parse error (invalid syntax in source file), or an argument that is not valid UTF-8 (a wrapped tool gets such an argument unchanged, and gives its own exit code)
- `3` - Unsupported language

## Tips and Best Practices

### For LLM Context Optimization

1. Use `--no-header` to reduce noise in context
2. Choose the most aggressive mode that still gives you needed information
3. Use `--show-stats` to verify token reduction

```bash
skim src/ --mode signatures --no-header --show-stats | llm "Document this API"
```

### For Large Codebases

1. Use directory processing instead of globs for simplicity
2. Enable parallel processing with `--jobs`
3. Let caching work for you (enabled by default)

```bash
skim . --jobs 8
```

### For CI/CD

1. Disable cache in CI environments (ephemeral)
2. Use `--show-stats` to track token reduction over time

```bash
skim src/ --no-cache --show-stats > build/api-docs.txt
```

### For Mixed-Language Projects

1. Use directory processing - auto-detection handles everything
2. No need to specify language per file

```bash
skim src/
```
