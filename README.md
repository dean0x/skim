# Skim: The Most Intelligent Context Optimization Engine for Coding Agents

> **Code skimming. Command rewriting. Test, build, and git output compression. Codebase heatmap. Token budget cascading.** 18 languages. 14ms for 3,000 lines. Built in Rust.

Other tools filter terminal noise. Skim understands your code. It parses ASTs across 18 languages, strips implementation while preserving architecture, then optimizes every other type of context your agent consumes: test output, build errors, git diffs, raw commands, and codebase heatmaps. 14ms for 3,000 lines. 48x faster on cache hits.

[![Website](https://img.shields.io/badge/Website-skim-e87040)](https://dean0x.github.io/x/skim/)
[![CI](https://github.com/dean0x/skim/actions/workflows/ci.yml/badge.svg)](https://github.com/dean0x/skim/actions/workflows/ci.yml)
[![Crates.io](https://img.shields.io/crates/v/rskim.svg)](https://crates.io/crates/rskim)
[![npm](https://img.shields.io/npm/v/rskim.svg)](https://www.npmjs.com/package/rskim)
[![Downloads](https://img.shields.io/crates/d/rskim.svg)](https://crates.io/crates/rskim)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

## Why Skim?

**Context capacity is not the bottleneck. Attention is.** Every token you send to an LLM dilutes its focus. Research consistently shows attention dilution in long contexts -- models lose track of critical details even within their window. More tokens means higher latency, degraded recall, and weaker reasoning. Past a threshold, adding context makes outputs worse. While other tools stop at filtering command output, Skim parses your actual code structure and optimizes the full spectrum of agent context: code, test output, build errors, git diffs, and commands. Deeper, broader, and smarter than anything else available.

Take a typical 80-file TypeScript project: 63,000 tokens. That contains maybe 5,000 tokens of actual signal. The rest is implementation noise the model doesn't need for architectural reasoning.

**80% of the time, the model doesn't need implementation details.** It doesn't care *how* you loop through users or validate emails. It needs to understand *what* your code does and how pieces connect.

That's where Skim comes in.

| Mode       | Tokens | Reduction | Use Case                   |
|------------|--------|-----------|----------------------------|
| Full       | 63,198 | 0%        | Original source code       |
| Structure  | 25,119 | 60.3%     | Understanding architecture |
| Signatures | 7,328  | 88.4%     | API documentation          |
| Types      | 5,181  | 91.8%     | Type system analysis       |

For example:

```typescript
// Before: Full implementation (100 tokens)
export function processUser(user: User): Result {
    const validated = validateUser(user);
    if (!validated) throw new Error("Invalid");
    const normalized = normalizeData(user);
    return await saveToDatabase(normalized);
}

// After: Structure only (12 tokens)
export function processUser(user: User): Result { /* ... */ }
```

**One command. 60-90% smaller.** Your 63,000-token codebase? Now 5,000 tokens. Fits comfortably in a single prompt with room for your question.

That same 80-file project that wouldn't fit? Now you can ask: *"Explain the entire authentication flow"* or *"How do these services interact?"* — and the AI actually has enough context to answer.

## Features

### Code Skimming (the original, still unmatched)
- **18 languages** including TypeScript, JavaScript, Python, Rust, Go, Java, C, C++, C#, Ruby, SQL, Kotlin, Swift, Bash, Markdown, JSON, YAML, TOML
- **6 transformation modes** from full to minimal to pseudo to structure to signatures to types (0-95% reduction)
- **14.6ms** for 3,000-line files. **48x faster** on cache hits
- **Token budget cascading** that automatically selects the most aggressive mode fitting your budget
- **Parallel processing** with multi-file globs via rayon

### Command Rewriting (`skim init`)
- Only the Claude Code hook changes commands. Cursor, Copilot, Gemini and Crush run commands as typed. For these agents, opt in to PATH wrappers with `skim init --wrappers`.
- `skim doctor` reports old Cursor and Copilot hook entries in the global scope and the current project. It exits with code 1 and shows the `skim init --agent` command to remove the entries.
- PreToolUse hook rewrites `ls`, `gh`, `cargo test`, `vitest`, `git diff` into skim equivalents
- `cat` of a code file is not rewritten, so the agent gets the exact bytes of the file. `cat` of declaration files only (`.d.ts`, `.pyi`) becomes a structure view (`skim types.d.ts --mode=structure`). `head` and `tail` on code files become direct skim reads. Skim writes a one-line stderr notice before the output when the view differs from the raw file, so an agent that sees only the start of a large output still sees it. `head -20 file.ts` becomes `skim file.ts --mode=full --max-lines 20` (verbatim lines; when the file is longer, one slot goes to the elision marker, so the bound is N lines *total* — with one documented exception at `N=1`, which emits 1 content line plus the marker), and `tail -5 file.ts` likewise with `--last-lines 5`; bare `head`/`tail` default to 10 lines
- Hook file rewrites select explicit modes or line limits. The [default character bound](#default-single-input-limit) does not apply.
- Two-layer rule system with declarative prefix-swap and custom argument handlers
- One command installs the hook for automatic, invisible context savings
- Round-trip safe: commands with newlines, heredocs, or command substitution are never rewritten, and neither is a command whose target binary skim cannot resolve on `PATH` (a shell function or alias is invisible to a `PATH` probe by construction, so the real command runs untouched); piped commands are refused too, with one exception — `<cmd> | cat` (bare `cat`, sole consumer, no redirects) rewrites its source, because bare `cat` renders a stream for a reader rather than consuming its bytes
- The hook leaves installs, fetches, commits, pushes, and in-place edits as typed. For example, it leaves `cargo fmt`, `eslint --fix`, `npm ci` and `git diff --output report` as typed. It also leaves `grep` and `rg` as typed, because skim does not make their output shorter.
- Your own ask and deny rules in Claude Code also hold for commands that skim changes. When a rule matches the typed command, the hook leaves the command as typed. This includes deny `Read(path)` rules for `cat`, `head`, `tail`, `wc`, `ls`, `find` and `git diff`. Rules from command line flags or a server are not visible to skim.
- The hook leaves `python -m`, `pip3`, `bundle exec`, `gmake` and the `npx` test commands as typed. The typed launcher selects the program.
- The `npx` rules cover `tsc` and supported check forms of `eslint`, `prettier`, `biome` and `oxlint`. The tool must be in `node_modules/.bin` in the current folder or a parent up to the repository root. Skim runs `npx --no-install <tool>` with the project's copy. For example, `npx eslint src` becomes `skim eslint --via-npx src`. Without the project tool, the command runs as typed.
- Dev installs (`skim init --dev`): while working on skim itself, the hook's commit pin goes stale the moment you rebuild at a new commit, which forces a full reinstall on the next `skim init` and makes `skim doctor` exit 1 for being behind HEAD — neither of which rebuilding can fix, because HEAD keeps moving. `--dev` marks the installed hook as dev-pinned: the real commit is still recorded, and only the commit-staleness check is waived, so repeat installs take the already-up-to-date fast path and doctor stops failing. Version and binary-path checks are unchanged, and the waiver applies only to a hook whose SHA-256 manifest verifies. Dev mode is a property of the command, not stored state — running `skim init` **without** `--dev` reverts the hook to a strict install and reports `dev-pinned -> pinned`, so there is no `--undev`; `skim init --dev --force` re-stamps one in place
- PATH wrappers pass exact bytes to a file, a socket or a device such as `/dev/null`. The Claude Code and Gemini hooks can tell a wrapper when the next program in a pipe needs exact bytes. Without that signal, a wrapper can shorten the data in the pipe. A concurrent command for the same tool can also clear the signal. Set `SKIM_PASSTHROUGH=1` when the next program needs exact bytes.
- A link or copy of skim that has a tool name and sits outside the wrappers folder finds the real tool behind it. If skim finds only itself, it prints one error line and exits with status 126. It does not start itself again. When a program that skim started reports this error, skim starts no other program. It prints the error line once and exits with status 126, so the number of starts is in proportion to the depth of the chain

### After-Run Compression (Claude Code auto mode)
In auto permission mode, Claude Code runs a command without the PreToolUse rewrite. `skim init` also installs a PostToolUse hook, which compresses the output after the command ran.
- **Commands:** `cat` of one declaration file (`.d.ts`, `.pyi`), `cargo test`, `pytest` (also `python -m pytest`), `eslint`, `ruff check`, `mypy`, `golangci-lint run`, `rubocop`, `oxlint`, `biome check`/`biome lint` and `swiftlint`. Only a successful run is compressed. Supported launchers and lint flags can still get this view when the command ran as typed.
- **Marker:** skim adds one `[skim]` line to stderr, for example `[skim] compressed view of 'pytest': parsed summary, 494 B → 30 B — SKIM_PASSTHROUGH=1 for full output`. A `cat` view shows `[skim] transformed view (cat → skim --mode=structure): …` instead. `cat` of any other code file stays raw.
- **Raw output:** run the command again with `SKIM_PASSTHROUGH=1` in front.
- **Scope:** the hook never runs a command, never reads a file and never returns a permission decision. It changes only the output text it receives.
- **Limits:** a failed run stays raw, because Claude Code does not let a hook replace its output. Lint tools exit non-zero when they find problems, so only clean or warning-only lint runs can compress. Output of 29,000 characters or more, compound commands, pipes, redirects (including `2>&1`) and env-prefixed commands stay raw. `ruff check` in its default full format stays raw.
- **Existing installs:** run `skim init` again to add the hook entry. `skim doctor` notes a missing entry.

### Agent Guidance (`skim init`)

`skim init` adds instructions for code reads and for when to use `skim search` or `rg`.
Global scope is the default. With `--project`, guidance paths are relative to the current folder.

| Agent | Default global file | Project file (`--project`) |
|---|---|---|
| Claude Code | `~/.claude/CLAUDE.md` | `CLAUDE.md` |
| Codex | `~/.codex/AGENTS.md` | `AGENTS.md` |
| Gemini | `~/.gemini/GEMINI.md` | `GEMINI.md` |
| Copilot | `~/.copilot/copilot-instructions.md` | `.github/copilot-instructions.md` |
| Crush | `~/.crush/AGENTS.md` | `AGENTS.md` |
| Cursor | None | `.cursor/rules/skim.mdc` |

Agent config-folder variables can change the global paths. Skim treats empty values as unset and refuses relative paths.
Cursor needs project scope: in a repository, run `skim init --agent cursor --project`.

Global auto-detect also adds guidance for these agents, without hooks, when their root folders exist under `HOME`:

| Guidance-only agent | Global file |
|---|---|
| Kiro | `~/.kiro/steering/skim.md` |
| Roo Code | `~/.roo/rules/skim.md` |
| Cline | `~/.cline/rules/skim.md` |
| Augment | `~/.augment/rules/skim.md` |
| Windsurf | `~/.devin/rules/skim.md` |

Skim never creates a missing agent root folder. Skim skips these guidance-only files with `--agent`, `--project` or `--no-guidance`.

After an upgrade, run `skim init` again in the same scope to refresh the guidance.
Keep the same `--agent` and `--project` options, if used. Hooks and wrappers do not refresh guidance.

`skim doctor` has a **Guidance** section with file states and scope-specific refresh commands.
Its notes do not change files or the exit code. Fix broken markers by hand before a refresh.

`skim init` asks no questions. It reports changes on one line per agent.
It does not add allow entries or PATH wrappers by default.
Use `skim init --permissions` at a terminal to add allow entries.
Use `skim init --wrappers` to install PATH wrappers.

Use `--dry-run` to see the changes without a write.
`skim init --uninstall` lists the changes and asks once before it changes files.
This includes old Cursor and Copilot files. Use `--yes` to skip the question.

### Test Output Compression
- `skim cargo test`, `skim pytest`, `skim vitest`, `skim jest`, `skim go test`
- Extracts failures, assertions, pass/fail counts while stripping noise
- Three-tier degradation from structured parse to regex fallback to passthrough

### Build Output Compression
- `skim cargo build`, `skim cargo clippy`, `skim make`, `skim tsc`
- Extracts errors, warnings, and summaries

### Lint Output Compression
- `skim eslint`, `skim ruff`, `skim mypy`, `skim golangci-lint`, `skim prettier`, `skim rustfmt`, `skim biome`, `skim dprint`, `skim oxlint`, `skim black`, `skim gofmt`
- Extracts errors and warnings with severity grouping
- Three-tier degradation from structured parse to regex fallback to passthrough

### Package Manager Compression
- `skim npm`, `skim pnpm`, `skim pip`, `skim cargo audit`
- Extracts vulnerabilities, version conflicts, and dependency issues

### Git Output Compression (`skim git`)
- **`skim git diff`** -- makes a view of the changed lines and prints it only if it is smaller than git's own diff. Otherwise skim prints git's diff unchanged. This occurs often: for 14 commits of this repository, the view was smaller 6 times and saved 4% to 9% of the bytes
  - The view shows the changed lines of each hunk. A line with the prefix `~` is a declaration header from outside the hunk, which git did not print
  - `--mode structure` adds unchanged functions as signatures, and `--mode full` adds the rest of each file. The same size rule applies, and these views are larger. For the same 14 commits, skim printed git's diff each time
  - Supports `--staged`, commit ranges (`HEAD~3`, `main..feature`)
  - **Line numbers in the view: one column, two coordinate spaces — the prefix says which.** `-` numbers index the old file; `+` and space numbers index the new one (`~` breadcrumb lines carry no number). So the column repeats, and runs backward across a `-`/`+` boundary: that is the two axes interleaving, not a misnumbering. A second column is not emitted — it needs 76 B against a measured raw-diff margin of 68 B or less — and the `@@` header is withheld on single-hunk files, so there the prefix is the only cue. The raw-hunk view keeps the function or type that git names after `@@`, also on a single-hunk file. That view serves a file with no parser, a file over 100 KB, a file after the first 200, and a file where the AST view falls back (the source does not match the diff, no node changed, or the render check fails)
- **`skim git show`** -- two modes, only one of which compresses by default:
  - Commit mode (default, e.g. `skim git show HEAD`): strips commit header noise and renders the diff with the AST-aware pipeline
  - File-content mode (e.g. `skim git show HEAD:src/main.rs`): Skim returns the blob's **exact bytes**, even for binary data or a blob without a final newline. Above 64 MiB, skim returns a raw byte prefix and prints one notice on stderr. Use `--mode=<m>` to request a view. If the blob is not valid UTF-8, skim returns raw bytes and prints a notice. If skim serves a view that changes the blob, it prints a notice.
  - Three-tier degradation (commit mode only): AST-aware render → raw hunk render → guardrail passthrough
- **Machine-contract flags serve git's own bytes verbatim**, on every git subcommand skim compresses, ahead of and independent of the net-savings guard (ADR-022): `--porcelain`, `--null`/`-z`, `--stat`, `--shortstat`, `--numstat`, `--name-only`, `--name-status`, `--patch-with-stat`, `--patch-with-raw`, `--raw`, `--check`, `--quiet`/`-q`, `--exit-code`, `--graph`, `--format`, `--pretty`, `--word-diff`, `--word-diff-regex`, `--output-indicator-new`, `--output-indicator-old`, `--output-indicator-context`. So `git log --stat` reaches the reader, `--porcelain` output is byte-exact, and `git push -q` / `git commit --quiet` stay silent
- Otherwise compresses `git status` and `git log`. `git log` keeps its short view only when each option selects, orders or shortens commits (`-5`, `--since`, `--author`, `-S`, `--oneline`). Any other option, such as `-p`, `-L` or `--date`, and any option that skim does not know gives git's own output
- The short view of `git log` has no commit bodies. If a listed commit has a body, one stderr line says so. To see the bodies, use `SKIM_PASSTHROUGH=1 git log`. With `--oneline` there is no such line
- All subcommands support `--json` for machine-readable output

### Codebase Heatmap (`skim heatmap`)
- **Short ranked default view** (30 lines or fewer): the header gives the repository name, window dates, commit count and window type. The view shows the top 10 **hotspots**, 5 code-to-code **coupling** pairs and 5 **fix-risk** files above the repository base rate. A capped section ends with one exact `N more (--detail <section>)` line. The last line points to the per-file card (`skim heatmap <file>`).
- **Hotspot rank:** The score is commits in the window × text lines at HEAD. If scores match, more commits come first. If both values match, skim sorts by path, lowest first. If HEAD data is not available, skim warns and ranks by commits. Skim joins history across renames that Git reports.
- **`--detail <section>`** shows 25 rows of one section (`--top N` raises it), then one exact `N more (raise --top)` line: `hotspots`, `coupling`, `fix-risk`, `modules` (crate, package or top-folder encapsulation) or `bus-factor` (one author with more than 80% of a file's commits). Module health and bus factor show only with `--detail`
- **`skim heatmap --map`** shows whole file blocks in hotspot order. Each block gives file stats, one co-change partner if available, and up to 12 symbol names from HEAD with kind and line. The symbol rules depend on the language. TypeScript and JavaScript include top-level `const` names. Local variables stay out even if they hold a function. JSON, YAML and TOML files have no symbol rows. The map is text only. Use `--tokens N` to set its cl100k token budget (default 1,000; range 1 to 10,000,000). See the [repository map guide](docs/usage.md#repository-map-map) for row rules, flag conflicts and the trailer.
- **`--top N`** sets the row caps in the default, detail, insights, card and JSON views.
- **`skim heatmap <file>...`** prints a "before you edit" card per valid file, up to 5 by default. Each card shows partners with 3 or more shared commits (tests first, then by confidence) and owners if the file has multiple authors. It shows up to 3 fix commits by default and at most 5 at any `--top`. `--insights <file>` prints the same card. The card comes from the repository that holds the file, even if the current folder is outside it. If the paths select two repositories, skim exits 1 and prints no cards.
- **File card errors:** Skim prints one stderr line with the full path for each distinct failed path. The other cards still print. A mixed run exits 1, but multi-file reads exit 0 on partial failure.
- **Noise rules:** fix risk and bus factor need 5 commits of a file, coupling needs 3 shared commits, modules need 5 commits; a fix-risk row needs the lower bound of its fix rate above the repository base rate; bus factor needs 2 or more authors in the window. Modules come from tracked `Cargo.toml` and `package.json` folders, else the top folder
- **Default excludes:** lock files, build output, logs, vendored code, and at any depth `CHANGELOG.md`, `*.snap`, `snapshots/`, `*.pb.go`, `*_pb2.py` and `generated/` folders (`--no-exclude` keeps them; a file named on the command line gets its card; a file marked "generated" only in a header line stays in)
- **Non-code paths:** Doc files stay out of hotspots, fix risk and insights. This rule also applies to files under `docs`, `doc`, `.github`, `.devflow`, `tests` and `test` at the repository root. These folders also stay out of modules. The `N more` line counts what skim leaves out. `--include-docs` keeps these paths. `--diff`, file arguments and a `--path` that is a non-code folder bypass this filter.
- **Fix commits:** a commit counts as a fix only when its subject says so: a `[fix]` tag, a `fix:` or `fix(scope):` type (also `bug`, `hotfix`, `patch`, `revert`), or one of these words first in the subject (`Revert "..."`). A word inside a description does not count.
- `--insights` gives the top 20 CRITICAL/WARNING findings, ranked by severity, score, support and path, then one `N more (raise --top)` line
- **JSON version 2:** `--json` gives one compact line with section caps and `counts.<section>.{total,shown}`. Hotspot rows give `files[].lines` and `files[].score`. `left_out.{hotspots,fix_risk,modules}` counts non-code paths. `left_out.not_at_head` counts history paths that are not regular files at HEAD. For the other keys, see the [usage guide](docs/usage.md#json-version-2).
- **JSON card errors:** `card_errors[]` comes after `cards` and has `index`, `arg`, `kind` and `message` for each distinct failed path. Skim omits `card_errors` if it is empty. A card run with no cards prints no JSON.
- **Time windows:** Use `--since` with epoch seconds, a duration such as `30d`, or a date in `YYYY-MM-DD` form (00:00 UTC). `--window` accepts `sprint`, `month`, `quarter`, `half`, `year` or `all`. An unknown preset exits 1 and lists valid names. `--window all` and `--since 0` set no date cutoff. You can also use `--last 200`.
- **File scope:** `--path` limits history and HEAD line counts to the specified path. `--diff <base>` gives the default view for the changed files.

### Code Search (`skim search`)

In TypeScript, TSX and JavaScript, a function variable inside a block counts as a definition. It must have one name and a direct arrow function, function expression or generator function as its value. A plain local, destructured name, later assignment or wrapped value, such as `useCallback(...)` or a parenthesized function, does not qualify. Use `skim FILE --symbol NAME` to read the definition in one file. Skim prints a block for each match if the file has more than one.

A call inside that value has the named function or class around it as its holder, or has no holder. The variable itself is never the holder.

- **Scan engine** — `skim search NAME` reads the files at query time. There is no index, no build step, no cache and no git hook. Each query lists or counts every matching line. Every bound is a named constant, and each bound that fires prints a marker with exact counts. `skim search` records no analytics row.
- **Labelled view** — a bare identifier (`skim search launchWorker`) gives the definition first, with its line range. Each call follows, with its holder if it has one. Imports, strings, comments, text and partial matches are counted by role (`--all` lists them, `--full` prints the text of long sections). When a name has two or more definitions, a call line can show `(def N)`. N is the definition's name line. Every call match on that line must fit the one definition of the name in its own file. A plain call needs a free function and no import of that name. A `self`, `this` or `Self` call needs a method. This rule covers Rust, TypeScript, JavaScript, Python and Go only. In TypeScript, TSX and JavaScript, if the definition is a nested function or a function variable inside a block, the call must be inside that block. A direct function in TypeScript `declare global` has no such limit. Other calls stay not split. If any call line is assigned, the clash note counts assigned and other call lines, not individual calls. With none assigned, the note gives the definition count and states that no calls are split. Roles come from syntax, not from types.
- **Word view** — a quoted argument with several words (`skim search "temporal staleness check"`) lists the files that hold all the words first. Rank order is file kind (source, test, docs, changelog, generated), then the most query words in one definition name (two or more), then a file name that holds a query word, then count. The name test ignores case and matches whole tokens in the file stem or definition name. Each file shows its best such definition first. If no listed line shows the full name, a pointer does: `def PATH:FIRST-LAST: NAME`. With `--json`, the file has the same definition in `definition`. Fields, enum variants, modules, C and C++ functions, Python variables and Go type aliases do not count. A file that skim does not parse gets no higher place. The view lists 10 files by default (`--limit N` lists more). If fewer than 3 files hold all the words, files with fewer words follow. The `called:` block also lists, by name, callable definitions that the listed source files call when the definition name holds a query word. Each definition appears once, with its source range and first caller. Skim skips definitions in listed files and function variables inside blocks. The block uses only files already parsed; it does not resolve imports or calls. Bounds give exact counts and a remedy.
- **Flags in the rg style** — `-i`, `-S` (smart case), `-w`, `-F`, `-E` (regex), `-g GLOB` and `-t TYPE` (repeat them; a leading `!` leaves files out), `-l` (paths), `-c` (counts per file), `-C N` (context lines), plus `--all`, `--full`, `--json`, `--limit N`, `--offset N` and `--root DIR`. Short boolean flags can join (`-iwF`). The pattern is a literal and is case sensitive by default. The flag set is closed: an unknown flag exits 2, and `skim search` starts no other program. `-l` and `-c` print in path order. `-C`, `--all` and `--full` apply to the labelled view only: the word view exits 2 with them.
- **Universe** — every tracked text file, plus the untracked files that the ignore files allow. There is no language list and no file cap. A file that is binary, not UTF-8, above 5 MiB, unreadable, missing, a link, or outside the root is not read. It is counted with its reason in the last line of the output (`total: …; N files searched, M left out`).
- **Limit while a query runs** — a query checks each folder before it reads the files in it. A folder that another process replaces with a link while a query runs can make the query read outside the root. `rg` and `grep` have the same limit. Do not change the work tree while a query runs.
- **Hidden and secret-bearing files** — tracked hidden files and tracked files that may hold secrets (`.env`, key files) are searched and listed like other tracked files. `--def` prints whole definition bodies from these files, up to its limits. Use `-g '!NAME'` to leave one out. A later release can change this default to leave such files out; the rule sits in one function (`sensitive_admission`) and one constant (`SENSITIVE_PATH_POLICY`) in `crates/rskim/src/cmd/search/universe.rs`. Untracked hidden files are not searched.
- **Root** — without `--root`, the root is the repository that holds the current folder. The lookup stops at `GIT_CEILING_DIRECTORIES` and never takes the home folder or `/` as the root. It adopts a repository above the current folder only when you own its `.git` entry, as git does by default; otherwise it searches the current folder only and prints a note. When `GIT_CEILING_DIRECTORIES` has more than 64 entries, the lookup reads the first 64, does not go up, and prints a note with the number of entries dropped. Outside a repository, only the current folder is searched. A subfolder given with `--root` limits the search to that subtree; the same rules and notes apply to it, and its tracked hidden and ignored files are searched.
- **Output and exit codes** — `--json` prints one compact object on one line (an error is `{"error":"…"}`). `--limit N` and `--offset N` page the files in rank order. Exit codes: `0` a line matched, `1` no match, `2` an error (an unknown or removed flag, a bad value, an invalid regex, a bad `--root`, a git index or repository state that cannot be read), and `141` on unix when the reader of stdout stops.
- **Old search data** — skim 2.x built an index and installed git hooks. `skim init` and `skim init --uninstall` remove the old hook block and keep every other line of the hook files. `skim init` needs an installed agent and changes nothing without one; `skim init --uninstall` removes the block with no agent, but it removes skim completely. A hook that cannot be read gets its own note and the other hooks are still cleaned. `skim --clear-cache` removes the old index data under the cache folder, including the journal and temp files that a crash left, and prints a note with the count of every entry it leaves in place. It does not enter a folder that another user owns. `skim doctor` reports both as advisory lines, and says so when it cannot read a hook or the old index folder. A query never deletes a file.
- **Removed flags** — each exits 2 with a message that names the replacement, and prints nothing on stdout. `--ast`: use ast-grep. `--hot`, `--cold`, `--risky` and `--blast-radius`: use `skim heatmap`. `--phrase` and `--near`: use `-F 'exact words'` or `-E`. `--lang`: use `-t TYPE`. `-j`: use `--json`. `--weights`, `--build`, `--rebuild`, `--update`, `--stats`, `--install-hooks` and `--remove-hooks` have no replacement, because there is no index.

#### Definition text (`--def`)

Use `skim search NAME --def` to read a definition in the search result. The query must be a bare identifier. Skim prints the body after `def PATH:FIRST-LAST:` only if it finds exactly one definition and labels every file with a match. It must also stay within the parse budget. If skim cannot print the body, it keeps the usual result and exit code, and adds one note on stderr. If a function variable adds a second definition in a different file, use `-g FILE` to select one definition.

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

`--def` exits 2 with `-l`, `-c`, `-E`, `-F`, `--offset`, a word-view query, or any other pattern that is not a bare identifier. Text output leaves stdout empty on these errors. With `--json`, stdout holds one error object.

#### Agent trial

This trial compares `skim search` with three code search tools for agents. Each run gives one question to an LLM sub-agent (Claude Sonnet), with one search tool and a file read tool. Each task ran 3 times for each tool: 4 lookup tasks, 8 multi-site tasks, 2 same-name tasks and 2 pattern tasks, on one Rust repository and two TypeScript repositories. A scorer compares each answer with a hand-checked answer key, and the pattern class is for information only. The trial ran from 2026-11-14 to 2026-11-17. The re-check ran only the skim arm again, on the lookup and same-name classes, with the search changes of this release, on 2026-11-18, with the same prompts, repository versions and scorer.

Median calls counts the search calls in the wrapper log of each run; file reads are not in that log. Median tokens is the size of the last model turn above the fixed prompt, so it is a lower bound of the real cost. The prompt showed the subcommand word, so some skim calls typed it twice; each such call exits 2 and the agent calls again. These calls are in the skim counts: lookup 14 of 35 calls (trial) and 7 of 23 (re-check), same name 4 of 11 (trial) and 4 of 10 (re-check). Without them, the skim median calls is 1.0 in lookup and in same name, in both runs.

| Class | Run | Tool (version) | Right | Median calls | Median tokens (lower bound) |
|---|---|---|---:|---:|---:|
| Lookup | re-check | skim (this release) | 10/12 | 2.0 | 3,768 |
| Lookup | trial | skim 3.0.0 pre-release | 9/12 | 2.0 | 3,548 |
| Lookup | trial | ast-grep 0.51.2 | 10/12 | 3.0 | 8,447 |
| Lookup | trial | Semble 0.7.3 | 6/12 | 1.0 | 3,634 |
| Lookup | trial | Serena 2.1.0 | 9/12 | 1.5 | 5,724 |
| Multi-site | trial | skim 3.0.0 pre-release | 24/24 | 1.0 | 2,596 |
| Multi-site | trial | ast-grep 0.51.2 | 19/24 | 2.5 | 7,018 |
| Multi-site | trial | Semble 0.7.3 | 7/24 | 4.0 | 22,218 |
| Multi-site | trial | Serena 2.1.0 | 18/24 | 1.5 | 5,240 |
| Same name | re-check | skim (this release) | 6/6 | 2.0 | 3,504 |
| Same name | trial | skim 3.0.0 pre-release | 6/6 | 2.0 | 3,176 |
| Same name | trial | ast-grep 0.51.2 | 5/6 | 2.5 | 12,886 |
| Same name | trial | Semble 0.7.3 | 1/6 | 4.5 | 29,623 |
| Same name | trial | Serena 2.1.0 | 6/6 | 1.0 | 3,948 |
| Pattern (info) | trial | skim 3.0.0 pre-release | 6/6 | 3.0 | 7,342 |
| Pattern (info) | trial | ast-grep 0.51.2 | 6/6 | 3.0 | 7,168 |
| Pattern (info) | trial | Semble 0.7.3 | 3/6 | 7.5 | 96,104 |
| Pattern (info) | trial | Serena 2.1.0 | 6/6 | 1.5 | 8,536 |

skim loses in these cells: lookup right answers in the trial (9 against 10 for ast-grep), median calls in lookup (against Semble and Serena), in same name and in pattern (against Serena), lookup tokens in the re-check (against Semble), and pattern tokens (against ast-grep).

### Code Graph (`skim graph`)

Use `skim graph` to trace calls and uses by name or find static import cycles. Each query reads the current files. It starts no other program, writes no file and records no analytics row.

```text
skim graph callers NAME [--depth N] [--limit N] [--offset N] [--json] [--root DIR]
skim graph impact NAME|PATH [--depth N] [--limit N] [--offset N] [--json] [--root DIR]
skim graph path A B [--json] [--root DIR]
skim graph cycles [--json] [--root DIR]
```

For names, use bare identifiers of at most 256 bytes. Omit `!` from macro names. Use `--` to end flags.

#### Callers

`callers NAME` lists calls of `NAME` at hop 1. At later hops it lists calls of the named functions that contain those calls. It marks back edges instead of expanding them again. Constructor calls count as calls. Language families stay separate, as do the function and macro namespaces.

The default depth is 1. Set `--depth N` from 1 to 3. The default page lists up to 100 edges across the hops. Set `--limit N` from 1 to 1,000,000. Set `--offset N` from 0 to 4,294,967,295. Page cuts do not change `complete`. JSON includes only nodes for the edges on that page.

An `assigned` edge points to the one same-file definition when the call shape and import rules permit it. In TypeScript, TSX and JavaScript, if the definition is a nested function or a function variable inside a block, the call must be inside that block. A direct function in TypeScript `declare global` has no such limit. Other edges are `name_only`. Every edge between files is `name_only`. Skim does not resolve imports or types.

#### Impact by name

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

#### Impact by file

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

#### Path

`path A B` prints one shortest chain from A to B within three hops of the call walk. A and B must differ. The walk starts at calls of B in each family and namespace, and matches A by the holder name in the same family. If two chains have the same length, compare their sequences of `(path, line)` pairs from A. Skim prints the first chain in that order. If any hop is `name_only`, the chain is `name_only`.

If no chain starts at A and A names a function variable inside a block, Skim exits 1 and prints a notice. Look for its calls under the named function or class around it, or at file scope. JSON includes the notice in `notices`.

Skim counts the other shortest chains but does not list them. The count cap is 32 chains total. Above that cap, the text says `at least 31` other shortest chains. In JSON, `other_chains` is 31 and `other_chains_capped` is `true`. The cap does not change `complete`. The `--depth`, `--limit` and `--offset` flags apply only to `callers` and `impact`.

#### Import cycles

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

#### Scope and completeness

The graph uses the same file universe and root rules as [search](#code-search-skim-search). Keep the work tree unchanged during a query. With `--root DIR` on a subfolder, the answer covers only that subtree. The file extension must identify a language with a call grammar. Cycles also applies its language filter before any read. Skim does not read other candidates for the graph. Tracked hidden and secret-bearing files follow the same rule as other tracked files. Their call and use lines can print. Skim skips untracked hidden files. It counts universe left-out files separately.

Skim uses a 32-file parse window and merges results in path order. Callers and path keep at most 786,432 edge and task records. Impact keeps at most 823,296 records, with an extra allowance for references and imports. A per-file call bound leaves that file unparsed. The total call bound cuts that file and all later parse jobs.

The per-file and total use bounds drop only references and imports. Skim keeps the file's calls. A later file can use any allowance that remains.
The impact walk gives hop-one calls priority over references and imports. Page order does not change.
Files that lose use rows count in `parse.files`, not `parse.unparsed`. The notice and `bounds.class_a` give their counts under `use_cap` or `use_edge_cap`.

Read `complete` in JSON or on the last line of the text result. For call and use queries, it refers to the graph by name, not to resolved calls. It does not promise that a page shows all edges.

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

#### Output and exit codes

`--json` prints one object on one line with `version: 1`, `op` and `complete`. A path result includes `chain`, `chain_name_only`, `other_chains` and `other_chains_capped`. Skim reports errors with the `skim graph:` prefix on stderr. If Skim cannot start a query, `--json` also gives `{"error":"…"}` on stdout.

| Code | Result |
|---:|---|
| `0` | Skim found a call, chain, use or import cycle, or printed help. Check `complete` even if Skim found a result. |
| `1` | Skim found no call, chain, use or import cycle. If `complete` is true, Skim gives a no-result note. If it is false, Skim gives an unconditional notice. |
| `2` | Usage error, invalid root, unreadable repository, or Skim cannot write the result. |
| `141` | The stdout pipe closed (Unix). |

A closed stderr pipe does not change the exit code. To read a file named `graph`, use `skim ./graph`.

### LLM Proxy (`skim proxy`)

The proxy and its compression layer are on hold.
Version 3.12.0 is the last release with `skim proxy` in its prebuilt binaries.
For later versions, the binaries from GitHub Releases, npm, and Homebrew do not include the proxy.
If you set an agent to use `skim proxy`, remove that setting before you upgrade.
Source builds with `--features proxy` are for development only.

- The HTTP/1.1 reverse proxy runs on loopback between your agent and the LLM API.
- **Lossless-only egress guarantee** — all compression on the proxy path is information-preserving:
  - JSON minification (structural whitespace removal; value-equivalent, dup-key-safe)
  - Log deduplication with ×N counts and timestamp min–max ranges (all unique content preserved)
  - Code blocks always pass through byte-identical (no tree-sitter rewriting on the egress path)
- **Two policy tiers**: `LosslessOnly` (byte-exact passthrough for subscription/Bearer auth) and
  `Default` (lossless re-encoding allowed for API key auth)
- Per-engine runtime certification gate — every engine must prove value-equivalence before the
  modified bytes leave the proxy; fail-open to byte-identical passthrough on any uncertainty
- `SKIM_PASSTHROUGH=1` substitutes the identity pipeline, so no proxy-side compression is applied (the proxy builds its own pipeline and does not go through the subcommand passthrough gate, whose exceptions are listed under **Common options** below); `--port` / `--bind` configure the listener

### Intelligence
- `skim discover` measures possible token savings from stored Read and Bash results. The default report shows command labels, not command text or file paths.
- `skim learn` detects CLI error-retry patterns and generates correction rules
- Output guardrail ensures compressed output is never larger than the original

## Installation

### Try it (no install required)

```bash
npx rskim file.ts
```

### Install globally (recommended for regular use)

```bash
# Via Homebrew (macOS/Linux)
# Homebrew 7 loads a formula from a third-party tap only after you trust it.
# An older Homebrew has no `brew trust` command. Skip that line there.
brew trust --formula dean0x/tap/skim
brew install dean0x/tap/skim

# Via npm
npm install -g rskim

# Via Cargo
cargo install rskim
```

> **Note**: Use `npx` for trying it out. For regular use, install globally to avoid npx overhead (~100-500ms per invocation).

### From Source

```bash
git clone https://github.com/dean0x/skim.git
cd skim
cargo build --release
# Binary at target/release/skim
```

## Quick Start

```bash
# Try it with npx (no install)
npx rskim src/app.ts

# Or install globally for better performance
npm install -g rskim

# Extract structure from single file (auto-detects language)
skim src/app.ts

# Process entire directory recursively (auto-detects all languages)
skim src/

# Process current directory
skim .

# Process multiple files with glob patterns
skim 'src/**/*.ts'

# Process all TypeScript files with custom parallelism
skim '*.{js,ts}' --jobs 4

# Several files print in command-line order, each after a `// path` header.
# A glob or directory is sorted inside its own argument.
# Direct lists keep the first match by path text. `z.ts` and `./z.ts` count as two paths.
# Rewritten `cat`, `head`, and `tail` keep repeated operands.
skim src/b.ts 'lib/*.ts' src/a.ts

# Get only function signatures from multiple files
skim 'src/*.ts' --mode signatures --no-header

# Extract type definitions
skim src/types.ts --mode types

# Print the raw source lines of one declaration, not the whole file
skim src/app.ts --symbol parseConfig
skim src/lib.rs --symbol Point::norm   # only norm inside the impl of Point

# Print one Markdown section and its subsections
skim FILE.md --symbol "Heading"

# Extract markdown headers (H1-H3 for structure, H1-H6 for signatures/types)
skim README.md --mode structure

# Pipe to other tools
skim src/app.ts | bat -l typescript

# Read from stdin (--language recommended; shebang auto-detected, else raw text within the default bound)
cat app.ts | skim - --language=typescript

# Override language detection for unusual file extensions
skim weird.inc --language=typescript

# Clear the parser cache and old search index data
skim --clear-cache

# Disable caching for pure transformation
skim file.ts --no-cache

# Show token reduction statistics
skim file.ts --show-stats
```

## Usage

```bash
# Basic usage (auto-detects language)
skim file.ts                    # Single file
skim src/                       # Directory (recursive)
skim 'src/**/*.ts'             # Glob pattern

# With options
skim file.ts --mode signatures  # Different mode
skim src/ --jobs 8             # Parallel processing
skim - --language typescript   # Stdin (recommended; shebang auto-detected)
```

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

**Common options:**
- `-m, --mode` - Transformation mode: `structure` (default starting mode), `signatures`, `types`, `full`, `minimal`, `pseudo`
- `-l, --language` - Override auto-detection (recommended for stdin; else skim tries a shebang, then raw text within the default bound)
- `-j, --jobs` - Parallel processing threads (default: CPU cores)
- `-n, --line-numbers` - Annotate output with original source line numbers (prefix `{line}\t{content}`)
- `--max-lines N` - Emit at most N lines total; when content is elided, one slot goes to the elision marker. One documented exception at `N=1`: 1 content line **plus** the marker (2 lines), because spending the only slot on the marker returns a view containing no code, and dropping the marker to fit is silent loss
- `--last-lines N` - Emit at most N lines from the tail; when content is elided, one slot goes to the elision marker. The same `N=1` exception applies — the carve-out is a property of the bound, not of the direction
- `--tokens N` - One budget covers the whole output of a run, including headers, line numbers and markers
- `--symbol NAME` - Print the raw source lines of a named declaration or Markdown section in one file. `Type::name` or `Type.name` selects a declaration inside one container. If two or more declarations have the name, skim prints all of them, each after a header line. One stderr notice states how many lines skim did not show. `--max-lines`, `--last-lines` and `--line-numbers` apply to the selected lines. Exit code 1: no declaration or heading has the name. Exit code 2: the command is not a symbol read (stdin, two or more files, a glob, a directory, an empty name, `--tokens`, or a `--mode` other than `full`). Exit code 3: JSON, YAML, TOML, a file with no detected language, or Markdown at the nesting limit. Known limits: raw source only. Skim cannot find functions in C and C++ files because their names are inside the declarator. The range does not include attributes, doc comments or decorators above a declaration. See the [usage guide](docs/usage.md#symbol-read).
- `--passthrough` - Bypass compression and exec the real tool with raw argv (equivalent to `SKIM_PASSTHROUGH=1`). **Not universal:** `env`/`printenv` keep credential redaction regardless of passthrough state, and `cargo test`, `cargo nextest`, `cargo audit`, `dotnet`, `go` and `swift` without more arguments first read stdin when it is a pipe, a file or `/dev/null` — as in most agent harnesses, CI jobs and pipelines. If stdin has text, skim prints that text and does not start the tool. If stdin is empty, skim starts the command that you typed and prints its raw output. The build tools (`cargo build`, `check`, `clippy` and `fmt`, `make`, `gradle`, `mvn`, `tsc`) always honor it
- `--debug` - Enable raw-fallback diagnostic banners on stderr (loss-bearing elision markers are always emitted regardless)
- `--no-cache` - Disable caching
- `--show-stats` - Show token reduction stats
- `--disable-analytics` - Disable analytics recording

📖 **[Full Usage Guide →](docs/usage.md)**

### Read a Markdown section

Use `skim FILE.md --symbol "Heading"`. Use the heading text without its `#` marks or underline. Skim trims space at each end and matches case exactly. It prints the source from the heading line to just before the next heading of the same or a higher level. If none follows, it prints to the end of the file. The section keeps its subsections, blank lines before the next heading, and original line ends.

If two or more headings have the same name, skim prints separate `(k of n)` blocks. Each block header shows the path as given. The heading label uses quotes and escapes and has at most 120 source characters. A successful read prints a notice on stderr. If the heading walk stops at its limit, the notice or error reports the stop.

If no heading has the name, skim exits 1 and lists up to ten heading names after a complete walk. At the Markdown nesting limit, skim exits 3 without file text. Omit `--symbol` or use `--max-lines` instead.

Headings inside block quotes and list items count as headings. A Markdown file with only CR line ends reads as one line.

### Default single-input limit

With no `--mode`, `--max-lines`, `--last-lines`, `--tokens` or `--symbol`, `skim FILE` and `skim -` start with structure.
Stdout plus its view notice stays strictly below **29,000 characters** (Unicode scalar values, not bytes).
The count includes source line numbers, the elision marker and the final LF of the view.
If raw text fits and skim serves it unchanged, skim keeps its final byte.
The bound applies to every output destination: terminals, pipes and file redirects.
Skim tries **structure → signatures → types** and serves the first non-empty view that fits, with one choice. When signatures fits, skim also tries types, and serves types when types fits and keeps more declarations (type definitions against signatures). A tie keeps signatures.
JSON, YAML and TOML keep their structure view instead of this step-down.

If no view fits, skim cuts the last non-empty view on whole lines.
Raw text cuts treat LF, CRLF and lone CR as line ends. The cut keeps the original bytes of the retained text.
The last stdout line counts hidden lines. One stderr notice names the served mode, the limit and any cut. Skim writes it before the view.
For transformed cuts, the marker counts hidden source lines only if the source map is complete and the source has no lone CR.
Otherwise, it counts hidden view lines.
Explicit `--max-lines` and `--last-lines` use LF as the line separator, like `head` and `tail`.
A warm cache read keeps the cold read's output and notice.

Use `--symbol NAME` for a declaration or Markdown section in one file.
Use `--max-lines N` for a line limit on files or stdin.
Use a typed `--mode`, such as `--mode structure`, to keep that mode without the character bound.
Use `SKIM_PASSTHROUGH=1` for raw file or stdin output.
With this setting, `skim -` and `skim log` copy stdin bytes unchanged, even if the input is not valid UTF-8.
Limits in other agents are not known.
Optional `--show-stats` and `SKIM_DEBUG` lines are outside the count.

### Default multi-file limit

The same limit covers a directory, a glob or an explicit list of files as one run.
A directory or glob with one match, or a list that resolves to one path, still uses the run limit.
The limit counts all stdout and the view notice. This includes headers, line numbers, markers and the final LF.
File errors, warnings, the `Processed` summary, `--show-stats` and `SKIM_DEBUG` do not count.

Skim first tries structure, then signatures, then types for the run. When signatures fits, the run also tries types and serves the view that keeps more declarations over all its files.
If no view fits, skim cuts whole lines and can omit trailing files in command-line order.
Skim uses spare space to give each cut file one more line if it fits, then adds more lines in run order.
Each cut marker counts hidden view lines. The last stdout line counts omitted files, even with `--no-header`.
One stderr notice describes any change to the default view.

With `--no-header`, skim adds an LF between file bodies if the previous body does not end with LF.
This applies to all views, and both run budgets count the separator. Raw passthrough does not add separators.

Use `--tokens N`, a typed `--mode`, or fewer files for more content.
Use `SKIM_PASSTHROUGH=1` or `--passthrough` for raw output.
Typed modes, `--max-lines`, `--last-lines`, `--tokens` and `--symbol` do not use the default character limit.
`--max-lines` and `--last-lines` apply per file. Hook file rewrites select a mode or a line limit.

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

## Transformation Modes

Skim offers six modes with different levels of aggressiveness:

| Mode       | Reduction | What's Kept                              | Use Case                   |
|------------|-----------|------------------------------------------|----------------------------|
| Full       | 0%        | Everything (original source)             | Testing/comparison         |
| Minimal    | 1.7% †    | All code, doc comments                   | Light cleanup              |
| Pseudo     | 2.0% †    | Logic flow, names, values, return types; parameter types preserved for TypeScript and Rust, as are its interface / type-literal member annotations | LLM context with logic     |
| Structure  | 60-80% ‡  | Signatures, types, classes, imports      | Understanding architecture |
| Signatures | 85-92%    | Only callable signatures                 | API documentation          |
| Types      | 90-95%    | Only type definitions                    | Type system analysis       |

† **Measured (2026-12-23).** The files are 2,468 tracked code files in five projects, mostly TypeScript and Rust. The values are the saving over all tokens (cl100k), with the notice line included: 2.0% for pseudo and 1.7% for minimal. The median file saves 0%. For 60% of the files the pseudo view is not smaller, so skim shows the raw file. The saving depends on the language and on the comments between functions. No CI gate defends these values.

‡ **Measured basis: 60.3%.** Structure mode's only measured figure is the 60.3% in the reduction table at the top of this README and in the Real-World Token Reduction table under Performance — both on the same production TypeScript codebase. The range on this row is stated wide enough to contain it. No CI gate defends the range either way: the only reduction ratio any test asserts is `> 0.30`, on the JSON and YAML structure-mode fixtures.

```bash
skim file.ts --mode structure   # Explicit structure; no default character bound
skim file.ts --mode pseudo      # Pseudocode (preserves return types, parameter types for TS/Rust; strips decorators)
skim file.ts --mode signatures  # More aggressive
skim file.ts --mode types       # Most aggressive
skim file.ts --mode full        # No transformation
```

**Note on JSON/YAML/TOML files:** JSON, YAML, and TOML always use structure extraction regardless of mode. Since they are data (not code), there are no "signatures" or "types" to extract—only structure. All modes produce identical output for these file types.

📖 **[Detailed Mode Guide →](docs/modes.md)**

## Supported Languages

| Language   | Status | Extensions         | Notes                           |
|------------|--------|--------------------|---------------------------------|
| TypeScript | ✅     | `.ts`, `.tsx`      | Excellent grammar               |
| JavaScript | ✅     | `.js`, `.jsx`      | Full ES2024 support             |
| Python     | ✅     | `.py`, `.pyi`      | Complete coverage               |
| Rust       | ✅     | `.rs`              | Up-to-date grammar              |
| Go         | ✅     | `.go`              | Stable                          |
| Java       | ✅     | `.java`            | Good coverage                   |
| C          | ✅     | `.c`, `.h`         | Full C11 support                |
| C++        | ✅     | `.cpp`, `.hpp`, `.cc`, `.hh`, `.cxx`, `.hxx` | C++20 support |
| Markdown   | ✅     | `.md`, `.markdown` | Header extraction               |
| JSON       | ✅     | `.json`            | Structure extraction (serde)    |
| YAML       | ✅     | `.yaml`, `.yml`    | Multi-document support (serde)  |
| TOML       | ✅     | `.toml`            | Structure extraction (toml)     |
| C#         | ✅     | `.cs`              | Full grammar, structs/interfaces|
| Ruby       | ✅     | `.rb`              | Classes, modules, methods       |
| SQL        | ✅     | `.sql`             | DDL/DML via tree-sitter-sequel  |
| Kotlin     | ✅     | `.kt`, `.kts`      | Data classes, coroutines, sealed classes |
| Swift      | ✅     | `.swift`           | Protocols, generics, SwiftUI structs |
| Bash       | ✅     | `.sh`, `.bash`     | Functions + shebang auto-detect; also `#!/bin/sh`, `zsh`, `ksh` |

## Examples

### TypeScript

```typescript
// Input
class UserService {
    async findUser(id: string): Promise<User> {
        const user = await db.users.findOne({ id });
        if (!user) throw new NotFoundError();
        return user;
    }
}

// Output (structure mode)
class UserService {
    async findUser(id: string): Promise<User> { /* ... */ }
}
```

### Python

```python
# Input
def process_data(items: List[Item]) -> Dict[str, Any]:
    """Process items and return statistics"""
    results = {}
    for item in items:
        results[item.id] = calculate_metrics(item)
    return results

# Output (structure mode)
def process_data(items: List[Item]) -> Dict[str, Any]: { /* ... */ }
```

### JSON

```json
// Input
{
  "user": {
    "profile": {
      "name": "Jane Smith",
      "age": 28,
      "tags": ["admin", "verified"]
    },
    "settings": {
      "theme": "dark",
      "notifications": true
    }
  },
  "items": [
    {"id": 1, "price": 100},
    {"id": 2, "price": 200}
  ]
}

// Output (structure mode)
{
  user: {
    profile: {
      name,
      age,
      tags
    },
    settings: {
      theme,
      notifications
    }
  },
  items: {
    id,
    price
  }
}
```

### YAML (Multi-Document)

```yaml
# Input (Kubernetes manifests)
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: app-config
data:
  database_url: postgres://localhost:5432
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: web-app
spec:
  replicas: 3

# Output (structure mode)
apiVersion
kind
metadata:
  name
data:
  database_url
---
apiVersion
kind
metadata:
  name
spec:
  replicas
```

📖 **[More Examples (All Languages) →](docs/examples.md)**

## Use Cases

### LLM Context Optimization

Reduce codebase size by 60-90% to fit in LLM context windows:

```bash
skim src/ --no-header | llm "Analyze this codebase"
skim src/app.ts | llm "Review this architecture"
```

### API Documentation

Extract function signatures for documentation:

```bash
skim src/ --mode signatures > api-docs.txt
skim 'lib/**/*.py' --mode signatures > python-api.txt
```

### Type System Analysis

Focus on type definitions and interfaces:

```bash
skim src/ --mode types --no-header
skim 'src/**/*.ts' --mode types
```

### Code Navigation

Quick overview without implementation details:

```bash
skim large-file.py | less
skim src/auth/ | less
```

📖 **[10 Detailed Use Cases →](docs/use-cases.md)**

## Caching

**Caching is enabled by default** for 40-50x faster repeated processing.

### Performance Impact

| Scenario | Time | Speedup |
|----------|------|---------|
| First run (no cache) | 244ms | 1.0x |
| **Second run (cached)** | **5ms** | **48.8x faster!** |

### Cache Management

```bash
ls ~/.cache/skim/           # View cache
skim --clear-cache          # Clear the parser cache and old search index data
skim file.ts --no-cache     # Disable for one run
```

**How it works:**
- Cache key: SHA-256 of the canonical path, source digest, mode, options, and schema version
- A change to the file bytes selects a different cache entry.
- Platform-specific cache directory

**When to disable caching:**
- One-time LLM transformations
- Stdin processing
- Disk-constrained environments

📖 **[Caching Internals →](docs/caching.md)**

## Token Counting

See exactly how much context you're saving with `--show-stats`:

```bash
skim file.ts --show-stats
# [skim] 1,000 tokens → 200 tokens (80.0% reduction)

skim 'src/**/*.ts' --show-stats
# [skim] 15,000 tokens → 3,000 tokens (80.0% reduction) across 50 file(s)
```

Uses OpenAI's tiktoken (cl100k_base for GPT-3.5/GPT-4). Output to stderr for clean piping.

## Analytics

Skim records token counts in a local SQLite database. By default, `skim stats` shows the token analytics dashboard with a summary, breakdowns by category, language, mode and command, and cost estimates. By Command merges rows with the same label and shows the top 15 by tokens saved. If more than 10,000 labels match, use `--ledger` or `--format json` instead.

```bash
skim stats                       # Show the all-time dashboard
skim stats --since 7d            # Last 7 days
skim stats --ledger              # Show the all-time net token ledger
skim stats --detail command      # Show the ledger with up to 25 command rows
skim stats --format json         # One line with version: 1
skim stats --verbose             # Show the extended dashboard, then the ledger
skim stats --clear               # Delete all analytics data
```

Do not use `--clear` with `--since`, `--detail`, `--format` or `--ledger`.

Use `--ledger` to show the net token ledger of 30 lines or fewer. It shows tokens saved and lost, expansions, and passthrough rows. Use `--detail command`, `--detail project` or `--detail session` to show the ledger with up to 25 rows in that section. The JSON output adds `ledger` and `counts` and omits `by_original_cmd`. The ledger also shows the token size of the built-in guidance and an estimate across recorded sessions.

The ledger counts a `head`-style or `tail`-style read against the requested lines. This applies to `--mode=full` with `--max-lines` or `--last-lines` and no `--tokens` budget. Older full-mode rows without a known basis do not count toward the net. The dashboard and `--show-stats` use the whole input.

Only `skim stats --clear` writes to the database; other views open it read-only, create no file and delete no row. Stats shows no data if it finds no database, a zero-byte file with no sidecars, or a WAL file without an SHM file. If a closed WAL snapshot changes, stats retries the read. If all attempts fail or the database stays locked, stats exits 1 with one error line. If a text view reads an invalid row type or token value, stats exits 1 with one error line and no report. An unknown flag or invalid value exits 1 with a usage line on stderr.

**Environment variables:**

| Variable | Description |
|----------|-------------|
| `SKIM_DEBUG` | Set to `1` (or use `--debug`) to enable raw-fallback diagnostic banners on stderr; loss-bearing elision markers are always emitted regardless of this setting (ADR-011) |
| `SKIM_DISABLE_ANALYTICS` | Set to `1`, `true`, or `yes` to disable recording |
| `SKIM_INPUT_COST_PER_MTOK` | Override $/MTok for cost estimates (default: 3.0) |
| `SKIM_ANALYTICS_DB` | Override analytics database path |
| `SKIM_DEPTH` | Set by skim. Do not set it yourself. It counts the skim processes in one chain of starts. When the count is more than 32, skim prints one error line and exits with status 126 |

Skim records analytics in the background. The recorder checks for rows older than 90 days and deletes them at most once per day.

## Security

Skim includes built-in DoS protections:

- **Max recursion depth**: 500 levels
- **Max input size**: 50MB per file
- **Max AST nodes**: 100,000 nodes
- **Markdown nesting limit**: Skim prints the file unchanged at the limit. Output limits still apply.
- **Path traversal protection**: Rejects malicious paths
- **No code execution**: Only parses, never runs code

📖 **[Security Details & Best Practices →](docs/security.md)**
🔒 **[Vulnerability Disclosure →](SECURITY.md)**

## Architecture

Skim uses a clean, streaming architecture:

```
Language Detection → tree-sitter Parser → Transformation → Streaming Output
```

**Design principles:**
- **Streaming-first**: Output to stdout, no intermediate files
- **Zero-copy**: Uses `&str` slices to minimize allocations
- **Error-tolerant**: Handles incomplete/broken code gracefully
- **Type-safe**: Explicit error handling, no panics

📖 **[Architecture Deep Dive →](docs/architecture.md)**

## Performance

**Target**: <50ms for 1000-line files ✅ **Exceeded** (14.6ms for 3000-line files)

### Benchmark Results

| File Size | Lines | Time   | Speed      |
|-----------|-------|--------|------------|
| Small     | 300   | 1.3ms  | 4.3µs/line |
| Medium    | 1500  | 6.4ms  | 4.3µs/line |
| **Large** | **3000** | **14.6ms** | **4.9µs/line** |

### Real-World Token Reduction

**Production TypeScript Codebase:**

| Mode       | Tokens | Reduction | LLM Context Multiplier |
|------------|--------|-----------|------------------------|
| Full       | 63,198 | 0%        | 1.0x                   |
| **Structure**  | **25,119** | **60.3%** | **2.5x more code**     |
| **Signatures** | **7,328**  | **88.4%** | **8.6x more code**     |
| **Types**      | **5,181**  | **91.8%** | **12.2x more code**    |

📖 **[Full Performance Benchmarks →](docs/performance.md)**

## Development

### Quick Start

```bash
# Build and test
cargo build --release
cargo test --all-features

# Lint
cargo clippy -- -D warnings
cargo fmt -- --check

# Benchmark
cargo bench
```

### Adding New Languages

~30 minutes per language:

1. Add tree-sitter grammar to `Cargo.toml`
2. Update `Language` enum in `src/types.rs`
3. Add file extension mapping
4. Add test fixtures
5. Run tests

📖 **[Development Guide →](docs/development.md)**

## Project Status

**Current**: v3.15.0 — Stable

✅ **Core — Code Reading (18 languages):**
- TypeScript/JavaScript/Python/Rust/Go/Java/C/C++/C#/Ruby/SQL/Kotlin/Swift/Bash/Markdown/JSON/YAML/TOML
- 6 transformation modes: structure, signatures, types, minimal, pseudo, full
- Token budget (`--tokens N`), max lines (`--max-lines N`), last lines (`--last-lines N`)
- Multi-file glob support, parallel processing, caching (40-50x speedup)

✅ **Command Output Compression:**
- Test runners: cargo test, pytest, vitest/jest, go test
- Build tools: cargo build, cargo clippy, make, tsc
- Git: status, diff, log
- File tools: find, ls, tree, grep, rg
- Log: JSON structured + plaintext dedup, debug filtering, stack trace collapsing
- Infra: gh, aws, curl, dig, nslookup, wget, docker, kubectl, terraform
- Database: psql, mysql, sqlite3
- Three-tier degradation: Structured → Regex → Passthrough

✅ **Agent Integration:**
- `skim init` — the hook and instructions for Claude Code; instructions for Cursor, Codex, Gemini, Copilot and Crush. See [Agent Guidance](#agent-guidance-skim-init) for files, scope and refresh commands
- Guidance-only agents: Kiro, Roo Code, Cline, Augment and Windsurf
- Optional init features: `--permissions` at a terminal, `--wrappers` for PATH wrappers, and `--dev` for dev-pinned hooks
- `skim doctor` checks the installation. It reports which `skim` on `$PATH` wins, the hook state for each agent, wrapper targets and staleness relative to repo HEAD. It exits 0 when healthy and 1 on drift. A winner at a different path is advisory only if skim verifies identical file bytes and exact version and commit matches. If skim cannot verify the match, it reports drift.
  - A dev-pinned hook shows `⚠ … dev-pinned (binary commit <sha>)`. The line gives the pinned commit and the build commit. Use `skim doctor | grep dev-pinned` to check for a dev pin.
  - Doctor also reports PostToolUse hooks of other tools that can select Bash, in either scope or in `settings.local.json`. These notices do not change the exit code. Claude Code gives the model one PostToolUse result per call, so another hook can replace skim's output. Doctor does not check plugin hooks.
- `skim rewrite` — command rewriting engine with `--hook` mode

✅ **Analytics & Intelligence:**
- `skim heatmap` — git history risk analysis: a short ranked view, `--detail` sections, per-file cards and a token-bounded `--map`
- `skim stats` — token analytics dashboard with cost estimates, a net token ledger with `--ledger`, detail views and JSON
- `skim discover` — measured token savings from session results. Only `--detail files` shows Read paths, and only `--debug` shows session paths on stderr.
- `skim learn` — CLI error pattern detection and correction rules

✅ **Distribution:**
- cargo (`cargo install rskim`), npm (`npx rskim`), Homebrew (`brew trust --formula dean0x/tap/skim`, then `brew install dean0x/tap/skim`; an older Homebrew without `brew trust` skips that step)
- 14.6ms performance (3x under target)

See [CHANGELOG.md](CHANGELOG.md) for version history.

## Documentation

Comprehensive guides for all aspects of Skim:

- 📖 **[Usage Guide](docs/usage.md)** - Complete CLI reference and options
- 🎯 **[Transformation Modes](docs/modes.md)** - Detailed mode comparison and examples
- 💡 **[Examples](docs/examples.md)** - Language-specific transformation examples
- 🚀 **[Use Cases](docs/use-cases.md)** - 10 practical scenarios with commands
- ⚡ **[Caching](docs/caching.md)** - Caching internals and best practices
- 🔒 **[Security](docs/security.md)** - DoS protections and security best practices
- 🏗️ **[Architecture](docs/architecture.md)** - System design and technical details
- ⏱️ **[Performance](docs/performance.md)** - Benchmarks and optimization guide
- 🛠️ **[Development](docs/development.md)** - Contributing and adding languages

## Part of the AI Development Stack

| Tool | Role | What It Does |
|------|------|-------------|
| **Skim** | Context Optimization | Code-aware AST parsing across 18 languages, command rewriting, test/build/git output compression |
| **[DevFlow](https://github.com/dean0x/devflow)** | Quality Orchestration | 18 parallel reviewers, working memory, self-learning, composable plugin system |
| **[Autobeat](https://github.com/dean0x/autobeat)** | Agent Orchestration | Autonomous orchestration. Eval loops, multi-agent pipelines, DAG dependencies, crash-proof persistence |

Skim optimizes every byte of context. DevFlow enforces production-grade quality. Autobeat scales execution across agents. No other stack covers all three.

## Contributing

Contributions welcome! Please:

1. Check [issues](https://github.com/dean0x/skim/issues) for existing work
2. Open an issue to discuss major changes
3. Follow existing code style (`cargo fmt`, `cargo clippy`)
4. Add tests for new features
5. Update documentation

📖 **See [Development Guide](docs/development.md) for detailed instructions**

### Project Structure

```
skim/
├── crates/
│   ├── rskim-core/    # Core library (language-agnostic)
│   └── rskim/         # CLI binary (I/O layer)
├── tests/fixtures/    # Test files for each language
└── benches/           # Performance benchmarks (planned)
```

## License

MIT License - see [LICENSE](LICENSE) for details.

## Acknowledgments

- [tree-sitter](https://tree-sitter.github.io/) - Fast, incremental parsing library
- [clap](https://github.com/clap-rs/clap) - Command-line argument parsing
- [ripgrep](https://github.com/BurntSushi/ripgrep), [bat](https://github.com/sharkdp/bat), [fd](https://github.com/sharkdp/fd) - Inspiration for Rust CLI design

## Links

- **Website**: https://dean0x.github.io/x/skim/
- **Repository**: https://github.com/dean0x/skim
- **Issues**: https://github.com/dean0x/skim/issues
- **Crates.io**: https://crates.io/crates/rskim
- **npm**: https://www.npmjs.com/package/rskim

---

**Built with ❤️ in Rust**
