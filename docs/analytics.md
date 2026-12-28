# Analytics

Skim records token counts in a local SQLite database. By default, `skim stats` shows the token analytics dashboard with a summary, breakdowns by category, language, mode and command, and cost estimates. By Command merges rows with the same label and shows the top 15 by tokens saved. If more than 10,000 labels match, use `--ledger` or `--format json` instead.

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

Use `--ledger` to show the net token ledger of 30 lines or fewer. It shows tokens saved and lost, expansions, and passthrough rows. Use `--detail command`, `--detail project` or `--detail session` to show the ledger with up to 25 rows in that section. The JSON output adds `ledger` and `counts` and omits `by_original_cmd`. The ledger also shows the token size of the built-in guidance and an estimate across recorded sessions.

The ledger counts a `head`-style or `tail`-style read against the requested lines. This applies to `--mode=full` with `--max-lines` or `--last-lines` and no `--tokens` budget. Older full-mode rows without a known basis do not count toward the net. The dashboard and `--show-stats` use the whole input.

Only `skim stats --clear` writes to the database; other views open it read-only, create no file and delete no row. Stats shows no data if it finds no database, a zero-byte file with no sidecars, or a WAL file without an SHM file. If a closed WAL snapshot changes, stats retries the read. If all attempts fail or the database stays locked, stats exits 1 with one error line. If a text view reads an invalid row type or token value, stats exits 1 with one error line and no report. An unknown flag or invalid value exits 1 with a usage line on stderr.

Stats does not count `skim search`, `skim graph`, `--symbol` reads, or a run with `SKIM_PASSTHROUGH=1`.

For `git log`, stats counts the default text of git for the listed commits. For a log of more than 1 MiB, the count is too low. With `format.pretty` or `log.abbrevCommit` in the git config, stats counts only the short view and shows no saving.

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

Skim records analytics in the background. The recorder checks for rows older than 90 days and deletes them at most once per day.
