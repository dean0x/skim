# Analytics

Skim records token counts in a local SQLite database. By default, `skim stats` shows the token analytics dashboard with a summary of three sources, breakdowns by category, language, mode and command, and cost estimates. The `SAVED` column of these tables compares with the full text. By Command merges rows with the same label and shows the top 15 by the `SAVED` column. If more than 10,000 labels match, use `--ledger` or `--format json` instead.

| Command | Result |
|---|---|
| `skim stats` | Show the all-time dashboard |
| `skim stats --since 7d` | Last 7 days |
| `skim stats --ledger` | Show the all-time net token ledger |
| `skim stats --detail command` | Show the ledger with up to 25 command rows |
| `skim stats --format json` | One line with `version: 1` |
| `skim stats --verbose` | Show the extended dashboard, then the ledger |
| `skim stats --clear` | Delete all analytics data |

Do not use `--clear` with `--since`, `--detail`, `--format` or `--ledger`.

## The three sources

The summary has one line for each source. It gives no total over them, because each source replaces a different text.

| Source | What it counts |
|---|---|
| Commands | Each command that skim ran, for example `skim git diff` or `skim test cargo` |
| Views after a run | Each view that the after-run hook of Claude Code gave in place of the output of a command |
| File reads | Each `skim <file>`, folder or glob read. The files of one command are one run |

Each line gives the number of runs and the tokens that skim did not send, compared with two texts:

- **The full text.** The whole output of the command, or the whole file. For a read of some lines, it is also the whole file.
- **The text the agent would get.** For a run that Claude Code started, an output above 30,000 characters counts as its preview of up to 2,000 characters. Claude Code saves such an output to a file and gives the agent the preview. For a read of some lines, only these lines count. The same limit applies to the text that skim sent. For each other caller, there is no such limit.

A negative number is correct: skim sent more than that text.

Know these limits of the numbers:

- The limit of 30,000 characters is that of a shell command in Claude Code. Its Read tool has another limit, so the number says nothing about a read with that tool.
- `BASH_MAX_OUTPUT_LENGTH` and `bashOutputMaxChars` can change the limit in Claude Code. Skim does not read them.
- The tokens of a preview are an estimate from the average of the whole text.
- Skim does not see a pipe or a redirect after it. `skim git log | head` counts all the text that skim wrote.
- The headers and the notice of a folder read are not in the count.
- Skim can read a pipe only one time. A `--show-stats` read of a named pipe or of `<(command)` has only the comparison with the full text. Without `--show-stats`, it has no row.
- If the output limit or `--tokens` leaves a file out of a folder or glob read, that file has no row. The full text of that run counts only the printed files, so the "not sent" number is lower than for the whole folder.
- Skim can recognize Claude Code 2.1.172 or later. For a run of an older version, it uses no limit.

The summary names the date and the skim version from which both numbers are true. Rows without the second number have their own lines, with only the comparison with the full text. These are older rows, and rows for which skim did not measure the text or the caller.

With `--since`, a run counts whole if one of its rows is in the period.

The cost section gives one amount for each source, from the text that the agent would get. A negative amount means that skim sent more.

The JSON output has the same numbers in `sources`, with the keys `commands`, `after_run` and `file_reads`. `sources.counted_from` gives the start of the count. It is absent if the database has no start mark. The older keys of the JSON keep their meaning: `summary`, `session_stats`, `cost_estimate` and `ledger.headline` add all sources. The first three, and the keys `by_command`, `by_language` and `by_mode` next to them, compare with the full text. `ledger.headline` compares as the ledger does.

## The ledger

Use `--ledger` to show the net token ledger of 30 lines or fewer. It shows one net line for each source, with expansions and passthrough rows. The lines of a project or a session also keep the sources apart. Use `--detail command`, `--detail project` or `--detail session` to show the ledger with up to 25 rows in that section. The JSON output has `ledger` and `counts` and omits `by_original_cmd`. The ledger also shows the token size of the built-in guidance and an estimate across recorded sessions.

The ledger counts a `head`-style or `tail`-style read against the requested lines. This applies to `--mode=full` with `--max-lines` or `--last-lines` and no `--tokens` budget. Older full-mode rows without a known basis do not count toward the net. The other tables of the dashboard and `--show-stats` use the whole input.

## What stats reads and counts

Only `skim stats --clear` writes to the database; other views open it read-only, create no file and delete no row. Stats shows no data if it finds no database, a zero-byte file with no sidecars, or a WAL file without an SHM file. If a closed WAL snapshot changes, stats retries the read. If all attempts fail or the database stays locked, stats exits 1 with one error line. If a text view reads an invalid row type or token value, stats exits 1 with one error line and no report. An unknown flag or invalid value exits 1 with a usage line on stderr.

Stats does not count `skim search`, `skim graph`, `--symbol` reads, or a run with `SKIM_PASSTHROUGH=1`.

The after-run hook adds a row only to a database that exists. It waits at most 50 ms for the database. As other rows, the row holds the folder path, the session id and the time. It holds no command text and no output text.

For `git log`, stats counts the default text of git for the listed commits. For a log of more than 1 MiB, the count is too low. With `format.pretty` or `log.abbrevCommit` in the git config, stats counts only the short view and shows a difference of 0.

Skim runs `pytest` with `--tb=short`, so the count of a failed run is a little low.

If skim cannot save the count of a run, it prints one line on stderr with the cause and the database path. A usual cause is an agent sandbox with a read-only cache folder. The line shows at most once a day for each database path. If the temp folder is read-only too, skim can not remember the day, and the line shows on each run. The output and the exit code of the command stay the same.

Use `--disable-analytics` to record nothing for one run.

**Environment variables:**

| Variable | Description |
|----------|-------------|
| `SKIM_DEBUG` | Set to `1` (or use `--debug`) to enable raw-fallback diagnostic banners on stderr; loss-bearing elision markers are always emitted regardless of this setting (ADR-011) |
| `SKIM_DISABLE_ANALYTICS` | Set to `1`, `true`, or `yes` to disable recording |
| `SKIM_INPUT_COST_PER_MTOK` | Override $/MTok for cost estimates (default: 3.0) |
| `SKIM_ANALYTICS_DB` | Override analytics database path |
| `SKIM_DEPTH` | Set by skim. Do not set it yourself. It counts the skim processes in one chain of starts. When the count is more than 32, skim prints one error line and exits with status 126 |

Skim records analytics in the background. The recorder checks for rows older than 90 days and deletes them at most once per day. The after-run hook deletes no rows; the next normal skim command does.
