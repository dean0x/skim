# Hooks and agent setup

`skim init` sets up each agent that it finds. In Claude Code, it installs a hook that adds `skim` to supported commands. In every supported agent, it adds instructions for code reads and code search.

| Command | Result |
|---|---|
| `skim init` | Set up the agents on this computer |
| `skim init --agent cursor --project` | Set up Cursor in the current repository |
| `skim init --dry-run` | Show the changes and write nothing |
| `skim doctor` | Check the installation |
| `skim init --uninstall` | Remove skim from the agents |

An older Homebrew has no `brew trust` command. There, install skim with `brew install dean0x/tap/skim` only.
Use `npx rskim` to try skim. For regular use, install it, because `npx` adds about 100 to 500 ms to each call.

## Command rewriting
- Only the Claude Code hook changes commands. Other agents run commands as typed. Use `skim <tool>` or opt in to PATH wrappers with `skim init --wrappers`.
- `skim doctor` reports old hook entries in the global scope and the current project. It exits with code 1 and shows the `skim init --agent` command to remove the entries.
- If skim is missing or cannot start, your commands run as typed.
- PreToolUse hook rewrites `ls`, `gh run watch`, `cargo test`, `vitest`, `git diff` into skim equivalents
- `cat` of a code file is not rewritten, so the agent gets the exact bytes of the file. `cat` of declaration files only (`.d.ts`, `.pyi`) becomes a structure view (`skim types.d.ts --mode=structure`). `head` and `tail` on code files become direct skim reads. Skim writes a one-line stderr notice before the output when the view differs from the raw file, so an agent that sees only the start of a large output still sees it. `head -20 file.ts` becomes `skim file.ts --mode=full --max-lines 20` (verbatim lines; when the file is longer, one slot goes to the elision marker, so the bound is N lines *total* — with one documented exception at `N=1`, which emits 1 content line plus the marker), and `tail -5 file.ts` likewise with `--last-lines 5`; bare `head`/`tail` default to 10 lines
- Hook file rewrites select explicit modes or line limits. The [default character bound](usage.md#default-single-input-limit) does not apply.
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

## After-run compression (Claude Code auto mode)
In auto permission mode, Claude Code runs a command without the PreToolUse rewrite. `skim init` also installs a PostToolUse hook, which compresses the output after the command ran.
- **Commands:** `cat` of one declaration file (`.d.ts`, `.pyi`), `cargo test`, `pytest` (also `python -m pytest`), `eslint`, `ruff check`, `mypy`, `golangci-lint run`, `rubocop`, `oxlint`, `biome check`/`biome lint` and `swiftlint`. Only a successful run is compressed, and only if skim knows each line that the view leaves out. Up to 10 other lines stay in the view; with more, the output stays raw. The stderr of the run stays as it is. Supported launchers and lint flags can still get this view when the command ran as typed.
- **Marker:** skim adds one `[skim]` line to stderr, for example `[skim] compressed view of 'pytest': parsed summary, 494 B → 30 B — SKIM_PASSTHROUGH=1 for full output`. A `cat` view shows `[skim] transformed view (cat → skim --mode=structure): …` instead. `cat` of any other code file stays raw.
- **Raw output:** run the command again with `SKIM_PASSTHROUGH=1` in front.
- **Scope:** the hook never runs a command and never returns a permission decision. In the result of the command, it changes only the output text. The only file that it opens is the database of `skim stats`, if that database exists (see **Statistics**).
- **Statistics:** each view adds one row to the database of `skim stats`, if that database exists. As other rows, it holds the folder path, the session id and the time. It has the sizes of both texts, but no command text and no output text.
- **Limits:** a failed run stays raw, because Claude Code does not let a hook replace its output. Lint tools exit non-zero when they find problems, so only clean or warning-only lint runs can compress. A text report with findings gets a view for `eslint`, `ruff check` and `swiftlint` only, and only if the view is clearly shorter than the text. The other linters need a JSON report, for example from the config of your project. Output of 29,000 characters or more, compound commands, pipes, redirects (including `2>&1`) and env-prefixed commands stay raw.
- **Existing installs:** run `skim init` again to add the hook entry. `skim doctor` notes a missing entry.

## Agent guidance

`skim init` adds instructions for code reads and for when to use `skim search` or `rg`.
Global scope is the default. With `--project`, guidance paths are relative to the current folder.

| Agent | Default global file | Global folder variable | Project file (`--project`) |
|---|---|---|---|
| Claude Code | `~/.claude/CLAUDE.md` | `CLAUDE_CONFIG_DIR` | `CLAUDE.md` |
| Codex | `~/.codex/AGENTS.md` | `CODEX_HOME` | `AGENTS.md` |
| Gemini | `~/.gemini/GEMINI.md` | `GEMINI_CLI_HOME` (contains `.gemini`) | `GEMINI.md` |
| Copilot | `~/.copilot/copilot-instructions.md` | `COPILOT_HOME` | `.github/copilot-instructions.md` |
| Crush | `~/.config/crush/CRUSH.md` | `CRUSH_GLOBAL_CONFIG`, then `$XDG_CONFIG_HOME/crush` | `AGENTS.md` |
| Cursor | `~/.cursor/rules/skim.mdc` | None | `.cursor/rules/skim.mdc` |

Skim treats empty values as unset and refuses relative paths. A variable moves only its own agent's setup.
Auto-detect looks for folders. If a folder is absent, `--agent <name>` can use a program on `PATH` instead.
Skim does not start the agent program.

Skim works in Codex through the guide in `AGENTS.md`. If `AGENTS.override.md` is not empty, Codex ignores that guide.
`skim init` then names the override file, in the Codex folder or, with `--project`, in the project.
The public docs of Cursor do not say that the desktop app applies `~/.cursor/rules` to each project. For the app, or for a project outside the home folder, run `skim init --agent cursor --project` in the project.
`CURSOR_CONFIG_DIR` does not move the Cursor rule file.

Global auto-detect also adds guidance for these agents without hooks:

| Agent | Default global file | Global folder variable |
|---|---|---|
| Kiro | `~/.kiro/steering/skim.md` | `KIRO_HOME` |
| Roo Code | `~/.roo/rules/skim.md` | None |
| Cline | `~/.cline/rules/skim.md` | `CLINE_DIR` |
| Augment | `~/.augment/rules/skim.md` | None |
| Windsurf, Devin CLI | `~/.devin/rules/skim.md` | None |
| Grok Build | `~/.grok/AGENTS.md` | None |

Crush also uses `~/.local/share/crush` as an install marker. Cursor also uses its desktop and CLI data folders.
A `~/.cursor` folder shows Cursor only if it holds a file that skim did not write.
Skim finds Devin CLI if `~/.config/devin` exists, and Windsurf if only `~/.devin` exists. Both read the same file.
`~/.grok/AGENTS.md` is your file: skim adds a marked block to it. Skim does not make this file if the folder holds a guide with another name, for example `CLAUDE.md`.
Skim skips guidance-only agents with `--agent`, `--project` or `--no-guidance`.

After an upgrade, run `skim init` again in the same scope to refresh the guidance.
Keep the same `--agent` and `--project` options, if used. Hooks and wrappers do not refresh guidance.

`skim doctor` has a **Guidance** section with file states and scope-specific refresh commands.
Its notes do not change files or the exit code. Fix broken markers by hand before a refresh.

`skim init` asks no questions. It reports changes on one line per agent.
It does not add allow entries or PATH wrappers by default.
Use `skim init --permissions` at a terminal to add allow entries.
Use `skim init --wrappers` to install PATH wrappers.

After `npm install -g rskim` on macOS or Linux, the `skim` command is a Node script that starts the native program.
`skim init` puts the native program in the place of this script, so each command starts without Node.
An npm update brings the script back. All commands still work. Run `skim init` again after the update.
Installs with pnpm, Yarn or Bun, project installs and npx keep the script. `skim init --project` and `--uninstall` do not change it.
The script also stays if `skim init` sets up no agent.
If you cannot write to the npm folder (for example, after `sudo npm install -g`), the script stays and `skim init` prints a note.
`skim init` does not run on Windows, so the command always starts through the script there.

Use `--dry-run` to see the changes without a write.
`skim init --uninstall` lists the changes, including old setup files, and asks once for the whole run.
`skim init --uninstall --project` checks the project for each agent, also an agent with no folder in your home folder.
If a variable moves an agent folder, uninstall also removes the skim guide and allow entries from the default folder.
It keeps a guide that another agent reads, and allow entries that do not match the record of skim.
`skim init` removes only the old Copilot allow entries there, and leaves the guide and the Codex allow entries.
Use `--yes` to skip that question.

## Check the installation (`skim doctor`)

- `skim doctor` checks the installation. It reports which `skim` on `$PATH` wins, the hook state for each agent, wrapper targets and staleness relative to repo HEAD. It exits 0 when healthy and 1 on drift. A winner at a different path is advisory only if skim verifies identical file bytes and exact version and commit matches. If skim cannot verify the match, it reports drift.
  - The Node script of a global npm install is healthy if it starts the running program, with the same version and commit.
  - A dev-pinned hook shows `⚠ … dev-pinned (binary commit <sha>)`. The line gives the pinned commit and the build commit. Use `skim doctor | grep dev-pinned` to check for a dev pin.
  - Doctor also reports PostToolUse hooks of other tools that can select Bash, in either scope or in `settings.local.json`. These notices do not change the exit code. Claude Code gives the model one PostToolUse result per call, so another hook can replace skim's output. Doctor does not check plugin hooks.
- `skim rewrite` — command rewriting engine with `--hook` mode
