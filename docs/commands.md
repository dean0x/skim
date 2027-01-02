# Commands

Put `skim` in front of a command to get a shorter view of its output. The command runs with the same arguments. A command that fails also fails with `skim`. If git fails, `skim git` ends with the exit code of git.

```bash
skim cargo test
skim git log -5
skim gh run watch 12345
```

In Claude Code, the hook adds `skim` for you. It leaves `grep` and `rg` as typed. See [Hooks and agent setup](hooks.md).

| Family | Commands |
|---|---|
| Test runners | `cargo test`, `cargo nextest`, `pytest`, `vitest`, `jest`, `go test`, `playwright`, `cypress`, `dotnet test`, `swift test` |
| Build tools | `cargo build`, `cargo check`, `cargo clippy`, `make`, `tsc`, `gradle`, `mvn` |
| Linters | `eslint`, `ruff`, `mypy`, `golangci-lint`, `biome`, `oxlint`, `rustfmt`, `black`, `gofmt`, `dprint`, `rubocop`, `swiftlint` |
| Package managers | `npm`, `pnpm`, `yarn`, `pip`, `cargo audit` |
| Git | `git status`, `git log`, `git diff`, `git show` |
| Files | `ls`, `tree`, `find`, `grep`, `rg` |
| Infrastructure | `gh`, `docker`, `kubectl`, `terraform`, `aws`, `curl`, `wget`, `dig` |
| Databases | `psql` |
| Logs | `skim log` reads JSON or plain text from stdin, joins repeated lines, removes debug lines and shortens stack traces. When it leaves out times, the first line says so; `--keep-timestamps` keeps them |

For `docker` and `kubectl`, only `logs` (also `docker compose logs`) has a shorter view. It joins lines that are equal apart from the time, and keeps debug lines. When the view leaves out times, the first line says so. A line without a level keeps its indent. The frames of a stack trace show without their indent. With `--timestamps` or `-t`, you get the log as it is. All other commands of these two tools print their own output.

Only `gh run watch` has a shorter view among the `gh` commands. Each other `gh` command prints what `gh` prints.

If skim cannot make the output shorter, it prints the output of the tool. If the short output of a test run, build, linter or package command hides something, a `[skim]` line on stderr tells you how to get the full text. For the raw output of one command, set `SKIM_PASSTHROUGH=1`:

```bash
SKIM_PASSTHROUGH=1 skim cargo test
```

`env` and `printenv` keep their credential redaction with this setting.

`skim tree` leaves out names below the fourth level and names past the first 100. A marker gives their exact count. `ls`, `find`, `grep` and `rg` print the output of the tool.

Some views of cloud, network and database tools:

| Command | What the view leaves out |
|---|---|
| `terraform plan`, `terraform apply` | Progress lines and the legend of the action symbols |
| `aws`, `curl` with a JSON answer | The whitespace between the JSON tokens |
| `wget` | The dot progress lines of a run that passed |
| `dig` | Header lines of a `NOERROR` answer |
| `psql` | The padding of an aligned table |

`skim curl` shows `***` for the value of the headers `Authorization`, `Proxy-Authorization`, `Cookie`, `Set-Cookie`, `X-Api-Key`, `Api-Key`, `X-Goog-Api-Key`, `Private-Token`, `X-Auth-Token`, `X-Vault-Token` and `X-Amz-Security-Token`, and says so on stderr. `SKIM_PASSTHROUGH=1` gives the text of curl. The dumps of `--trace` and a text that you ask for with `-w` stay as curl prints them. A header with another name, a URL and a body stay as they are, with one exception: a body with CRLF lines that looks like an HTTP answer can show `***`. Skim knows the headers of an answer by their CRLF lines, so an answer with other line ends behind a first one stays as it is. The PATH wrapper of `curl` runs a command with `-o`, `-X`, `-F` or `-T` as you typed it, without this change. `mysql`, `sqlite3` and `nslookup` have no view: skim does not change these commands.

## Test Output Compression
- `skim cargo test`, `skim pytest`, `skim vitest`, `skim jest`, `skim go test`
- Extracts failures, assertions, pass/fail counts while stripping noise
- A run that passed gives its counts. A warning, a text that a test printed, the name of a skipped test, the count of skipped files in `vitest` and `jest`, and a test that needed a retry in `vitest` stay in the view. With more than 10 lines that skim does not know, the text of the tool shows
- `skim vitest`, `skim jest`, `skim playwright` and `skim cypress` run the command as you typed it, without an added reporter

## Build Output Compression
- `skim cargo build`, `skim cargo clippy`, `skim make`, `skim tsc`
- A clean build gives one line. A build with a compiler warning in `cargo` shows the whole text of cargo
- `make`, `gradle` and `mvn` keep each warning and each line that is no known build step
- `gradle` names each task with `SKIPPED`, and each test task with `NO-SOURCE`. A test task with `UP-TO-DATE` or `FROM-CACHE` does not show: gradle did not need to run it
- `make -n` and `make -p` print their own output

## Lint Output Compression
- `skim eslint`, `skim ruff`, `skim mypy`, `skim golangci-lint`, `skim rustfmt`, `skim biome`, `skim dprint`, `skim oxlint`, `skim black`, `skim gofmt`, `skim swiftlint`
- Extracts errors and warnings with severity grouping
- `skim eslint`, `skim ruff check` and `skim swiftlint` run the command without an added report format. Their view keeps the message, the place and the rule of each finding. A message that repeats in a file, or in many files, can show one time with all its places
- The view of these three linters shows only if it is clearly shorter: at most 3/4 of the characters of the tool text, where a run of blanks counts as one. Else the text of the tool shows. `npm run` with `eslint` follows the same rule
- If `ruff check` cannot parse a file, the text of `ruff` shows
- If a message in the text of the tool has more than one line, that text shows, because no line then proves its file and its rule
- If the view of `ruff check` hides source lines, a line on stderr says so, also for a run that passed
- A clean run of `eslint` or `golangci-lint` 1 prints nothing, as the tool itself does. Use the exit code in scripts
- A warning that a linter writes on stderr shows as it is, next to the view
- `skim dprint` and `skim gofmt` print the text of the tool. `skim prettier` does the same, because that text is as short as a view. Only text on a pipe (`prettier --check src 2>&1 | skim prettier`) gets a view

## Package Manager Compression
- `skim npm`, `skim pnpm`, `skim pip`, `skim cargo audit`
- Extracts vulnerabilities, version conflicts, and dependency issues
- An install that passed keeps the names of the new packages, each warning and the stderr of the tool. `pip install` also keeps each version that it replaces
- `warning lines: 5` in the first line of an install counts the lines with a warning sign, such as `npm warn`. One warning can have more than one line
- `skim yarn outdated --json` shows the table of yarn as text, with each value of each package. Without `--json`, you get the text of yarn
- `skim pip check`, and `skim pip list` without `--outdated`, print the text of pip

## Git Output Compression (`skim git`)
A short view never leaves out a line that skim does not know. A warning of git on stderr always shows.
- **`skim git status`** -- a short view of a normal status. A repo with a rebase, merge, cherry-pick, revert, bisect or `am` that is not finished, a conflict, a detached HEAD or a submodule with changes gets git's own output
- **`skim git commit`, `skim git fetch`, `skim git push`** -- git's own output: the commit id, the text of hooks and of the server, ranges and forced updates all matter. `--json` holds each line
- **`skim git diff`** -- makes a view of the changed lines and prints it only if it is smaller than git's own diff. Otherwise skim prints git's diff unchanged. This occurs often: for the last 14 commits up to `v3.18.1` (without merges), the view was smaller 6 times. In these 6 cases it saved 3% to 8% of the bytes
  - The view shows the changed lines of each hunk. A line with the prefix `~` is a declaration header from outside the hunk, which git did not print
  - `--mode structure` adds unchanged functions as signatures, and `--mode full` adds the rest of each file. The same size rule applies, and these views are larger. For the same 14 commits, skim printed git's diff 12 times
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

## Find more savings

- `skim discover` measures possible token savings from stored Read and Bash results. The default report shows command labels, not command text or file paths. Only `--detail files` shows Read paths, and only `--debug` shows session paths, on stderr.
- `skim learn` detects CLI error-retry patterns and generates correction rules
