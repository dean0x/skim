# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [3.22.1] - 2027-01-02

The short output of a test run, build, linter or package command that passed now tells you how to get the full text.

**If you ran `skim init` with 3.22.0, you do not need to run it again.** Apart from the version, the text of the hook and of the guide is the same, and the old hook works with this version.
Run it again in these cases, with the same `--agent`, `--project` and `--no-guidance` options as the first time:

- You come from a version before 3.22.0.
- `skim doctor` must pass: it reports the old global hook with exit code 1 until you do this.
- You have a global npm install on macOS or Linux, and `skim` must start without Node: an npm update brings the Node script back.
- You have a Homebrew install and use the PATH wrappers: run `skim init --wrappers`, because the links name the folder of the old version.

**Read this before you upgrade:**

- **A short output of a run that passed now has one more line on stderr,** if it hides something. A script that expects an empty stderr must allow for it.
- **Some very short runs now show the text of the tool,** because the short output and the line together are not smaller than that text.

### Changed

- The short output of a run that passed now tells you how to get the full text.
  This covers test runs, builds, linters and package tools, for example `pytest`, `go test`, `cargo build`, `make` and `npm ls`.
  The line is on stderr, before the output: `[skim] compressed output (exit 0). SKIM_PASSTHROUGH=1 for full output.`
  There is no line if nothing is hidden. If the short output and this line are not smaller than the text of the tool, you get the text of the tool.

### Fixed

- `SKIM_PASSTHROUGH=1 skim npm install` with piped text now gives the text back. Before, it started an install.
  This is also true for the other package commands that skim shortens (`npm`, `pnpm`, `yarn`, `pip`), and for `ruff` and `dprint`.

## [3.22.0] - 2027-01-02

The guide that `skim init` writes for Claude Code is now about half as long, so each session starts with less text.
The short forms of `git log`, `git diff`, `git show` and `skim log`, and search and graph answers with a cut line, now tell you how to get the full text.

**After the upgrade, run `skim init` again to get the short guide.** Use the same `--agent`, `--project` and `--no-guidance` options as the first time.
If you use the PATH wrappers, add `--wrappers`. With Homebrew this is necessary, because the links name the folder of the old version.
After a global npm update on macOS or Linux, `skim init` without `--project` also lets the `skim` command start without Node again.

- **If you do not run it:** the hook and the guide of 3.21.1 go on to work with this version. `skim doctor` reports the old global hook with exit code 1.
- **What it changes:** `skim init` replaces the text between the skim markers, also your edits there. Your text outside the markers stays.
  In the hook files, only the version, the commit and the checksum change.
- **All other agents keep their present guide.** Only its version line changes. This is also true if Claude Code shares the file with another agent, for example if `CLAUDE.md` is a link to `AGENTS.md`.

**Read this before you upgrade:**

- **A short `git log`, `git diff` or `git show` now prints a `[skim]` line on stderr that names what is hidden.** If the short form and this line are not smaller than the text of Git, you get the text of Git.
- **`git log` gives the exact text of Git if your Git config sets `format.pretty` or `log.abbrevCommit`.** `skim stats` does not count such a run.
- **A search or graph answer with a cut code line prints one more line on stderr.** The `--json` output does not change.

### Changed

- The guide that `skim init` writes for Claude Code is about half as long. Run `skim init` again to get it.
  All other agents keep their present guide. A file that Claude Code shares with another agent also keeps it.
- More short outputs now tell you how to get the full text: hidden `git log` metadata, short `git diff` and `git show` patches, compact logs, and cut search and graph lines.
- File read errors tell you how to read the raw file when a file exceeds the limit or is not valid UTF-8.

### Fixed

- An argument that is not valid UTF-8 no longer stops skim with an internal error and exit code 101.
  A command of skim ends with a usage error and exit code 2. `skim search --json` and `skim graph --json` also print the error object.
  If skim runs in place of a tool, for example `git`, the tool gets its arguments unchanged, and you get the output of the tool.
  `env` and `printenv` do not run with such an argument, because skim must mask their output. The same is true for `skim <tool>` with a flag of skim.
  `skim rewrite --hook` ends with exit code 0 and no output, so the command of the agent runs as typed.
- Skim also starts from a folder whose name is not valid UTF-8.
- The hook no longer changes `cat -s FILE` to a skim read. The command runs as typed.

## [3.21.1] - 2027-01-02

`skim search -l` now accepts several words, and a search with a token limit counts each file that it does not list.
`skim heatmap --insights` no longer blames a package for its tests, its docs or a release.

**If you ran `skim init` with 3.21.0, you do not need to run it again.** Apart from the version, the text of the hook and of the guidance is the same, and the old hook works with this version.
Run it again in these cases, with the same `--agent` and `--project` options as the first time:

- You come from a version before 3.21.0.
- `skim doctor` must pass: it reports the old hook with exit code 1 until you do this.
- You have a global npm install on macOS or Linux, and `skim` must start without Node: an npm update brings the Node script back.
- You have a Homebrew install and use the PATH wrappers: run `skim init --wrappers`, because the links name the folder of the old version.

**Read this before you upgrade:**

- **`skim src/` and `skim 'src/*.ts'` now print a `// path` line also if there is only one file.** A script that needs the old output adds `--no-header`.
- **`skim heatmap --insights` and `--detail modules` can show other percents and other findings than 3.21.0** for the same repository.
  A package with many commits that change only its `Cargo.toml` or `package.json` can get a lower percent and a new finding.

### Fixed

- `skim search -l` now accepts several words: `skim search 'archive package' -l` lists the files that hold all the words, in path order.
  A line on stderr counts the files that hold only some of them. If no file holds all the words, the exit code is 1. `-c` still takes one pattern.
- `skim search` for several words with `--tokens N` now counts each file that holds all the words and is not listed.
  The `not listed:` line left out the files that the token limit cut. It now gives the full count, and the flag that lists them.
  This line can be longer than before, so an answer with a small limit can list one file fewer.
- `skim src/` now prints the `// path` header also if the folder has only one file. A glob with one match does the same. Use `--no-header` to leave it out.
  If a file name holds a control character or a character that changes the text direction, the header shows it as an escape, such as `\u{202e}`.
- `skim heatmap --insights` and `--detail modules` no longer blame a folder for its tests and docs.
  A commit that changes the code of one module, and tests, docs, `.github` or `.devflow` in another folder, now counts as a commit of that one module.
  Two modules whose code changes together still show as before.
- They also no longer blame packages for a release. A commit that changes only the `Cargo.toml` or the `package.json` of a package does not count for that package.
  A package with fewer than 5 other commits gets no percent and no finding.
  Thus two packages that change together only in these files get no encapsulation finding.
- They no longer show a module that has no file at HEAD, for example a deleted package.
- `skim heatmap` now sees the files in a `spec/` folder as tests. A file card lists them first, like other tests.

## [3.21.0] - 2027-01-01

In a large project, a `skim search` for several words now finds the right files more often.
The first page mixes the order of 3.19.0 with a second order that gives rare words more weight.
A listed code file can point to one more definition.
After a global npm install on macOS or Linux, `skim init` lets the `skim` command start without Node.
It also names Devin CLI and Grok Build correctly.
`skim stats` now shows commands, views after a run and file reads apart, with no total over them.
Each line gives the tokens that skim did not send, compared with the full text and with the text that the agent would get.

**After the upgrade, run `skim init` again.** It updates the search guidance for your agent, and after an npm install the start of the `skim` command.
Use the same `--agent` and `--project` options as the first time. Until you do this, `skim doctor` reports the old hook with exit code 1.

**Read this before you upgrade:**

- **The answers to a list of words are longer than in 3.19.0.** We measured the first page of ten files.
  The numbers of this entry compare with 3.19.0. For a list of words, 3.20.0 gives the same answers as 3.19.0.
  For 120 new questions, the median answer has 6,105 characters (before: 5,194.5). The 90th percentile is 9,503 (before: 9,005).
  For 132 known questions, the median answer has 4,639 characters (before: 3,739.5). The 90th percentile is 6,149 (before: 5,554).
- **In small projects, the first ten files hold a smaller share of relevant files.**
  We measured this with known questions in the four projects of our search tests.
  The share of the first ten files that are about the subject is 0.663 (before: 0.709). In the first five files, it is 0.717 (before: 0.722).
  The main causes: a short list is now filled up to ten files, and some files of the second list hold only common words of the question.
- **The JSON of a list of words changes.** `score` gives only the order, and `total_files` can be up to ten higher.
  The new key is `files[].extra_definition`.
- **`-g` and `-t` can change the order of the files.** The weight of a word uses the number of searched files.

### Added

- A word search can point to one more definition in a code file, the extra definition.
  Its name, comment and body hold at least two of the words that count. It needs no word in its name.
  A file has at most three `def` pointers. C and C++ functions get no extra definition. In JSON, it is `extra_definition`.
- `skim init` finds Grok Build and adds a marked block to `~/.grok/AGENTS.md`.
  It does not make this file if the folder holds a guide with another name, for example `CLAUDE.md`.
- The JSON of `skim stats` has the new key `sources`. It holds `commands`, `after_run` and `file_reads`. The older keys stay.

### Changed

- After a global npm install on macOS or Linux, the `skim` command is a Node script that starts the native program.
  `skim init` now puts the native program in the place of this script.
  On one Mac with Node 22, a small read took 10 ms instead of 43 ms, and `skim --version` took 5 ms instead of 38 ms.
  An npm update brings the script back, and all commands still work. Run `skim init` again after each update.
  Installs with pnpm, Yarn or Bun, project installs, npx and Windows keep the script. It also stays if `skim init` sets up no agent.
- The page of a list of words mixes two lists. It takes one file from each list in turn, ten places from each.
  A file shows one time. Then the rest of the first list follows.
  The first list has the order of 3.19.0. The second list uses only the words that count.
  It sorts by file kind first. Then a rare word counts more, and a hit must start a word part.
  It can list a file that holds only some of the words, also when three or more files hold all of them.
  A file that is not in the first ten of the first list needs at least two of the words that count, or all of them if fewer than two count.
  The first five files of the first list are always in the first ten files.
  With `-i`, `-S`, `-w` or `--def`, there is no second list.
- In the second list only, some files stand at the end, with the generated files: `.min.js`, `.min.css`, `.po` and `.pot` files,
  and the files in a folder named `vendor`, `vendored`, `third_party`, `third-party`, `node_modules` or `bower_components`.
  They stay in the results.
- We ran 120 new questions about three large projects, each with more than 3,000 files.
  We did not tune the search with them. We ran them again to check the rule that an added file needs two words.
  The right function or section is on the first page for 29 questions (before: 14). 16 questions gained it, and 1 lost it.
  The right file is in the first ten files for 49 questions (before: 27).
- We ran 60 more new questions about three other large projects, one time.
  The right function or section is on the first page for 9 questions (before: 3). 6 questions gained it, and no question lost it.
  The right file is in the first ten files for 17 questions (before: 4).
- We also used known questions. For 132 questions about five projects, which we used during the work,
  the answer is right for 86 (before: 67). No question lost its answer.
- We ran the 135 questions of the 3.19.0 entry again, one time. We did not tune the ranking on them.
  This run was before the rule that an added file needs two words.
  The answer names a right definition for 83 (before: 60). 23 questions gained it, and no question lost it.
- In the `called:` block, an ignored word such as `is` no longer gives a link.
  The block shows at most ten links. The links of files that the first list holds come before the links that only the second list brings.
- The CPU time of a search for several words stays about the same as in 3.20.0.
  In six projects, with known questions, the average is from 1.1% less to 1.6% more.

### Fixed

- `skim init` calls Devin CLI by its name. Before, it said "Windsurf". The file is the same: `~/.devin/rules/skim.md`.
- `skim init` does not take an empty `~/.cursor` folder, or one that holds only the rule of skim, for an install of Cursor.
  `skim init --uninstall` still removes that rule.
- `skim doctor` accepts the Node script of a global npm install if it starts the running program. Before, it reported drift with exit code 1.
- `skim <named pipe>` now ends. Before, it could wait without end, because the statistics opened the pipe a second time.

### Known limits

- Many questions still find no right answer. Some of them need synonyms, and skim has no list of synonyms.
- The one-name search and the first list do not move vendored files. Only the second list does.
- One line of 5 MiB that is full of hits inside words needs 1.75 times the CPU time (0.11 s, before: 0.07 s).
  If the line and the word repeat one letter, it is up to 1.6 times (0.08 s, before: 0.05 s).
  If the word overlaps itself and each hit holds the start of a word part, it is up to 5 times (0.20 s, before: 0.04 s).
  These are rare cases.

## [3.20.0] - 2026-12-30

Small reads end sooner, and the cache of skim now removes old entries by itself.
A search for several words needs less CPU time in some projects.

**After the upgrade, run `skim init` again.** It updates the hook and the guidance for your agent to this version.
Use the same `--agent` and `--project` options as the first time. Until you do this, `skim doctor` reports the old hook with exit code 1.

**Read this before you upgrade:**

- **Skim now deletes its own old cache entries.** This can free much disk space. A later read of the same file makes the entry again. Your files and your statistics stay.

### Changed

- The cache of skim no longer grows without a limit. At most once a day, a sweep in the background removes entries older than 3 days and keeps the rest at 500 MB on the disk or less. Your statistics stay. The first sweep comes a day or more after the upgrade, and a very large cache needs more than one.
- Each command that skim records in its statistics ends about 33 ms sooner, because the token counter starts faster. A small read from the cache took 12 ms instead of 45 ms on one Mac. The counts do not change.
- A search for several words needs less CPU time in some projects. The answers do not change.
- `skim graph --help` says that `callers`, `impact` and `path` read plain items in Rust brace macro blocks.

## [3.19.0] - 2026-12-29

A `skim search` for several words now ignores case and common words such as `the`.
Search, `--symbol` and `skim graph` find definitions inside Rust macro blocks.
The views of `eslint`, `ruff check` and `swiftlint` keep the message of each finding.

**After the upgrade, run `skim init` again.** It updates the search guidance for your agent.
Use the same `--agent` and `--project` options as the first time.

**Read this before you upgrade:**

- **A search for several words can list more files.** A file that holds only ignored words is no longer listed.
- **The JSON of `skim search` and `skim graph` has more fields.** In a word search, `words`, `word_counts` and `words_total` now hold only the words that count, and `case` is `insensitive`.

### Added

- `skim search`, `skim FILE --symbol` and `skim graph` find definitions inside Rust brace macro blocks, such as `cfg_rt! { }`.
  Skim does not expand macros. A block with other content, such as `bitflags!`, stays unread.
  For a name, search and `skim graph` say how many unread blocks hold it. `skim graph impact PATH` says how many unread blocks PATH has. `--symbol` says it when it finds no declaration.
- A word search can point to one more definition in a code file.
  Its name holds a query word, and its name, comment and body hold at least two.
- New JSON fields: `added_definition`, `ignored_words`, `definitions.macro_blocks_not_read`, `definitions.sites_not_listed`, `definitions.sites[].macro`, `files[].occurrences[].counted` and, in `skim graph`, `query.macro_blocks_not_read`.

### Changed

- A list of words ignores case and common English words. If fewer than two other words remain, all words count.
  The files that the old rule finds come first. Files that match only without case and common words follow them.
  With `-i`, `-S`, `-w` or `--def`, no word is ignored.
- The answer names the ignored words. If files with all the words are after the page, it gives their count and the flag that lists them.
- A list can have more than 16 words if at most 16 of them count.
- We measured 135 questions about three repositories that were new to this work.
  The answer names a right definition for 60 (before: 44). No question lost its answer. Many of these questions still find no right definition.
  One author wrote the questions, did not see the changes and did not run skim. A second reader confirmed the right places.
  We fixed the programs and the pass rule first, and ran the questions one time.
  The median answer to these questions has 3,563 characters (before: 3,572).
- Across four repositories, the largest average increase in CPU use for search was 2.3%.
- In tokio, which has many macro blocks, a normal search uses about 19% more CPU.
- The views of `eslint`, `ruff check` and `swiftlint` keep the message of each finding, with its place and its rule. Before, a view could leave the messages out.
  This is true for `skim <command>` and for auto mode, where a `ruff check` text with findings now also gets a view.
- For these three linters, the text of the tool shows if the view is not clearly shorter. A view has at most 3/4 of the characters of the text.
  So a clean `skim ruff check` prints `All checks passed!`, the text of ruff.
  With `--json`, the paths of ruff are as ruff prints them, not absolute.
- `prettier` is not in the list of supported linters in the documentation now. `skim prettier` prints the text of prettier, which is as short as a view.

### Fixed

- The note about Markdown files whose sections are not shown prints only if a printed line comes from such a file.
- An empty Markdown heading gives no `[]` prefix, and no line of a heading gets a prefix.
- For a word search, the note about files with no labels says how many listed files show no definition or section name.
- If `ruff check` cannot parse a file, skim shows the text of ruff. Before, skim printed a JSON report.
- The view of a passed `skim ruff check` hides source lines. Now a line on stderr says so.
- `skim npm run lint` with eslint can give a view if the package has no name or no version.
- The examples in the help of the linters (such as `skim black --help`) name the options `--check` and `-l`. Without them, `black`, `rustfmt` and `prettier` do not do the check that the example states.

## [3.18.2] - 2026-12-29

A short view no longer hides the cause of a problem in a run that passed.
Skim shows a view only if it knows each line that the view leaves out. In all other cases, you get the text of the tool.
This is true for `skim <command>` and for the views in auto mode of Claude Code.

**Read this before you upgrade:**

- **Some output gets longer.** Correct wins over short. You see it most in three commands:
  - `terraform plan` shows the whole plan, without the progress lines.
  - `gh pr list` and all other `gh` commands except `gh run watch` print what `gh` prints.
  - `docker ps` and `kubectl get` print the table of the tool.
- **`cargo build`, `cargo check` and `cargo clippy` with compiler warnings show the whole text of cargo.** A clean build still gives one line.
- **`mysql`, `sqlite3` and `nslookup` have no view now.** Skim does not change these commands.
- **The hook leaves more commands as you typed them.** `cypress run`, `dprint check`, `gofmt`, `pip check`, and `pip list` without `--outdated` have no shorter form.

### Changed

- `docker` and `kubectl`: only logs get a shorter view. `ps`, `images`, `inspect`, `compose ps`, `build`, `get` and `describe` print their own output.
- `gh`: only `gh run watch` has a shorter view. It shows the last screen in full and keeps annotations, unknown lines and stderr.
- `git commit`, `git fetch` and `git push` print the output of git.
- `vitest`, `jest`, `playwright` and `cypress` run as you typed them. Skim adds no reporter.
- `make -n` and `make -p` print their own output.
- Auto mode: a text report with warnings from `ruff`, `mypy`, `golangci-lint`, `rubocop`, `oxlint` or `biome` stays as it is.
  The old view did not have each message. `eslint` and `swiftlint` keep their short view: it names the rule, the file and the line of each finding, not its message.

### Fixed

- The stderr of a run that passed shows in full. Before, skim showed only a count of the warnings, or nothing.
- Views of tests, builds, linters and installs keep each line that skim does not know. With more than 10 such lines, the text of the tool shows.
- `mvn` keeps the test count and the time. `pip install` and `pnpm install` keep the names and versions of the new packages. These views are a little longer.
- `make`, `gradle` and `mvn` keep their warnings. `yarn install` no longer shows a wrong count.
- `skim yarn audit --json` names each finding with its version and path. If the report holds more than the view can show, it prints as it is.
- Views of test runs name each skipped test that the tool names. A flaky test in `playwright` shows the text of the tool.
- `vitest` names each test that passed only after a retry. A `vitest` or `jest` report with a total above its counts prints as it is.
  The count of skipped files shows.
- `go test -v` shows a package with no test to run.
- `gradle` names each task that it skipped and each test task without tests, and keeps the task name above a printed text.
  A test task that is up to date or comes from the cache does not show.
- `pip install` shows each version that it replaces. The first line of an install also counts the warning lines on stderr.
- `skim yarn outdated --json` shows each value of each package. Without `--json`, it prints the text of yarn.
- Log views keep all JSON fields, the first stack frames and the newest line. They say when they leave out times.
  They also keep the indent of a line without a level, with or without a time.
  A log of more than 100,000 lines prints as it is. `skim log` keeps a debug record that has a stack trace.
- `git status` shows an open rebase, merge or other operation, conflicts, a detached HEAD, the stash, a sparse checkout and submodule changes.
- `git log` counts hidden notes and merge parents, and keeps ref names and warnings.
- `git diff` and `git show` print the output of git when a view cannot hold a line. `git show` has the commit date.
- `tree` gives an exact count of hidden names, and the way to see them.
- `terraform plan` and `terraform apply` keep each line except progress lines and the legend.
- `aws` and `curl` keep each body. A JSON body loses only whitespace. `wget` keeps the body and the log, except dot progress lines.
- `skim curl` shows `***` for the values of credential headers, also with more than one address. An example answer in a body stays, unless its lines end with CRLF.
- `psql` views keep each value. `dig` has a view only for a `NOERROR` answer.
- `skim init --uninstall --project` removes the skim guide of each agent from the project, also when your home folder has no folder for that agent.
- `skim init --agent codex --project` tells you when `AGENTS.override.md` hides the guide.
- Folder reads and searches obey `GIT_CONFIG_GLOBAL` and the system git config for the global ignore file.
  If you have such a file, you can see fewer files.

## [3.18.1] - 2026-12-29

`skim init` now sets up Codex, Copilot, Gemini, Crush, Cursor, Kiro and Cline in the folders that these agents read.

**If you use 3.18.0 or an older version, run `skim init` one more time after the upgrade.** It repairs the files that the older version wrote.
Use the same `--agent` and `--project` options as the first time. Until you do this, `skim doctor` reports the old files.

**Read this before you upgrade:**

- **Skim no longer reads `CODEX_CONFIG_DIR`, `COPILOT_CONFIG_DIR`, `GEMINI_CONFIG_DIR` and `CRUSH_CONFIG_DIR`.** The agents never read them. Use `CODEX_HOME`, `COPILOT_HOME`, `GEMINI_CLI_HOME` and `CRUSH_GLOBAL_CONFIG`.
- **Skim has no hook in Codex.** Codex did not run the old one. Skim works there through the guide in `AGENTS.md`.

### Fixed

- `skim init` finds agent folders independently and uses each agent's own folder variable.
  Copilot uses `~/.copilot`, and Crush uses `~/.config/crush/CRUSH.md` by default.
- Cursor gets a rule in `~/.cursor/rules`. The desktop app may not read that folder, so `skim init` names the project command for it.
- Codex uses `AGENTS.md` without a hook. Run `skim init` to refresh the setup.
- If a variable moves an agent folder, `skim init --uninstall` also removes the skim guide and allow entries
  from the default folder. `skim init` removes only the old Copilot allow entries there.
- The guide for agents without a command hook shows how to run tests, builds, and linters with `skim <tool>`.
- If skim cannot save the count of a run for `skim stats`, it now says so on stderr, with the cause and the database path.
  Before, it said nothing. The line shows at most once a day for each database path, or on each run if the temp folder is read-only too. A usual cause is an agent sandbox with a read-only cache folder.
- `skim stats` counts `skim git log` against the default text of git. Before, it compared the short view with itself and showed no saving.
- `skim pytest` no longer adds `-q`, so `skim stats` counts a run that passed against the text of your own command.
  Before, the count was too low. A small failed run can now show the session header and the file names of pytest, about 300 bytes more in our tests.

## [3.18.0] - 2026-12-28

A `skim search` for several words now also reads the comment above a definition, and the docstring in Python.
So it can find a definition whose name does not hold the words. Markdown results name their section.

**After the upgrade, run `skim init` again.** It updates the hook and the search guidance for your agent.
Use the same `--agent` and `--project` options as the first time. Until you do this, `skim doctor` reports the old hook with exit code 1.

**Read this before you upgrade:**

- **Answers to searches with several words are longer on most repositories.** The sizes are below.
- **The JSON of `skim search` has more fields.** `definition` can now name a Markdown heading, not only code. A script that reads it must handle this.

### Changed

- For a list of words, a comment or Python docstring can add a definition without replacing the best name match.
  The `doc:` label names words found only in the comment or docstring. Check the code before you use the result.
  Skim ignores common English words for this choice unless fewer than two distinct words remain.
- With `--def --tokens N`, a word search tries the best name matches first, then the best matches that comments support.
  It prints whole bodies that fit. A note on stderr names up to three omitted bodies and counts the rest.
- Markdown results name their sections. A word search can show the best heading. `skim search` does not print Markdown bodies.
- In JSON, `definition` can name a Markdown heading. Markdown matches can have `holder` and `holder_range`.
  For code, `definition.doc_words` lists comment evidence, and `definition.doc_limited` marks a cut in that evidence.
  `name_match` can show a separate name match, with `text` and `truncated_bytes` when applicable.
- The first five files keep their order. From place six, full matches use word counts, with a penalty for changelogs and generated files.
- On concept questions with a known right definition, the answer showed it for 24 of 64 on the first set (before: 16 of 64).
  It showed it for 14 of 48 on a second set (before: 3 of 48) and 4 of 20 unseen questions (before: 2 of 20).
  Many of these questions still find no right definition.
- Answers to searches with several words are longer: the median grew by about 13% on skim, 7% on flask and 7% on zod, and fell by 2% on ripgrep.
  Over all searches, nine of ten answers had at most about 4.0 KB before and have at most about 4.6 KB now on skim (3.9 KB and 4.3 KB on zod).
  With `--def --tokens 1500`, the median answer on questions with a known right definition went from 531 to 629 tokens on flask and from 663 to 683 on skim.
  It went down from 732 to 565 on ripgrep and from 652 to 615 on zod.
  A fixed token limit can leave room for fewer files.
  Across four repositories, the largest average increase in CPU instructions for search was 3.4%.

## [3.17.0] - 2026-12-25

`skim search` can now keep its answer below a token limit, and it can print the best definitions in one call.
For example, `skim search "elision marker" --def --tokens 1500` prints the whole definitions that fit in 1,500 tokens.
It also uses fewer threads, and fewer again on a busy machine, because many agents can search at the same time.

**After the upgrade, run `skim init` again.** It updates the hook and the instructions of each agent that it finds.
Use the same `--agent` and `--project` options as the first time. Until you do this, `skim doctor` reports the old hook with exit code 1.

**Read this before you upgrade:**

- **One `skim search`, `skim graph` or `skim discover` can take longer.** Before, each used up to 8 threads. Now each uses 4, and 2 when the machine is busy.
  Set `RAYON_NUM_THREADS=8` to get the old speed.
- **`skim init --uninstall` now ends with exit code 1 if it cannot remove the PATH wrappers, the allow entries or a hook.**
  Before, it could end with exit code 0. A script that needs exit code 0 must handle this.

### Added

- `skim search --tokens N` sets a token limit on text output. Skim keeps whole groups and counts the results it leaves out.
  N counts cl100k tokens on stdout. Other tokenizers count differently, so N is an estimate for other models.
  Without `--tokens`, a search gives the same output as before, apart from the note below.
- `skim search "elision marker" --def --tokens 1500` shows whole bodies of the best definitions that fit.
  Use `--def --tokens N` with a bare name or a list of words. Skim never cuts a body. It counts the bodies it leaves out and gives the reason.
  `--def` with a list of words needs `--tokens N`. Without it, the error prints the command to run.

### Changed

- `skim search`, `skim graph` and `skim discover` now use 4 threads, and 2 when the machine is busy. Before, they used up to 8.
  Busy means that the load average of the last minute is at or above the number of CPUs. Windows gives no load average, so skim uses 4 there.
  One search takes longer than before. On a Mac with 10 CPUs and other work, a search for three words in 1,400 files took 0.70 s with 4 threads, 1.17 s with 2 and 0.42 s with 8.
  `skim discover` has no time limit, so a longer run loses no result. A run on 1 GiB of sessions took about 48 s with up to 8 threads. It was not measured with fewer.
  Set `RAYON_NUM_THREADS=8` to get the old speed. The answer is the same for each number of threads.
- The note on long names in a search with several words now explains its count.
  It includes long call names that hold a query word and long declaration names with or without a query word.
- `skim init --project` now also removes the old skim hook scripts of Cursor and Copilot in the project, if no hook file names them.
  After it removes an old hook entry, it keeps the script for one day, because an open session can still start it. A later run removes the script.
  Skim keeps a script that you changed. The old global scripts go only at `skim init --uninstall`, because a hook in another project can start them.
- `skim init --uninstall` now ends with exit code 1 if it cannot remove the PATH wrappers or the allow entries that skim added.
- `skim init --uninstall` now keeps the hook of an agent if it cannot read a settings file that can hold the hook entry.
  It names the file and ends with exit code 1. Before, it removed the hook script and the entry stayed.

### Fixed

- `skim search`, `skim graph` and `skim discover` now obey `RAYON_NUM_THREADS`, up to 8 threads and the CPU count. Before, they ignored it.
- `skim init --project --agent copilot` and `--agent crush` now work in the home folder.
  These agents get no hook, and their project instructions there are not the global ones.
- `skim init --uninstall` now removes the record of a hook script that an earlier uninstall left.
- `skim init --uninstall --agent cursor` no longer removes the hook script of Claude Code if the Cursor hooks folder is a link to its folder. The same is true for Copilot.
- `skim init --uninstall` no longer prints "Nothing to uninstall" for the other agents after a step failed.
- A normal Gemini call no longer writes a line in `hook.log`. A wrong `--agent` value and a failed hook now write one.

## [3.16.0] - 2026-12-25

`skim search` with several quoted words now shows the best definition of each file first.

**After the upgrade, run `skim init` again.** It updates the hook and the instructions of each agent that it finds.
Use the same `--agent` and `--project` options as the first time. Until you do this, `skim doctor` reports the old hook with exit code 1.

**Read this before you upgrade:**

- **`skim init --project` in the home folder now stops with an error and exit code 1.** It changes nothing there.
  In the home folder, the project folder of most agents is their global folder. A script that runs this command there must run `skim init` instead.
- **The `score` in `skim search --json` has a new scale for a search with several words.** The numbers are much larger than before.
  A script that compares `score` with a fixed number must change. Use `score` only to compare files in one answer.

### Changed

- `skim search` with several quoted words shows the best definition of each file first.
  A definition counts if its name holds two or more of the words. For example, `skim search "elision marker"` shows the function `elision_marker` before a comment.
  If no listed line shows the full name, skim prints a pointer: `def PATH:FIRST-LAST: NAME`.
- Files with such a definition come higher in the list. The order is now: words matched, file kind, words in one definition name, file name, count.
  Fields, enum variants, modules, C and C++ functions, Python variables and Go type aliases do not count. A file that skim does not parse gets no higher place.
- With `--json`, a file in this view has a new key `definition` (`name`, `line`, `first_line`, `end_line`) if it has such a definition.
  The `score` of this view has a new scale. Use it only to compare files in one answer.
- A search for one name, and each search with `-E`, `-F`, `-l` or `-c`, gives the same output as before.
- `skim init --project` now stops with an error and exit code 1 if the project setup is the global setup of an agent.
  This is so in the home folder, where `./.claude` is `~/.claude`. The error is `the project setup in this folder is the global setup of Claude Code`.
  A script that runs `skim init --project` in the home folder must run `skim init` instead.
  Before, the command changed the hook for all projects and did not say so.
- `skim init --project --uninstall` in the home folder removes only the instructions in that folder, for example `~/CLAUDE.md`.
  The global hook stays, and skim prints the command that removes it. Before, the command removed the global hook.
  In the home folder, `skim doctor` now names this command for old project instructions.

### Fixed

- `skim init` in the home folder no longer warns that the hook is also installed in the project. The warning told you to remove your only hook.

## [3.15.0] - 2026-12-25

**After the upgrade, run `skim init` again.** It updates the hook and the instructions of each agent that it finds, and it asks no questions.
Use the same `--agent` and `--project` options as the first time. For a setup in a project, run `skim init --project` in that project.
Until you do this, an old hook stays, and `skim doctor` reports it with exit code 1.

**What changes for your agent:**

- **Claude Code:** the hook works as before. If skim is missing or cannot start, your commands now run as typed. `grep` and `rg` always run as typed.
- **Cursor:** commands run as typed, as before. `skim init` removes the old hook entry of skim, because it had no effect.
- **Copilot:** commands run as typed, as before. `skim init` removes the old hook entry of skim and the allow entries that skim added.
  Run `skim init --agent copilot` in each project that has an old hook entry. Then restart open Copilot sessions.
- **Gemini:** commands run as typed, as before. The hook stays, and `skim init` updates it. The old hook script failed if skim was missing. The new one does not.
- **Crush:** commands run as typed, as before. Skim has no hook in Crush, and `skim init` updates only the instructions.
- To get shorter output in Cursor, Copilot, Gemini or Crush, type `skim <tool>`, or install the PATH wrappers with `skim init --wrappers`.
  A wrapper can also shorten output that a program reads through a pipe. Use `SKIM_PASSTHROUGH=1` if the program needs the exact bytes.

**Read this before you upgrade:**

- **`skim init` writes its changes at once.** Before, it asked first at a terminal. To see the changes without a write, use `skim init --dry-run`.
- **A script that reads the exit code of `skim git` must test for "not 0", not for "equal to 1".** If git fails, skim now ends with the exit code of git, for example 128.
- **A clean run of `eslint` or `golangci-lint` 1 prints nothing.** A script must not search for the line `eslint OK 0 issues`. Use the exit code.

### Changed

- `skim init` asks no questions and prints one line per agent. Use `--wrappers` to install PATH wrappers.
  Use `--permissions` at a terminal to add allow entries. Skim leaves your existing allow entries in place.
- `skim init --uninstall` lists the changes and asks once for the whole run. `--yes` and `--dry-run` ask nothing.
- A clean run of `eslint` or `golangci-lint` 1 prints nothing, as the tool itself does.
  If the tool has text on stderr, that text shows as it is, also a warning. Before, skim printed one line, for example `eslint OK 0 issues`.
- A failed run of `eslint`, `mypy`, `golangci-lint` 1, `biome` or `oxlint` has two text forms, and skim prints the shorter one.
  The first form is a summary by rule. The new form is a list by file, with the place, the message and the rule of each issue.
  Before, a long path made the summary of `eslint` up to two times as long as the text of the tool.
  With a very short message, the list of `golangci-lint` can be some bytes longer than the text of the tool.
- `skim mypy` and `skim golangci-lint` (version 1) show the message of each issue in both forms.
- The summary of a linter has one group for each rule and severity. Before, an error could show below the word `warnings`.
- `skim cargo build`, `cargo check` and `cargo clippy` never print more than plain cargo, and never the JSON that skim asked for.
  If the summary is not shorter, skim prints the text of cargo. With `--all-targets`, a message that cargo gives twice shows and counts once.
- Skim now counts its own hint line when it compares a short failure report with the text of the tool.
  So the report is not longer than that text. For a test tool, the failure context below the summary counts too.
  If the text of the test tool is not longer, skim prints only that text, one time and without a hint.
  This does not apply to `jest`, `playwright` and `cypress`, because skim asks them for JSON.
  For a linter that skim asks for JSON, the line counts in the choice between the two forms.
- In an AI agent, a failed `skim vitest run` prints the short text that vitest 4.1 and 5 choose there.
  Before, skim always asked for the long text, so its output was longer than the output of plain vitest.
  If the vitest config can choose the reporters, skim still asks for the long text.
- The hook and `skim rewrite` leave `grep` and `rg` as typed, also in a compound command.
  Skim saves nothing on these commands, and Claude Code showed a `skim grep` without a match as an error.
  `skim grep`, `skim rg` and the PATH wrappers work as before.
- `skim biome check --write` gives the number of changed files and of suggested fixes that biome skipped.
  `skim biome format --write` gives the number of fixed files, for example `biome OK (2 files formatted, 1 fixed)`.
- `skim mypy` says when an error stopped the check of the other files.

### Fixed

- The hook does not block a command if skim is missing, cannot start or is too old for the hook. The hook answers only calls from its own agent.
  `skim init` removes old Cursor and Copilot hook entries that have no effect. Uninstall lists the old files with its other changes. It removes them only after confirmation. User entries stay.
  If uninstall cannot remove one of these files, it names the file, does the other steps and ends with exit code 1.
  Skim removes the Copilot allow entries it added. `skim init --permissions` adds no entries for Copilot.
  Run `skim init` again to apply these changes. After init or uninstall removes a Copilot hook, restart open Copilot sessions.
  Claude Code shows no hook error when skim is missing. `skim doctor` reports old Cursor or Copilot hook entries and exits with code 1.
- If git fails, `skim git status`, `diff`, `log`, `show`, `fetch`, `push` and `commit` end with the exit code of git, for example 128 or 129.
  Before, the exit code was always 1. A script that tests for "equal to 1" must test for "not 0".
- `skim golangci-lint run` works with version 2. Before, it failed, because version 2 does not know `--out-format`.
  Skim now runs the typed command again and gives its text and its exit code.
- A `mypy` run with notes only gives exit code 0, as plain mypy does. The JSON format that skim adds makes mypy exit with 1.
- `skim biome` and `skim oxlint` read the JSON report of the current versions (biome 2.4 and later, oxlint 1.x).
  Before, a failed run gave the JSON report.
- A syntax error of `eslint` or `biome` shows in the list by file, with its message. Before, a failed run gave the JSON report.
- If a linter fails and the JSON report that skim asked for is empty, skim prints no `[]`, whatever the exit code is.
  Before, `[]` could show next to the error text, for example for a bad config file.
- `skim oxlint` and `skim biome` say when no file was checked. Before, they could print `oxlint OK 0 issues` or `biome OK 0 issues`.
- If you pipe the text of `biome format --write` into skim and it has a parse error, skim prints that text. Before, it printed `biome OK`.
- If you pipe biome text with an error into `skim biome`, skim prints that text and gives exit code 1. A piped JSON report with an error also gives 1.
  Before, skim could show `0 errors` for a syntax error, and the exit code was 0.
  This includes the text of a command line that biome refuses.
- If you pipe the text of `biome check --write` into skim, the summary gives the number of changed files and of skipped fixes. Before, both were missing.
- `SKIM_PASSTHROUGH=1 skim biome check` with piped text gives that text back. Before, it started biome and dropped the text.
  If skim gives back the piped text of a linter or of `cargo test`, the exit code is always 0, also if the text shows errors.
- `skim go test -cover` shows the coverage of each package. Before, a run that passed showed only the counts of the tests.
- If the short view of a `gh` view or list command is not smaller, skim runs the typed command. If that run fails, its text and its exit code show.
  Before, skim then printed the JSON of its first run and gave exit code 0.
- `gh run view --exit-status` and `gh run watch --exit-status` run as typed: the hook, `skim rewrite`, `skim gh` and the PATH wrapper change nothing.
  Before, `gh run view --exit-status` of a failed workflow could show a summary and give exit code 0.
- `skim mypy -O json` adds no text to the output of a clean run.
- `SKIM_PASSTHROUGH=1` now also works for the build tools without a terminal, for example in an agent or in CI.
  This applies to `cargo build`, `check`, `clippy` and `fmt`, and to `make`, `gradle`, `mvn` and `tsc`.
- With `SKIM_PASSTHROUGH=1` and an empty stdin, skim starts a linter without the format that skim adds.
  Before, `SKIM_PASSTHROUGH=1 skim golangci-lint run` gave the JSON report, or an error with version 2.
- With `SKIM_PASSTHROUGH=1` and an empty stdin, a test tool runs as you typed it, and its stdout and stderr stay apart.
  Each byte stays, also one that is not UTF-8, and stdout has no size limit. This applies to a linter too.
  Before, skim put the stderr text on stdout, with an extra empty line, and it started `pytest` with `--tb=short -q`.
- The line about hidden warnings on stderr now also shows for build tools that pass.
- Control characters in a message or a file name of a linter report show as text, for example `\x1B`.
- The hook leaves `oxlint -f <format>`, `mypy -O <format>` and the `--output.*` flags of golangci-lint 2 as typed.

## [3.14.0] - 2026-12-24

Skim now ends with the exit code of the tool that it runs. If `go test`, `pytest` or `make` fails, skim fails with the same code. If the tool passes, skim passes. A failed run also shows its cause, and it no longer looks like a success.

**Read this before you upgrade:**

- **A script or a CI job that reads the exit code of skim can need a change.**
  This applies to `skim go test`, `skim make` and other tools, and to commands that the hook or a PATH wrapper sends to skim.
  - **Test for "not 0", not for "equal to 1".** `skim go test` and `skim pytest` changed some codes to 1. Now the code of the tool stays, for example 2 from `go test`.
  - **Do not use skim to find a failure that the tool does not report.** Before, skim gave exit code 1 if the output had text such as `BUILD FAILED`, also when the tool gave 0.
    Now skim gives 0, so the next step after `&&` runs. If you need that check, search the output in your script.
  - **A step that passed before can fail now.** Before, `skim go test` gave 0 for test code that does not compile. `skim go test` and `skim pytest` could also give 0 when a signal stopped the tool.
    Now these runs fail. You can remove a workaround that searches the output for `FAIL`.
  - **In a pipe, keep the exit code of the tool yourself,** for example with `set -o pipefail` in bash. Piped text has no exit code.
    For the text of a test tool, a word or a count that names a failure gives exit code 1.
- **A script that reads the error text of a failed tool from stdout must also read stderr.**
  Before, skim moved the stderr text of some failed tools to stdout, for example of `pytest`, `go test`, `vitest`, `jest`, `eslint` and `npm install`.
  Now this text stays on stderr. To get both, use `2>&1`.
- **`skim vitest run` does not write the JSON report file** that `outputFile` in the vitest config names.
  If a later step reads that file, use `SKIM_PASSTHROUGH=1`.
- **If you use Crush, run `skim init` one time in each project.** This removes an old entry that can stop Crush from starting.

### Changed

- A clean run of `eslint`, `ruff check`, `oxlint`, `swiftlint` and `golangci-lint` prints one line, for example `eslint OK 0 issues`.
  Before, skim could print an empty JSON report.
- `skim rubocop` now counts convention and refactor issues as warnings.
- `skim go test` prints the text of Go for a run that passes if that text is shorter than the summary.
  A run with skipped tests keeps the summary, because the text of Go does not give the skip count.
- A good `pytest` run with warnings gives the normal summary. Before, it gave the text of pytest.
- The hook works in Claude Code. In Cursor, Copilot, Gemini and Crush, `skim init` sets up the instructions, and commands are not changed yet. The README, the usage guide and `skim init` now say this.
  The installed instructions of these agents no longer say that a hook is active. Run `skim init` again to update them.

### Fixed

- **A failed run no longer looks like a success (#767).**
  Before, `skim go test` printed `pass: 0 fail: 0` and exit code 0 for test code that does not compile.
  Plain `go test` gives exit code 1. The hook changes `go test` to `skim go test`, so an agent could take broken code for good code.
  We then checked each test, build, lint, package and infrastructure tool that skim reads.
  Now a tool that fails always gives an exit code that is not 0.
  Skim prints a short summary of a failed run only if the summary holds each cause. If not, skim prints the text of the tool.
  The stderr of a failed tool always shows, once. If a failed tool prints only on stderr, skim no longer puts an empty line in front of the text.
  This also corrects other tools:
  - `cargo test`, `pytest`, `vitest`, `jest`, `playwright` and `cypress`: a crash, a coverage limit, a file that does not load or an error outside a test now shows.
    Cypress runs with more than one spec file show the failures of all files.
  - `pytest`: the summary lists each failed test one time, with its file, for example `a_test.py::test_a`. Before, a failed test could show two times.
  - `go test`: a test that fails one time and passes later (`-count=2`) stays a failure, with its log. A panic outside a failed test shows.
  - `dotnet test` and `swift test`: skim now counts all projects and all test classes, and Swift Testing. Before, it counted only the first one.
    The comments of a Swift Testing issue show below it.
  - `cargo build`, `cargo check`, `cargo clippy`, `cargo fmt` and `tsc`: no `OK` or `errors: 0` for a failed build.
    A cargo error shows the label of its place, for example ``expected `i32`, found `&str` ``.
    An error that one line can not explain, for example a linker error, shows the full text of the compiler.
    If tsc prints detail lines below an error, skim prints the text of tsc.
  - `make`, `gradle`, `mvn`, `black`, `dprint`, `gofmt` and package installs: a failed run now gives the text of the tool.
  - `npm`, `pnpm`, `yarn`, `pip` and `cargo audit`: no zero counts for a failed command.
  - `terraform`: exit code 2 means "changes found" only for `plan -detailed-exitcode`.
  - `eslint`, `ruff`, `rustfmt`, `mypy`, `rubocop`, `swiftlint`, `oxlint` and `biome`: a file that does not parse, and an error with no rule or line, now show.
    If a rule name does not tell the finding, for example `misc` of mypy or `govet` of golangci-lint, a failed run gives the report of the tool with each message.
    If the JSON report that skim asked for is empty, skim no longer prints `[]`. This applies to the exit code that the linter uses for findings: 2 for `swiftlint`, 1 for the others.
    For other exit codes, for example 2 for a bad config file, `[]` can still show next to the error text.
  - `npm audit`: each advisory of a package has its own line and its own severity. Before, skim showed one advisory for each package.
- If a signal stops a tool, one stderr line now says that the output may be partial. Before, build tools and most test tools had no such line.
- Skim now adds up all reports of `vitest`, `jest` or Playwright in one output, for example from a workspace. Before, it read only the first report.
- `skim vitest run` prints the counts for a run that passes, and the text of vitest for a run that fails.
  So a failed run shows the difference of a `toEqual`, the error of a hook and an error outside a test.
  With vitest 5, this also brings the result back, and no `.vitest/` folder stays in the project.
- `jest`, Playwright and Cypress: if the summary holds each failure, the JSON report that skim asked for does not follow it.
  Playwright failures show each error of a test. A failed Playwright run with a flaky test or with printed text gives the JSON report. A `null` field in a `vitest` or `jest` report does not hide the summary.
- `skim go test` leaves `-args` and all arguments after it to the test program.
  With `-bench` or `-list`, it prints the text of Go. Before, the benchmark results and the list were missing.
- `skim dotnet test` keeps the summary if one project has no matching test. If no project runs a test, skim prints the text of dotnet.
- `skim cargo test` shows a compile error as the text of the compiler, not as JSON.
- Skim now says how many warnings on stderr it does not show.
  This applies to test, lint, package and infrastructure tools that pass. One stderr line gives the count and names `SKIM_PASSTHROUGH=1`.
  If a `go test` run gives the text of Go, that text holds the warning itself.
- An open socket on stdin that sends nothing for 300 ms no longer stops skim. Skim runs the tool and prints one notice.
  A pipe that stays open and sends nothing still waits. On Windows, a socket still waits too.
- A larger `--tokens` budget on a folder, a glob or a list of files no longer shows fewer files (#760).
  Before, one file that was too large could remove itself and all later files, and some budgets showed no file at all.
  Skim now cuts such a file and counts its hidden lines.
  This also applies to files with an unknown extension and to runs with `--max-lines` or `--last-lines`.
  With `--last-lines`, skim keeps the end of each file, and it omits the files at the end of the list first.
- `skim git log` now says when it hides commit bodies (#761).
  One stderr line gives the count and names `SKIM_PASSTHROUGH=1`.
  There is no line if no listed commit has a body, or with `--oneline`.
- `skim init --help` now says that `skim init` sets up each agent that it finds.
- Your own ask and deny rules now also hold for commands that skim changes (Claude Code).
  When one of your rules matches the command that you or the agent typed, skim leaves the command as typed.
  Deny rules for file paths, such as `Read(./private/**)`, also hold for `cat`, `head`, `tail`, `grep`, `rg`, `wc`, `ls`, `find` and `git diff`.
  The files of a `grep` or `rg` command also count when `-e` or `-f` gives the search pattern.
  Rules from command line flags or a server are not visible to skim.
- `skim init` no longer writes a Crush entry that can stop Crush from starting.
  `skim init` and `skim init --uninstall` remove the old entry from `.crush/crush.json` of the project and of your home folder. All other content of the file stays.
  To correct a project, run `skim init` one time in its folder.
- `skim init --permissions` no longer writes `policies/skim.toml` for Gemini CLI, because Gemini CLI reports an error for this file.
  `skim init --agent gemini` and the uninstall remove the old file if it did not change.

### Documentation

- The README and `skim git diff --help` now say that skim prints git's own diff when the skim view is not smaller.
- The README no longer lists an MCP server mode, because skim does not have one.

## [3.13.0] - 2026-12-23

Commands such as `git push`, `npm install` and `cargo fmt` now run exactly as you typed them. The rewrite hook does not change them. When an agent runs `cat` on a code file, it gets the exact file.

**Read this before you upgrade:**

- **`skim proxy` is not in the prebuilt binaries.** If you set an agent to use `skim proxy`, remove that setting before you upgrade.
  Otherwise the agent still sends its requests to the old address.
  Version 3.12.0 is the last release with `skim proxy` in its prebuilt binaries.
- **`skim rustfmt FILE` now changes the file**, as `rustfmt FILE` does. Before, skim added `--check`, and the file did not change.
  To check only, type `skim rustfmt --check FILE`.

### Changed

- When an agent runs `cat` on a code file, it now gets the exact bytes of the file (#757).
  Before, the hook showed the `pseudo` view, which leaves out some types, decorators, semicolons and comments.
  Text that an agent copied from that view did not always match the file.
  The view saved 2.0% of the tokens on 2,468 code files.
  This applies to the rewrite hook of Claude Code, Cursor, Gemini CLI, Copilot CLI and Crush, and to the after-run hook of Claude Code.
  A `cat` command that names a code file and other files also stays raw.
- These reads do not change: `skim FILE --mode=pseudo`, `head`, `tail`, and `cat` of declaration files only (`.d.ts`, `.pyi`).
- `skim discover` gives `cat` of a code file the status `raw by design`, and counts no possible saving for that command.
- The installed instruction text states the new `cat` behavior. Run `skim init` again to update it.
- The docs state measured reductions for `pseudo` (2.0%) and `minimal` (1.7%). They replace the targets 30-50% and 15-30%.
- The proxy and its compression layer are on hold. GitHub Releases, npm, and Homebrew binaries do not include the proxy. The release binaries are smaller.
  `skim proxy` exits with code `1` and reports `'proxy' requires a build with --features proxy`.
  Shell completions do not list `proxy`. `skim log` works as before.
- Crush now asks as usual for commands that skim changes.
- The hook leaves installs, in-place edits, `git commit`, `git push`, `git fetch`, `terraform apply` and `docker build` as typed.
- The hook also leaves `wget` and write calls to `gh api` and `aws` as typed.
- The hook leaves `curl` as typed when the command selects a method, sends data or writes a file, for example `-X DELETE`, `-d` and `-o`.
- The hook leaves `aws` commands that write the result to a file as typed, for example `aws s3api get-object`.
  Before, skim added `--output json` to them.
- The hook leaves commands as typed when the original launcher selects the program. Supported `npx` checks use the project's tool.
- Supported commands can still get an after-run view.
- For old `skim proxy` records, the default `skim stats` view uses the label `skim`. `skim discover` uses the label `(other)`.

### Fixed

- `cargo fmt --check` reports unformatted code again.
- Skim runs the typed subcommand of `npm`, `yarn`, `pnpm`, `ruff`, `golangci-lint`, `biome` and `dprint`.
- Skim shows stderr text when the tool produces no stdout and there is no summary to show.
- `git log` shows the patch for `-p`, `-U<n>`, `--cc` and `-L`. Options that skim does not know now give the output of Git.
- `git diff` and `git show` keep all content with `--word-diff`, `--output-indicator-new`, `-old` and `-context`, `--patch-with-stat` and `--patch-with-raw`.
- `gofmt FILE` prints the formatted source again. Before, the hook added `-l`, and the output was only a list of file names.
  `skim gofmt FILE` and `skim prettier FILE` also run as typed. Skim does not add `-l` or `--check`.
- An output flag that skim adds stays before `--`.
- A wrapper link without arguments runs the tool. It does not show the help of skim.
- Failed lint commands show diagnostics, not an OK summary. Skim keeps `pytest` exit codes 1 to 5.
- `env PROGRAM ARGS` runs the program again (#758).
  Before, the rewrite hook changed `env node a.js` to `skim env node a.js`, which did not start `node`: the output was empty and the exit code was 1.
  The hook does not rewrite this form now, except when the shell can still change a word up to the program, as in `env "$TOOL" a.js`. That form also runs the program.
  A typed `skim env PROGRAM ARGS` runs the program with all its arguments, also `--json`, `--show-stats` and `--help`. The program keeps the terminal, and its output is live.
  `env`, `printenv` and `printenv NAME` do not change. For the value of one variable, use `printenv NAME`: `skim env NAME` reads NAME as a program, as `env` does.

## [3.12.0] - 2026-12-23

Skim now finds functions that are declared inside other functions, for example `const addTax = (price) => { … }` in the body of `checkout`. This applies to functions that a variable holds, in TypeScript, TSX and JavaScript. Skim found nested `function name() {}` declarations before.

If `addTax` is inside `checkout` in `src/cart.ts`, skim prints its text:

```text
$ skim search addTax --def -g src/cart.ts
def src/cart.ts:2-4:
  const addTax = (price: number) => {
    return price * 1.2;
  };
calls: 1 line in 1 file
src/cart.ts:5: [checkout] return items.map((item) => addTax(item.price));
total: 2 lines in 1 file, all listed or counted; 1 files searched, 0 left out
```

Version 3.11.0 gave `def: none in labelled files` for the same file.

**What looks different:** a name can have more definitions than before. If a name now has two definitions, `skim search NAME --def` lists both and does not print the text. To read one:

- If the definitions are in different files, add `-g FILE`.
- If they are in the same file, use `skim FILE --symbol NAME`. It prints each one.

### Added

- `skim search NAME`, `skim search NAME --def` and `skim FILE --symbol NAME` find function variables inside blocks in TypeScript, TSX and JavaScript (#657).
- For calls inside the block, `skim search` and `skim graph callers` can show a function variable's definition line. The file must have one definition of the name. Search requires two or more definitions across all files (#657).
- If `skim graph path` finds no chain and the start name has function variable definitions inside blocks, it reports their count. The notice says their calls show under the function or class around them, or at file scope (#657).

### Changed

- Search is faster in files with many local functions.
- `skim graph impact` does not list the declared name of a function variable inside a block as a reference (#657).
- Search and graph do not mark a call with a nested `function` definition if the call lies outside that definition's block in TypeScript, TSX or JavaScript (#657).

### For users of the `rskim-core` library

The public struct `Declaration` has a new public field, `scope: Option<Range<usize>>`. The command line has no such change.

- Code that builds a `Declaration` with a struct literal no longer compiles. Add `scope: None`, or the byte range of the block if the declaration is a function inside a block.
- A pattern that names each field of `Declaration` no longer compiles. Add `..` or `scope` to the pattern.
- `declarations()` now also returns function variables inside blocks in TypeScript, TSX and JavaScript (#657).

## [3.11.0] - 2026-12-22

This release has updated git and TLS libraries. Your commands give the same results, and a damaged git index now gives a clear error in place of a crash.

### Changed

- `gix` is at 0.90 (was 0.72) and `rustls` is at 0.23.46 (was 0.23.40). The results of `skim search`, `skim graph` and `skim heatmap` stay the same (#751).
- `skim search` and `skim graph` no longer read the global and system git configuration to open the repository, so an error in those files does not stop them. The ignore rules that `core.excludesFile` names still apply (#751).
- `skim search` and `skim graph` stop with exit code 2 for a repository with a format version that they do not know, as git does. They also stop when the repository has an `extensions.objectFormat` line but not format version 1. git also stops there if the format version is 0, but it reads a repository that has no format version line (#751).

### Fixed

- `skim search` and `skim graph` stop with exit code 2 and one error line when the git index file is empty or cut to a few bytes. Before, they crashed with exit code 101 (#751).
- `skim search` and `skim graph` stop with exit code 2 when the shared part of a split git index is missing. Before, they left out the tracked files that only the index lists, with no message (#751).

## [3.10.0] - 2026-12-22

### Changed

- A usage error of `skim search` now ends with the full command that works, for example `run: skim search -l foo -g 'src/**'` for `skim search -l foo src`. It covers a path after the pattern, `-l` or `-c` with a list of words, `-l` or `-c` with `--all`, `--full` or `-C`, and the `skim FILE` flags `--tokens`, `--max-lines`, `--last-lines`, `--mode` and `--line-numbers`. The command holds the arguments of the user, quoted for sh, bash and zsh. If skim cannot build a safe command that runs, the message does not change. The exit code stays 2 (#748).
- An error of `skim heatmap` does the same for `--tokens` without `--map`, a folder (`--path DIR`), the repository root, `--root DIR FILE`, `-C DIR FILE` and `--file FILE`. The exit code stays 1 (#748, #700).
- When a relative path is not in the history, `skim heatmap` says that the path resolves from the current folder. If HEAD has the file at the repository root, the error ends with the command that has the absolute path (#700).

## [3.9.4] - 2026-12-19

### Fixed

- The `--mode=pseudo` and `--mode=minimal` notice now says which comments these modes remove: non-doc comments outside functions and the module header. The old notice said "non-doc comments below the module header", but comments inside functions stay in every language (#742).
- `--mode=pseudo` and `--mode=minimal` keep the comments inside a function. Before, they removed the comments of a function with no block body (a JavaScript or TypeScript arrow function with an expression body, a C# or Kotlin `=` / `=>` member, a Bash `f() ( … )` function, a Python `lambda`), and in Ruby the comment on the first line of a method outside a class (#742).

## [3.9.3] - 2026-12-19

### Fixed

- Skim writes its one-line stderr notice before the output, not after it. An agent tool that joins stdout and stderr and shows only the start of a large output now shows the notice. This applies to file reads (`cat`, `head` and `tail` rewrites, direct reads, `--symbol`, multi-file and directory runs), `--json` views, the `compressed output (exit N)` hint, test failure output, build diagnostics, `git show REV:PATH --mode` and `skim search` notes. The output bytes and the exit codes do not change. Because the notice comes first, it is now also printed when the reader of stdout stops early. A closed stderr no longer stops these commands with a panic. `skim graph` notices and the notices of a streamed command that is stopped by a signal stay after the output.

## [3.9.2] - 2026-12-15

### Fixed

- `skim search` names the first extra argument when a command gives more than one pattern, and says that it takes no path; choose files with `--root DIR` and `-g GLOB` (#696). Before, the message did not name the argument. The argument is escaped and cut at 64 bytes, with the count of the hidden bytes.

## [3.9.1] - 2026-12-14

### Fixed

- `skim -n` on a Markdown file in structure, signatures or types mode puts each source line number on its own heading line (#717). The blank lines between headings have no number. Before, each heading moved the later numbers one more line up, and the last headings had no number.
- Markdown views with `--max-lines` or `--last-lines`, and the cut default view of a large Markdown file, count the hidden source lines in the elision marker (#717). In a view with a line limit, the blank line between two shown headings becomes a marker when source lines between them are hidden. Headings on adjacent source lines stay in the view and do not become markers. Cache entries from 3.9.0 miss one time.

## [3.9.0] - 2026-12-13

### Added

- `skim graph impact NAME` lists calls, references and imports by name (#659). Two symbols with the same name both count. Only callable holders start the next hop. A reference or import cap does not discard calls.
- `skim graph impact PATH` lists uses of the top-level declarations in one file by name (#659). It does not list the files that import PATH. PATH is UTF-8 text relative to the graph root. Barrel re-exports, anonymous default exports, members and C or C++ declarator names supply no seeds.
- `skim graph impact` keeps up to 1,024 reference and import rows per file and 4,096 in all (#659). The unreleased NAME bounds were 128 and 512. Above a bound, impact drops only those rows, and complete is false.
- `skim graph cycles` finds static import cycles in TypeScript, JavaScript and Python (#659). It reports groups, self-imports and whether each group contains a load-time cycle. JSON gives each internal pair and its kinds.
- The search scoreboard checks import cycles on all four pinned corpora (#659). It checks groups, pairs and examples against frozen answers and an independent oracle. It tracks the resolved share and parse costs.

### Changed

- The partners line of the `skim heatmap <file>` card is now `partners, tests first (confidence, shared commits):`. `skim heatmap --help` has a new CONFIDENCE section that defines the weighted confidence.
- The guidance that `skim init` writes into agent instruction files names `skim graph callers`, `skim graph impact` and `skim graph path` (#712). It tells the agent to use `skim search` for the definition or callers of a name and for the file of a concept. It tells the agent to use `rg` for exact line or file lists. The guidance is 15 lines shorter.

### Fixed

- `skim -h` and `skim --help` now say that `--symbol NAME` on a Markdown file prints the section with the heading NAME (#712). Before, the long help said that `--symbol` is not available for Markdown.
- `skim heatmap --diff` no longer says "not found in git history" for a file that an exclude filter leaves out (#713). A file left out by the default excludes, for example `CHANGELOG.md`, gets its own warning that names `--no-exclude`. A file left out by `--exclude` gets its own warning too.

## [3.8.0] - 2026-12-11

### Changed

- `skim stats` shows the dashboard by default. By Command merges rows with the same label. Use `--ledger` for the net token ledger (#692).

### Fixed

- The npm launcher reports a missing platform package and exits with status 1 (#689).
- Postinstall checks the downloaded package against registry metadata and follows only HTTPS redirects.
- Signatures and types keep the `export` prefix on the TypeScript and JavaScript declarations that each view shows (#693).
  For example, signatures now prints `export function add(a: number, b: number): number` instead of `function add(a: number, b: number): number`.
  In both views, `export` is positive evidence only. A declaration without it can still be exported.
  The views do not add the prefix for `export { h }`, `export { h as k }`, `export default h;` or `export = h;`.
  They do not add it for `export import` or CommonJS `module.exports = { h }`.
  The pinned grammar treats `export` alone on a line before `function f` or `class C` as a separate statement.
  The declaration line has no `export`, as in 3.7.0.
  After an upgrade, cached views from 3.7.0 miss once.
- `skim heatmap <file>...` keeps the other cards when a path fails (#690).
  Skim prints one stderr line for each distinct failed path, and the line names the full path.
  A mixed run exits 1, but multi-file reads exit 0 on partial failure.
  JSON stays at version 2 and adds `card_errors[]` after `cards` only if paths fail and cards print.
  Each entry has `index`, `arg`, `kind` and `message`.
  When Git fails to find the repository root, the path prefix or the history, the Git error text in that line is now one short line.

## [3.7.0] - 2026-12-04

### Added

- `skim graph callers NAME` lists calls by name. `skim graph path A B` gives one shortest chain within three hops. Ties go to the first `(path, line)` sequence from A. A chain is `name_only` if any hop is `name_only`. Skim counts the other shortest chains, with a cap of 32 chains total. Exit codes: `0` a call or chain was found, `1` no call or chain, `2` usage error, invalid root, unreadable repository or a result that cannot be written, `141` the stdout pipe closed. See the [graph options and exit codes](README.md#code-graph-skim-graph) (#659).
- The graph skips C++ qualified calls and template calls, scoped Java constructors, and C# generic calls. These forms are outside `complete`.

### Changed

- `skim graph` now routes to the subcommand, not to a file named `graph`. Use `skim ./graph` to read that file.
- The graph uses a 32-file parse window. It merges results in path order and caps live edge and task records at 786,432.
- A graph re-read checks at most 8,192 overlap candidates per file. Skim reports how many files exceed the bound and marks the result incomplete.
- Search and graph text output now use the singular clip marker `…[+1 byte]` when they omit one byte.

## [3.6.0] - 2026-12-03

### Changed

- When a bounded read steps down to the signatures view and the types view also fits, skim serves the view that keeps more declarations. A tie keeps signatures. This holds for the default output limit, for `--tokens` on one file and for a multi-file run, which counts all its files. A typed `--mode=signatures` is not changed. The notice names the served view. Before, a file with 39 types and 1 function got the 1-line signatures view, although its types view fit (#683).

### Fixed

- `skim git diff` keeps the function or type that git names after each `@@` hunk header in the raw-hunk view. That view serves files with no parser, files over 100 KB, files after the first 200, and files where the AST view falls back. It also keeps the header of a single-hunk file when git names a section. The `--json` patch keeps the section too. Before, skim printed only the line numbers, and the reader could not see which function a hunk changed (#680).
- With `--tokens N`, the stderr view notice names the view that skim served. Before, it named the requested mode (`structure view: bodies removed`) also when the budget made skim serve the signatures view or a cut types view. A warm cached read and stdin give the same notice. A multi-file run whose files serve different views names each view with its own file count (#681).
- `--mode=signatures` on TypeScript and JavaScript shows an arrow function or function expression with the name it gets from `const`/`let`/`var`, a class field, an object key, an assignment or `export default`, and without its body. A wrapped value at the top level of the file, such as `const Card = memo((p: Props) =>`, shows too, when each callee is a name or a dotted name. Callbacks in a function body, call chains and IIFEs show nothing. Before, each arrow showed without its name, an expression body showed, and each callback showed as a bare line such as `() =>` (#679).
- `skim heatmap <path>` gives the card of a named file that the default excludes match, such as `CHANGELOG.md` or a lock file, with no flag. Before, it printed `left out by the default excludes; --no-exclude keeps it`. The ranked views keep the default excludes, and `--exclude` still leaves out a named file (#671).

## [3.5.0] - 2026-12-02

### Added

- `skim discover` measures possible token savings from stored session results. It compares Read text with its structure view after it removes consecutive line numbers. It uses the after-run parsers for Bash and subtracts the cost of the notice. For Bash, it uses stdout if both streams belong to one result. Otherwise it uses the stored text. Logs can contain only part of a result. The Grep tool adds bytes and tokens but no savings. Other tools add only bytes.
- The default report has at most 30 lines. Each command label has one row per list. Its status is `rewritable`, `raw by design`, `unhandled`, `already compact`, or `served by skim`. For a served command, the label uses a known skim command name or a rewrite rule name. A file-read origin tag can supply only `cat`, `head`, or `tail`. `RAW_BY_DESIGN_TOOLS` lists `df`, `du`, `find`, `grep`, `ls`, `ps`, `rg`, and `wc`. A command not already served by skim gets `raw by design` if it has one segment and one recognized head from that list. Other statuses can depend on `PATH` and the working folder of the run.
- The report prints no command text, patterns, prompts, or result text. The default text has no file paths. Only `--detail files` shows Read paths. Only `--debug` shows session paths, on stderr. `SKIM_DEBUG=1` alone shows no paths. Skim replaces the home prefix with `~`, cuts paths at 120 characters, and then escapes them. `--no-truncate` removes only the Read path cut in `--detail files`. The files list combines paths with the same display text before it counts or limits rows.
- Three bars show counts and thresholds. A3 uses a 10% threshold for the `grep` and `rg` share of stored Bash tokens. A5 uses 10% for `git diff`. Both use results from commands with one segment and one recognized head. A4 uses 5% for the re-run share of views, with a window of five tool calls. A zero denominator gives `no data` in text.
- The footer counts files read, skipped, and left out. It also counts bad lines, unmatched results, unknown Read prefixes, results without a measurement, and limits that remove data. If a scan finds no calls and leaves data out, the text report shows the counts on one line. Only the Claude scan contributes to bad lines and unmatched results. Each file from another provider adds zero to both. Crush contributes calls but no results. Skim counts subagent files but does not read them.
- The scan limits each run to 10,000 session units and 2,000,000 call and result pairs. It selects up to 1 GiB by listed size. Text providers read whole files within their per-file cap, even if the files grow after the list step. Each file and the whole run admit up to 4,096 distinct labels before fallback to `(other)`. The scan limits Claude files to 1 GiB each and their lines to 16 MiB. Each Claude file can have at most 100,000 pending calls and 48 MiB of pending call data. Other provider files have a 100 MiB cap. Cursor lists keys and byte lengths first and reads no value above its cap. Each transform or token count has a 1 MiB input cap. The Read memo holds up to 4,096 entries per session. Claude scans use up to eight threads. Other session units run one at a time.
- `skim discover` starts no process, opens no path from a Read call, and writes no file. It reports rows, net tokens, and session coverage from a read-only analytics join. If the database is absent or the join fails, the report says `no skim data`. The behavior of `skim stats` does not change. On Unix, a closed stdout pipe gives exit 141. A process abort inside a grammar can end the run.

### Changed

- **Breaking change:** `skim discover --json` replaces version 1 with one line of JSON with `version: 2`, also for an empty report. Each list has `total` and `shown` in `counts`. The default lists show up to six other tool families and eight rows per command list. Use `--detail commands`, `--detail families`, or `--detail files` for up to 25 rows per list in that view. Text lists show the exact number of hidden rows. JSON always includes `non_rewritable_commands`.

### Fixed

- A typed `--mode=signatures` or `--mode=types` read ends its output with a newline, for one file, a file list, a directory or stdin. Two reads in a row no longer join two declarations on one line. A `--tokens N` read counts that newline.
- `skim heatmap <path>` exits 1 for a folder or a path that is not at HEAD or in its history (a typo, or an untracked file), with a "did you mean" hint when one tracked path is near. Before, these printed `not in history window` with exit 0, as for a real file with no commits in the window.
- A warm read no longer serves the old view of a file that changed within the same second: the cache key holds a hash of the file content, not its modification time.
- Two reads of one file with different languages (`--language`, or two links with different extensions) no longer share one cache entry. Before, the second read could serve the view of the first language.

## [3.4.0] - 2026-12-01

### Added

- `skim search NAME --def` prints the source text of a unique definition when the search can confirm it. Use `--json` for exact source bytes within the limits.
- `skim FILE.md --symbol "Heading"` prints a Markdown section with its subsections. If the name matches more than once, skim prints numbered blocks.

### Changed

- A net token ledger of 30 lines or fewer replaces the default `skim stats` dashboard. Use `--detail command`, `--detail project` or `--detail session` for more rows. Use `--verbose` to add the earlier dashboard sections.
- `skim stats --format json` prints one line with `version: 1`, `ledger` and `counts`. It omits `by_original_cmd`.
- An unknown `skim stats` flag or invalid value exits 1 with a usage line. `--clear` together with `--since`, `--detail` or `--format` gives the same result and deletes no row.
- `skim stats` no longer runs a one-time cleanup. It opens the database read-only and creates no database file. Only `--clear` writes. Stats shows the empty ledger if the database is absent, has zero bytes and no sidecars, or has a WAL file but no SHM file at open time. Stats retries a changed closed WAL snapshot and exits 1 if the retries do not succeed.
- With no `--tokens` budget, full-mode reads with `--max-lines` or `--last-lines` use the requested lines as the ledger baseline. `--show-stats` still uses the whole input.

### Fixed

- `skim doctor` reports a verified copy of the current binary first on `PATH` as an advisory (`same bytes as the running binary`), not drift.
- Skim passes `--help` and `-h` after `--` to the wrapped tool.
- On Unix, selected read-only queries run without stdin after 300 ms on a silent pipe or socket; Windows still waits.
- Skim reads an existing path with glob characters literally and suggests `--no-ignore` only if it finds a match without ignore rules. If that check stops at its 10,000-entry limit, skim reports the limit and suggests `--no-ignore`.
- `skim git show <rev>:<path>` preserves blob bytes, including binary data and text that is not UTF-8, up to the 64 MiB capture limit.
- In passthrough mode, `skim -` and `skim log` copy stdin bytes unchanged.
- Output size limits count LF, CRLF and lone CR as line ends in raw text cuts.
- Default views count the final newline in the character limit, and headerless views keep file bodies on separate lines.
- Default multi-file cuts use spare space to show more content within the same limit.

## [3.3.0] - 2026-11-24

### Added

- `skim heatmap --since` accepts a date in `YYYY-MM-DD` form and uses 00:00 UTC on that date.
- `skim heatmap --map` shows file stats and up to 12 `kind name:line` rows from HEAD per file in hotspot order. A `+N more` line counts extra names. TypeScript and JavaScript include top-level `const` names. Data formats have no symbol rows. In a partial clone, the map does not fetch missing blobs for HEAD reads. Use `--tokens N` to set the text map's budget (default 1,000; range 1 to 10,000,000).
- Agent guidance includes `skim heatmap --map` for a repository outline.

### Changed

- Heatmap ranks hotspots by commits in the window × text lines at HEAD. If scores match, more commits come first. If both values match, skim sorts by path, lowest first. In a partial clone, HEAD reads do not fetch objects. If Git cannot turn off these fetches or if HEAD data is not available, skim warns and ranks by commits. JSON version 2 adds `files[].lines`, `files[].score` and `left_out.not_at_head`.
- Fix risk leaves out doc files and non-code folders by default, as hotspots do. The text view and `left_out.fix_risk` count only eligible rows. Use `--include-docs` to keep them.

### Fixed

- `--window all` and `--since 0` set no date cutoff. An unknown `--window` preset exits 1 and lists `sprint`, `month`, `quarter`, `half`, `year` and `all`.
- Heatmap joins file history across renames that Git reports. When HEAD data is available, paths that are not regular files at HEAD stay out of the ranked file lists. File cards can still show their history.
- Path text in all heatmap views shows the same form.
- Heatmap does not stop when stderr is closed.

## [3.2.1] - 2026-11-23

### Fixed

- A deeply nested Markdown file no longer stops skim; skim prints its text unchanged. The default output limit still applies.

## [3.2.0] - 2026-11-22

### Fixed

- `skim heatmap <file>` counts the large commits that touch each named file. If none touch a shown file, skim omits the coupling warning. An excluded file card names the filter.
- Hook files stay inside the project.

### Changed

- With `--project`, skim refuses an agent folder or config-file link that leads outside the current folder. Remove the link, or run from the folder that holds the real agent folder.
- `skim heatmap` refuses an `--exclude` pattern that is not a valid glob. It exits 1 and names the pattern on stderr. Before, skim skipped the pattern with no message.

## [3.1.0] - 2026-11-20

### Fixed

- **`.tsx` files use the TSX grammar in every view** (#571). The structure, signatures, types,
  minimal and pseudo views parse a `.tsx` file with the TSX grammar. Before, they used the
  TypeScript grammar, which reads JSX as a type assertion, so a view could lose the
  declarations after JSX. This also applies to `--tokens`, the default output limit, stdin
  with `--filename x.tsx`, `git show <rev>:<path> --mode` and the after-run hook view of
  `cat x.tsx`. This removes the `.tsx` known limit of the 3.0.0 `--symbol` entry. Other files
  give the same output as before. Stdin without `--filename` keeps the TypeScript grammar.
- **An explicit list of files keeps command-line order** (#584). `skim b.ts a.ts` prints
  `b.ts` first, as `cat b.ts a.ts` does. Before, skim sorted the whole list. A glob or a
  directory is sorted by path inside its own argument. A direct `skim` list compares resolved
  path text and keeps the first match. `z.ts` and `./z.ts` count as two paths.
  `SKIM_PASSTHROUGH=1` uses the same order.
- **A rewritten `cat a.ts b.ts` prints one `// path` header per file** (#584). Before, the
  rewrite added `--no-header`, so the files ran together. The one view notice on stderr
  prints also when skim changes no file body, because the headers are not in the `cat`
  output. The notice names the headers, and its file count includes only the files whose
  body skim changes. The same notice prints for every rewritten read of two or more files:
  `cat`, `head -N` and `tail -N`. Rewritten commands keep repeated operands, as the
  original commands do. Their headers are not in the `==> path <==` form that `head` and
  `tail` print. The after-run hook still does not compress `cat` of two or more files.
- **env view: mask every value.** The env views apply the value mask to every
  output form. Lines that the mask hides from text on stdin are counted in the
  view.
- One `--tokens N` budget now covers the whole multi-file output, with headers, line numbers and markers.
- `SKIM_PASSTHROUGH=1` now gives the full output for an explicit list of files.
- `--tokens N -n` keeps the cut view and its elision marker with source line numbers.
- `skim search` explains a repeated subcommand before a second pattern. It exits 2 and says to drop the extra `search`.
- Global Cursor installs and uninstalls leave project guidance and `.cursorrules` unchanged.
- Cursor guidance upgrades keep user text without extra rule headers. Guidance updates keep existing file permissions.
- Uninstall keeps shared guidance while another configured agent still uses it.
- `skim init --uninstall` removes skim guidance even when no skim hook is installed in that scope.
- Agent config backups use the config file name plus `.bak`, such as `hooks.json.bak` and `crush.json.bak`.
- `skim search` exits 2 when a word query (several words in one argument) has `-C`, `--all` or `--full`. Before, these flags had no effect on the word view. With `-F` or `-E`, the flags apply as before.

### Added

- `rskim_core::transform_with_line_map_for_path(source, language, path, config)` and
  `rskim_core::Parser::new_for_path(language, path)`. The `language` argument always sets the
  language. The path only selects the grammar: the TSX grammar for a `.tsx` path.
- The word view lists called definitions by name when a listed source file calls them and their name holds a query word. It uses only files already parsed and skips definitions in listed files. These are name links, not resolved calls.
- With several definitions, identifier call lines can show `(def N)`, the definition's name line. Every call match on a line must fit the one definition of the name in its file. A plain call needs a free function and no import of that name. A `self`, `this` or `Self` call needs a method. This rule covers Rust, TypeScript, JavaScript, Python and Go only. If any call line is assigned, the clash note counts assigned and other call lines.
- Global guidance for Kiro, Roo Code, Cline, Augment and Windsurf when their root folders exist. These agents get no hooks.
- A **Guidance** section in `skim doctor` with file states and scope-specific refresh commands. These notes do not change the exit code.

### Changed

- `rskim_core::transform_auto` and `rskim_core::transform_auto_with_config` give the TSX view
  for a `.tsx` path. Library users get different output for `.tsx` files.
- The cache schema is now version 5. Every cache entry that an earlier version wrote misses
  once and is written again.
- Default single-file and stdin reads keep stdout plus their view notice below 29,000 characters (Unicode scalar values, not bytes).
  The bound applies to terminals, pipes and file redirects.
  Skim tries structure, signatures, then types before a whole-line cut.
  Default directory, glob and file list reads use the same limit for the whole run, even if they resolve to one file.
  A run can cut whole lines and omit trailing files. Analytics record rows only for files shown.
  Typed modes, line limits, `--tokens`, `--symbol` and hook file rewrites do not use the default character limit.
  Use `--max-lines N` or `--last-lines N` for a limit per file. Use `--symbol NAME` for one declaration in a file.
  Use a typed `--mode` for that mode without the bound, or `SKIM_PASSTHROUGH=1` for raw output.
  Run `skim init` again to refresh the guidance.
- Raw directory and glob reads report unreadable files and continue. They exit 1 if every file fails.
  An empty directory read exits 0. A closed stdout pipe exits 141 on Unix.
- Word-view rank uses file kind, then a file name that holds a query word, then the hit count. The name test ignores case and matches whole tokens. The matched files and the fewer-word fallback stay the same.
- hook.log drift notes and `skim doctor` remedies name `skim init` as the refresh command.
- Re-run `skim init` in the same scope after an upgrade to refresh guidance. The shorter guidance says when to use `skim search` or `rg`.
- Guidance for agents without hooks makes no hook claims.
- Empty agent config-folder variables count as unset. Skim refuses relative paths. Use absolute paths instead.
- Cursor guidance needs `--project`. Earlier global installs can leave `.cursor/rules/skim.mdc` in folders where init ran.
  In each affected folder, run `skim init --uninstall --project --agent cursor`.

## [3.0.0] - 2026-11-13

### BREAKING

- **`skim search` reads the files at each query. The index is gone.** (#540) The old
  design built an index (`index.skidx`, `index.skpost`, an AST index and `temporal.db`)
  and kept it fresh with git hooks. The new design builds nothing, caches nothing and
  installs no hook. The output, the flags and the exit codes change, so scripts that
  call `skim search` must change.
  - **Views.** A bare identifier (`skim search parseConfig`) prints the definition first,
    with its line range. Each call follows, with the function that holds it. Imports,
    strings, comments, text and partial matches are counted by role. A quoted argument
    with several words (`skim search "temporal staleness check"`) lists the files that
    hold all the words first. `--all` lists every role. `--full` prints the text of long
    sections. Roles come from syntax, not from types.
  - **Flags.** The flag set is closed and follows `rg`: `-i`, `-S`, `-w`, `-F`, `-E`,
    `-g GLOB`, `-t TYPE`, `-l`, `-c`, `-C N`, `--all`, `--full`, `--json`, `--limit N`,
    `--offset N` and `--root DIR`. `-n` is accepted and does nothing. The pattern is a
    literal and is case sensitive by default. A command takes one pattern. An unknown flag
    exits 2.
  - **Output.** The text output and the JSON output are new. `--json` prints one compact
    object on one line. Every matching line is listed or counted. The last line counts the
    files searched and the files left out, each with its reason.
  - **Exit codes.** `0` a line matched. `1` no line matched. `2` an error. `141` on unix
    when the reader of stdout stops.
  - **Removed flags.** Each flag exits 2 with a message that names the replacement and
    prints nothing on stdout.

    | Removed | Use instead |
    |---|---|
    | `--ast` | `ast-grep` for structural search |
    | `--hot`, `--cold`, `--risky` | `skim heatmap` |
    | `--blast-radius FILE` | `skim heatmap`, or `git log --name-only -- FILE` |
    | `--phrase`, `--near N` | `-F 'exact words'`, or `-E` for a regex |
    | `--lang` | `-t TYPE` |
    | `-j` | `--json` |
    | `--weights` | none; there is no fused ranking |
    | `--build`, `--rebuild`, `--update`, `--stats` | none; there is no index |
    | `--install-hooks`, `--remove-hooks` | `skim init`, `skim init --uninstall` |

  - **Old git hooks.** Skim 2.x added a block to `post-commit`, `post-merge` and
    `post-checkout`. Run `skim init` or `skim init --uninstall` to remove the block. Both
    commands keep every other line of the hook files. To remove the block by hand, delete
    the lines from `# skim-search-start` to `# skim-search-end` in the three files.
    `skim doctor` prints an advisory line when the block is still there.
  - **Old index data.** Skim 2.x wrote the index files under `<cache>/search/`. Run
    `skim --clear-cache` to remove them. The command also clears the parser cache. It
    keeps `analytics.db`. A query never deletes a file.
  - **Hidden and secret-bearing tracked files are searched and listed** (policy A). A
    tracked hidden file, and a tracked file that may hold secrets (`.env`, key files),
    is searched and listed like any other tracked file. Use `-g '!NAME'` to leave one out.
    Untracked hidden files are not searched. A later release can change this default so
    that such files are left out. The rule sits in one function and one constant, so the
    change is small.
  - **Removed code.** The `rskim-search` crate is deleted. So are the `rskim-bench` main
    binary, the `cochange_validate` and `gen_synthetic` binaries, and the `rskim-research`
    command line (`rskim-research` is a library only). The search scoreboard is the new
    merge gate for search changes. It checks the frozen answers for names and their roles
    in place of the old structural and temporal checks.
  - **Older entries in this section.** The entries below that describe the `skim search`
    index, the AST arm, the temporal layer or their flags record the 2.x work before
    3.0.0. They do not describe 3.0.0. Where such an entry names a step with a removed
    flag (for example `skim search --rebuild`), that step does not exist in 3.0.0.

### Added

- **Five internal crates are now on crates.io.** `rskim-contract`, `rskim-llm`,
  `rskim-tokens`, `rskim-compress` and `rskim-proxy` publish with `rskim` at the same
  version, so `cargo install rskim` works. (#604)

- **After-run output compression in Claude Code auto mode.** `skim init` now also installs a
  `PostToolUse` hook entry (matcher `Bash`). In auto permission mode the hook replaces the
  output of a successful `cat` of one code file, `cargo test`, `pytest`, `eslint`,
  `ruff check`, `mypy`, `golangci-lint run`, `rubocop`, `oxlint`, `biome check`/`biome lint` or
  `swiftlint` run with a compressed view, and adds one `[skim]` line to stderr, for example
  `[skim] compressed view of 'pytest': parsed summary, 494 B → 30 B — SKIM_PASSTHROUGH=1 for
  full output`. A `cat` view carries `[skim] transformed view (cat → skim --mode=pseudo): …`.
  The hook runs no command, reads no file, writes no analytics row and returns no permission
  decision. Failed runs, output of 29,000 characters or more, compound commands, pipes,
  redirects and env-prefixed commands stay raw. Run the command with `SKIM_PASSTHROUGH=1` in
  front to get raw output. Existing installs get the new entry on the next `skim init`;
  `skim doctor` notes a missing entry. Manual acceptance script:
  `crates/rskim/tests/live/post_hook_acceptance.sh`.

  **Downgrade:** `skim init --uninstall` from an older binary leaves the `PostToolUse` entry
  in `settings.json`. An older binary that runs the hook script for a `PostToolUse` input
  answers with a `PreToolUse`-shaped response. How Claude Code reacts to that response is not
  yet measured live.

- **`skim heatmap` gives a short ranked view, full sections and per-file cards** (#589).
  The default text view is 30 lines or fewer: one header line (repository name,
  `since..until` dates, commit count, window), the top 10 hotspots by commit count, the top 5
  code-to-code coupling pairs and the top 5 fix-risk files above the repository base rate,
  each row with its number and support. The last line points to the per-file card.
  `--detail <section>` shows 25 rows of one section (`--top N` raises it):
  `hotspots`, `coupling`, `fix-risk`, `modules` or `bus-factor`. `--top N` now sets the rows
  of every view, `--insights` and the cards too. A capped list ends with one line that gives
  the exact hidden count. `skim heatmap <file>...` prints a "before you edit" card per file
  (at most 5): co-change partners with 3 or more shared commits (tests first), up to 3 fix
  commits from history (at most 5 at any `--top`), and owners when the file has 2 or more
  authors. `--insights <file>` prints the same card. Control, bidirectional and invisible
  format characters in card text from history show as `U+FFFD`. In the card text, subjects
  and owner names are in double quotes, with `\"` and `\\` for a quote and a backslash.

- **`skim FILE --symbol NAME` prints the source lines of one declaration** (#540). The flag
  prints the raw lines of the named function, method, type, constant or field, and nothing
  else. One stderr notice line states which lines you see and how many lines are above and
  below. `Type::name` or `Type.name` selects a declaration inside one container. If two or
  more declarations have the name, skim prints all of them. A header line starts each block:
  `==> lib.rs:12-15 norm (1 of 2) <==`. Skim prints each source line once: when a
  declaration lies inside an earlier one or shares a line with it, its header says `lines
  shown above` and its block holds only the lines not yet printed. `--max-lines`,
  `--last-lines` and `--line-numbers` apply to the selected lines. Line numbers are the source line numbers. `.tsx` files use the
  TSX grammar. Each symbol read has its own cache entry, and cache entries of other reads stay
  valid. A symbol read adds no token-savings row. Exit codes: 1 when no declaration has the
  name (the message lists up to 10 declaration names; if the search stopped at its syntax-node
  or depth limit, the message names both limits instead), 2 when the command is not a symbol read
  (stdin, two or more files, a glob, a directory, an empty name, `--tokens`, or a `--mode`
  other than `full`), 3 for Markdown, JSON, YAML, TOML and files with no detected language.
  Known limits: raw source only. Functions in C and C++ files are not found, because their
  name is inside the declarator. Attributes, doc comments and decorators above a declaration
  are not in the printed range. The structure mode still parses `.tsx` files with the
  TypeScript grammar (#571 stays open).

### Changed

- **`skim heatmap` leaves doc files and non-code folders out of its rankings** (#597). Doc
  files (`*.md`, `*.rst`, `*.txt` and similar) and the top folders `docs`, `doc`, `.github`,
  `.devflow`, `tests` and `test` no longer fill the hotspots, the modules and the insights.
  The `N more` line counts the rows left out and names `--include-docs`, which keeps them.
  JSON gives `left_out.{hotspots,modules}`, and `--insights --json` gives `counts.left_out`.

- **The optional permission setup now allows only read-only commands.** `skim init
  --permissions` seeds 6 tools (`df`, `diff`, `du`, `grep`, `ls`, `wc`); `rg` and `tree` are
  no longer in the list. The next `skim init` removes the `rg` and `tree` entries that an older
  skim seeded and prints `removed 2 entries that skim no longer seeds`. This removal needs no
  consent and no terminal, and it runs with or without `--permissions` (also with
  `--no-permissions`); `--dry-run` shows it and changes nothing. skim removes only the entries
  that its own record of the earlier setup names. For Copilot CLI, the entries go from every
  project in `permissions-config.json`. Other allow-list entries stay as they are. To keep `rg`
  or `tree` allowed, add the entry yourself.

- **BREAKING: `skim heatmap` JSON is version 2** (#589). The output is one compact line.
  Each array of rows has the cap of its section in the view (10 hotspot rows in `files[]`
  by default), each `files[].blast_radius` holds at most 5 partners, and
  `counts.<section>.{total,shown}` gives the full and the shown count of each section.
  `file_targets[]` holds at most 20 targets, with `counts.file_targets`. `warnings[]` has at
  most one line for each kind of warning: the `--diff` files that are not in the window give
  one line that counts them and names the first 3. `excluded_patterns[]` is the fixed
  pattern list (the default excludes and the `--exclude` values).
  `files[]` keeps its per-file keys. `--insights --json` gives the top 20 findings, and
  `top_files` and `flagged_modules` hold only the shown findings. `--insights --json` has
  the same `warnings[]` as `--json`, and the `--insights` text shows the same warning lines
  as the default view. With file arguments,
  `cards[]` holds the cards. Readers of version 1 must update; `--top N` or
  `--detail <section>` gives more rows.
- **`skim heatmap` shows fewer signals, each with enough support** (#589). Fix risk and bus
  factor need 5 commits of a file, coupling needs 3 shared commits, and modules need 5
  commits. A fix-risk row needs the 95% lower bound of the file's fix rate above the
  repository base rate, and it shows the lift and the base rate. Bus factor shows only when
  the window has 2 or more authors. The coupling section shows only code-to-code pairs.
  Insights follow the same minimums and rank by severity, score, support, then path. Module
  health and bus factor move to `--detail`. Modules are the folders of tracked `Cargo.toml`
  and `package.json` files, else the top folder. `CHANGELOG.md`, `*.snap`, `snapshots/`,
  `*.pb.go`, `*_pb2.py` and `generated/` paths at any depth are excluded by default;
  `--no-exclude` keeps them. File arguments now print cards instead of a scoped view;
  `--diff` still gives the scoped default view.

- **Machine-contract flags on `skim git` now serve git's own bytes verbatim** (#576,
  ADR-022) — `--porcelain` (including `=v1`/`=v2`), `--null`/`-z` (matched anywhere in a
  single-dash cluster, so `git status -sz` counts), `--stat`, `--shortstat`, `--numstat`,
  `--name-only`, `--name-status`, `--raw`, `--check`, `--quiet`/`-q`, `--exit-code`,
  `--graph`, `--format` and `--pretty` are now checked ahead of every git handler, and the
  invocation forwards git's stdout and exit code unchanged. Measured before this:
  `skim git log --stat -n 3` served **374 B against 32,733 B** of raw git at exit 0 with
  **nothing on stderr**, and `--stat`, `--shortstat`, `--numstat`, `--name-only` and
  `--name-status` all served the *same* 374 B — the flag was swallowed without a trace;
  `git log --graph -n 3` served `log no commits` for a three-commit range;
  `git status --porcelain=v2 --branch` served a 97 B prose summary in place of 215 B of v2
  records. `git diff --quiet` now writes nothing on either stream and forwards 0/1 (#576).

  **Why a gate and not more tuning:** every git invocation that previously came through
  byte-identical did so by coincidence of three blunt mechanisms — the net-savings byte
  comparison, "non-zero exit forwards raw", and an empty-parse early return on the diff
  path. None of them is about output *format*, so the passing cases were not correct, they
  were lucky, and any change to a renderer's byte count silently converted one of them
  into a corrupted machine contract.

  **Cost:** these invocations are no longer compressed. `--json` disarms the gate, so
  `skim git status --porcelain --json` still returns skim's envelope — all 16 `status`
  cells are unchanged — but the disarm is **narrowed on `log`**: for the four flags whose
  payload `parse_log` cannot read (`--format`, `--pretty`, `--graph` and `--null`/`-z`)
  `--json` no longer disarms, because disarming there served a *false* envelope at exit 0
  — `skim git log --graph --json` claimed `no commits` over a three-commit range — and
  those four now serve git's own bytes instead. `--mode` keeps the
  gate armed and is dropped from the argv forwarded to git. Over-inclusion is deliberate:
  the gate is not `--`-separator-aware and `-z` matches inside any cluster, so a pathspec
  named `--stat` or a `git log -Szebra` pickaxe also serves raw. A false positive costs
  only compression; a false negative reshapes a machine contract into prose.

  **One correction to the original report:** no ahead/behind counts were being dropped —
  `# branch.ab +2 -1` did render as `[ahead 2, behind 1]`, correctly and in order. What
  reaches the reader now is the whole `--porcelain=v2` stream, including `# branch.oid`,
  for which no renderer existed at all.

- **`skim git show <rev>:<path>` serves the blob's exact bytes by default** (ADR-022,
  superseding `AD-GIT-SHOW-PSEUDO`) — `<rev>:<path>` is git's blob-extraction syntax and
  its contract is the file's historical bytes, but the path ran `Mode::Pseudo`
  unconditionally: 18 of 50 lines differed on the reported TypeScript blob (`ok: boolean;`
  served as `ok`), with **zero bytes on stderr** even under `SKIM_DEBUG=1`. Three things
  move together — the default is verbatim; `--mode=<m>` now selects a transformed view on
  this subcommand, where it previously reached the child git as
  `fatal: unrecognized argument: --mode=full` (exit 1, no stdout); and a transformed view
  now emits the unconditional class-1 lossy-view marker, which had no call site anywhere
  under `cmd/git/`. **Scope: valid-UTF-8 blobs only.** skim reads the child's stdout as
  UTF-8 with lossy replacement, so a blob that is not valid UTF-8 still arrives with
  `U+FFFD` substituted before this handler sees it — pre-existing, upstream of this
  change, tracked separately.

### Fixed

- **A file that reports no size has a bounded read.** A named pipe or a device file, for
  example a symlink to `/dev/zero`, reports a size of 0. The size check passed it and the
  read had no limit. Now the read stops at the 50MB input cap and fails with the same
  `File too large` error. A named pipe below the cap reads as before.

- **A commit counts as a fix only when its subject says so** (#597). `skim heatmap` fix risk
  and `skim search --risky` counted a commit as a fix when a fix keyword was anywhere in its
  subject, so `docs: explain later-fix proximity` and `feat: add bug report template` raised
  the fix rate of their files. Now a keyword counts only as a `[fix]` tag, as the
  conventional type (`fix:`, `fix(scope):`, `fix!:`), or as the first word of the subject
  (`Revert "..."`, `docs: fix link`, `net/http: fix race`). The keywords stay `fix`, `bug`, `hotfix`, `patch` and
  `revert`. An existing `skim search` index takes the new rule at its next rebuild, which the
  next commit starts.

- **`skim heatmap` sections report the right files** (#589). Hotspots are the true top N by
  commit count over all files. The fix-after-touch signal counts a commit that a later fix
  follows, in the right history order. A commit with more than 50 files adds no coupling
  pairs, and a warning line gives the count of these commits. A malformed git log record is
  skipped and counted in a warning, and an author name with `|` keeps its timestamp and
  subject.
- **Heatmap flag values reach git as values only** (#589).
- **A rewritten Claude Code Bash call keeps its other settings** (#586). Claude Code
  replaces the whole tool input with the hook's `updatedInput`, and the hook sent only
  `command`. So a rewritten call lost its `description`, `timeout`,
  `run_in_background` and sandbox setting. The hook now copies every field of the
  original tool input and changes only `command`.

- **`--mode=pseudo` no longer destroys TypeScript type-level declarations** — an interface
  or type-literal member was served as a bare name, so
  `interface Config { name: string; value: number }` came out as
  `interface Config { name; value }`: unparseable (`tsc` TS1131/TS1128/TS1109/TS1005) and,
  worse, collapsing semantically disjoint union members onto identical bytes —
  `{ amount: number; currency: "USD" }` and its sibling both rendered `| { amount
  currency }`. A member's type annotation and `readonly` are now preserved on
  `property_signature` and `index_signature` (in class bodies and mapped types too), as is
  the member-separator `;` inside an `object_type`/`interface_body`. Class **field**
  annotations stay stripped, unchanged: there the body still shows the name and
  initializer, whereas an interface member's annotation is the whole declaration.

  **Rust: no CLI-visible change.** The same unconditional `;` strip removed declaration
  terminators — a bodyless `fn` signature, a unit or tuple `struct`, a trait associated
  type — and the array-length `;` in `[u8; 32]`, all now preserved, along with a golden
  snapshot that had blessed the invalid render. **No `skim <file>.rs --mode=pseudo` output
  moves:** restoring those semicolons is token-neutral (measured 1,129 → 1,129 tokens,
  0.0%), so the net-savings guard serves the raw file at every input size. This one is for
  `rskim-core` library consumers. Rust pseudo output still does not re-parse as a whole —
  `use`, `let`, `const`, `static`, `mod foo;`, `type T = U;` and expression statements keep
  losing their `;` — which is pre-existing and tracked separately.

- **`skim npm ls` keeps each package's name and version** — a healthy tree rendered as
  `npm list 1 total 0 flagged`: two integers and nothing else. The version was read and
  then referenced only inside the `problems` branch, so a dependency with no problems
  contributed to the total and was otherwise dropped — the identity the command is run to
  learn. Both the JSON tier and the text tier now name every listed dependency as
  `name@version`. Known narrowing: nesting depth is flattened, so `│ └── b@2.0.0` and
  `└── b@2.0.0` both render as `b@2.0.0`.

- **`skim git push` renders both sides of a refspec** — only the source side reached the
  reader, so `git push origin feature:main` reported `feature` and never named the ref that
  was written: the half most likely to be the mistake. An asymmetric refspec now renders as
  `feature -> main`; a symmetric one still renders as a single short name. The same change
  fixes the deletion render, which was blank — git's porcelain delete line has an **empty**
  source side, so `skim git push --delete origin topic` printed ` -  [deleted]` without
  saying what had been deleted.

- **`skim gh run list` renders run IDs that `gh` accepts** — each run's `databaseId` was
  prefixed with `#`. A `databaseId` is not an issue number: `gh run view '#36362655859'`
  returns HTTP 404 where the bare form resolves, and a bare `#12345` pasted into a GitHub
  comment autolinks an unrelated issue or PR. Run IDs now render bare; `gh issue list` and
  `gh pr list` keep their `#`, where the field really is `number`. **This narrows a net
  expansion without closing it:** `skim gh run list` still serves more bytes than raw
  `gh run list` (536 B before, 533 B after, against 532 B raw), and the net-savings guard
  structurally cannot see it — with no raw override its baseline is the 960 B of JSON skim
  itself requested, so it reports a saving on a view larger than what the reader would
  otherwise have received. Tracked separately.

- **`skim <file> --debug` and `skim <file> --passthrough` are honoured** — the flag zone
  stopped at the first token not starting with `-`, which on a file operation is the file,
  so both flags were accepted and did nothing: `--passthrough` after the filename produced
  output byte-identical to passing no flag at all. `skim --mode structure --passthrough
  <file>` was ignored too, because the space form of `--mode` leaves a bare `structure` in
  the zone and the scan stopped there, while `--mode=structure` happened to work. The zone
  now ends at the first positional only when that positional is a known subcommand, so
  `skim grep -e --passthrough f` still hands `--passthrough` to grep as pattern data. The
  PATH-wrapper surface reads no skim flag from the command line — under a
  `~/.skim/bin/<tool>` symlink every argument belongs to the wrapped tool, so
  `~/.skim/bin/grep -e --passthrough f` also hands `--passthrough` to grep, and a leading
  `--passthrough` or `--debug` is no longer read as a skim flag there. Use
  `SKIM_PASSTHROUGH=1` or `SKIM_DEBUG=1` on that surface.

- **The rewrite engine declines a command whose target binary cannot be resolved** — `rg …`
  was rewritten to `skim rg …` whether or not anything named `rg` could be found, replacing
  a working command with one that fails: `error: 'rg' not found`, exit 1 — a code that
  collides with ripgrep's own "no matches", so a caller reading `$?` could not tell "not
  installed" from "nothing found". Such a command is now left alone and the real command
  runs untouched. Documented limitation: the probe answers *"would `Command::new(p)` find
  it?"*, not *"would the shell run something for `p`?"* — a shell function or alias is
  invisible to a PATH probe by construction.

- **A declined rewrite is no longer entirely invisible** — when the hook declines a command
  it cannot reconstruct byte-faithfully it exited leaving no trace at all: nothing on
  stderr, nothing in `hook.log`, nothing in the cache dir. An agent whose every command was
  declined looked exactly like one whose commands were all being compressed. The multi-line
  (interior-newline) case now writes one line to `hook.log`, rate-limited to one per agent
  per day. The decline itself was and remains correct: the original command runs unmodified,
  so nothing is lost but compression. **Partial mitigation of #337, not its closure, on two
  axes.** The line names the *class* of decline and never the command — command text is
  unbounded and routinely carries credentials, so logging it on every decline would turn
  `hook.log` into a secret sink; `SKIM_HOOK_AUDIT=1` remains the opt-in that records each
  command to `hook-audit.log`. And only the interior-newline trigger is named: heredocs,
  `$(…)`, backticks, unmatched quotes and the other bail reasons still decline silently.

- **Raw passthrough no longer appends a byte the tool never wrote** — on the net-savings
  guard's raw-serve verdict skim appended a newline to any output that did not already end
  in one. Measured through `skim curl` on a `file://` body: **28 B served against 27 B**
  raw, and on a one-byte body **2 B against 1 B** — 100% overhead, at exit 0 with nothing
  on stderr. That verdict now forwards the tool's bytes exactly. It matters most for
  NUL-delimited and other non-newline-terminated streams, where the appended byte is a
  malformed final record. The sinks that deliberately ensure a trailing newline are
  unchanged.

- **The `skim git diff` line-number column now says which axis it indexes** (documentation
  only) — the enriched render prints one number column over two coordinate spaces and named
  neither. On the pinned fixture it reads `1, 2, 3, 4, 2, 3, 4, 5, 6, 7`: `2`, `3` and `4`
  each appear twice and the sequence runs backward at one boundary, so the obvious reading
  (a single monotonic counter) is wrong. Documented convention: a `-` line's number indexes
  the old file, a `+` or context line's indexes the new one, and a `~` breadcrumb line
  carries no number. No code changed, and a second column stays closed — it needs 76 B
  where three fixtures measure raw-diff margins of 68, 63 and 54 B. On a single-hunk file
  the `@@` header is withheld, so there the prefix is the only cue.

### Changed

- **Multi-file batch runs no longer attribute a shared disclosure marker's cost to one
  arbitrary file** (#561) — a multi-file run (`skim <glob>` / `skim dir/`) emits exactly
  one aggregate disclosure marker on stderr for the whole run when any file's rendered
  view differs from its raw bytes; that on-screen marker is unchanged. What changed is
  how its cost is recorded in `analytics.db`: previously the marker's token/byte cost
  was attributed to the *first* file in the run whose view differed, while every other
  differing file recorded a measured zero for that cost — indistinguishable from a file
  that genuinely incurred none. Batch rows now record that cost as **unmeasured**
  (`NULL`, not a measured `0`) instead, so `skim stats`'s delivered/measured-savings
  series no longer includes a fabricated per-file number for a cost that was never
  actually attributable to one file. Single-file runs (`skim <file>`) are unaffected and
  still record the marker's real per-file cost.

- **Credential scrubbing of the analytics `original_cmd` label now covers `build`,
  `test`, `pkg`, and `file` commands, not just `db` and `infra`** (security-07) —
  `format_analytics_label`'s scrub gate was `"db" => scrub_db_args`, `"infra" =>
  scrub_infra_args`, everything else stored verbatim; a `mvn deploy
  -Dsonar.token=...`, an `npm publish --//registry/:_authToken=...`, or a `find /etc
  -exec printenv AWS_SECRET_ACCESS_KEY {} \;` all persisted their credential to
  `analytics.db` unredacted. The gate is now `"db" => scrub_db_args`, `"infra" |
  "build" | "test" | "pkg" => scrub_infra_args` (never `scrub_db_args`, whose
  `-p`/`-u`/`-U`/`-h` rules are DB-family and would otherwise mangle `cargo test -p
  <crate>` or `pytest -p <plugin>`), plus new fragment/suffix rules for `-D`/`-P`
  Java and Gradle property credentials and npm's config-as-flag auth tokens, and a
  `find -exec`/`-execdir`/`-ok`/`-okdir` classifier that elides the nested command
  at `[ELIDED]` since its flag vocabulary is unbounded. `lint` is deliberately left
  unscrubbed after auditing all 13 supported linters, which accept no
  credential-bearing flag. **Accepted over-redaction:** a plain argument that merely
  looks like a credential flag (e.g. a grep pattern of `--password=`) is redacted in
  the label even though nothing secret was present — the label exists to protect
  against leaks, not to reproduce the command byte-for-byte.

- **Pipe consumers that measure, compare, or render exact bytes are no longer fed a
  compressed producer** — `BYTE_EXACT_PIPE_CONSUMERS` gains a third category
  (measure/compare/render) covering `wc`, `cmp`, `diff`, `od`, `xxd`, `hexdump`,
  `sum`, and `md5`, alongside gap-fills in the existing persist and digest
  categories. This affects the PATH-wrapper surface (`skim init --wrappers`) only —
  the hook/rewrite surface already declines to compress every pipeline but a bare
  `| cat`. `nl` is intentionally left uncompressed-safe and unlisted: it prints its
  line number beside the content it counted, so a substituted stream is visibly
  wrong rather than silently wrong.

### Fixed

- **The hook rewrites fewer commands in Claude Code's auto permission mode.** In
  auto mode, a hook that changes a tool call voids the auto-mode review of the other
  calls in the same response, and each void costs one more model turn. When the hook
  input carries `permission_mode: "auto"`, `skim rewrite --hook` now rewrites only the
  commands whose output skim must mask (`env`, `printenv` and `curl`, alone or in a
  compound command). For all other commands it prints nothing and exits 0, so they run
  unchanged. Every other permission mode is unchanged.

- **`cargo +toolchain ...` run through the skim hook could silently run on the
  wrong toolchain and report success.** The rewrite engine reordered a rustup
  `+toolchain` token to after the subcommand, so `cargo +nightly test` became
  `skim cargo test +nightly`; for `cargo test`, rustup's `+nightly` was instead
  read by libtest as a test-name filter, so the run reported exit 0 / "ok" having
  matched and executed zero tests — on the default toolchain, not nightly — with
  no error of any kind. skim now declines to rewrite `cargo +toolchain ...` at all
  (byte-faithful reconstruction or bail): the token has no valid rewritten
  position, since the applicable rewrite rules produce `skim rustfmt`, a command
  line with no `cargo` token left to carry it. Cost: `cargo +toolchain ...`
  invocations are no longer compressed by the hook; the real `cargo` runs
  untouched. This cost is small in practice — reordering the token bought zero
  compression anyway, since it was read as the subcommand and fell through to raw
  passthrough regardless.

### BREAKING

- **`skim search` temporal layer now walks the full commit DAG** (#407) — replaced
  before release: 3.0.0 removes the temporal layer, its flags and `--rebuild` (see
  "BREAKING (3.0.0)" above). The text below records the 2.x branch only.  The
  commit population for `--hot`, `--cold`, `--risky`, and `--blast-radius` changes
  from first-parent-only traversal to a full DAG walk that skips merge commits, matching
  `git log --no-merges` and skim heatmap's population.  The measured effect on this
  repository: `crates/rskim/src/cmd/search/query.rs` moves from 21 first-parent commits
  to 67 full-DAG commits, and fix density rises from 0.095 to 0.522.  Hot/risky scores
  were previously undercounted by approximately 3× on branch-heavy workflows.

  **Upgrade note (one slow query per root):** the first query after upgrading costs one
  slow rebuild per project root while the `TEMPORAL_DATA_VERSION` self-heal (1 → 2)
  replaces the stored data.  Subsequent queries are fast until HEAD advances; the first
  query after each new commit re-walks history.  (If a previous history walk failed for
  the current HEAD, the retry backoff deferred the heal until HEAD advanced or an
  explicit `skim search --rebuild` ran; 3.0.0 removes that flag.)

  **Adopted-root caveat:** a `--root` whose `temporal.db` records a different
  `git_toplevel` (e.g. the enclosing repository changed) is **refused** rather than
  silently re-anchored — skim exits 0 with a typed notice.  The remedy was an explicit
  `skim search --rebuild --root <path>`, which re-anchored and wrote the new toplevel
  (PF-017 by design); 3.0.0 removes that flag.

  **`--blast-radius` consequence:** because Jaccard numerators and `file_counts`
  denominators now reflect the full commit population, co-change peer **sets and ordering**
  may differ from pre-#407 databases after the self-heal rebuild (AD-407-9).

  **Build-time performance (AC-23):** The full-DAG walk visits about 2.5x more commits
  on this repository (264 first-parent to 662 full-DAG, with merge commits skipped before
  the tree diff); this cost is build-time only and does not touch the per-query path.
  A guarded before/after benchmark is tracked under the open cold-build performance ticket #410.

  **Warm query-path performance (AC-24):** a warm `skim search --risky` and a warm
  `skim search <text>` on an already-current `temporal.db` both measured **< 10 ms**
  on this repository (well within the < 50 ms target); the query path is unchanged
  by #407 — only the build path (history walk) changes.  The single post-upgrade
  self-heal query is explicitly exempt: it re-runs the full history walk and may take
  several seconds; subsequent queries are fast.

- **`skim search` argv parsing is now strict and symmetric** (#412) — unknown
  single-dash flags (`-i`, `-w`, `-C`) are rejected with an `unrecognised flag` error
  and a pointer to the `--` escape hatch, matching the pre-existing long-flag behavior
  (previously they were silently folded into the query text). Combining a text query
  with an action flag (e.g. `skim search foo --rebuild`) now hard-errors as an ambiguous
  mixed form instead of silently running the action and discarding the query. Bare `-`
  remains a valid positional query token.

- **`skim search` AST index format: v2 → v3 (1 MiB size cap + coverage policy)** (#405):
  The AST structural index format version is bumped from 2 to 3 to reflect the raised
  per-file size cap (100 KiB → 1 MiB) and the new coverage taxonomy.  Any existing
  `ast_index.skidx` written by a prior version is automatically detected as stale and
  triggers a cold rebuild on the next query (`check_staleness`).  No manual `--rebuild`
  needed, but expect the rebuild to index more files (and produce a proportionally larger
  `ast_index.skpost`) if your repo contains files between 100 KiB and 1 MiB.

- **`skim search` AST extraction cache format: v1 → v2 (size-cap policy change)** (#405):
  The per-file AST extraction cache (`ast_index.skcache`) format version is bumped from 1
  to 2.  Cached entries computed under the old 100 KiB cap are silently discarded on the
  next build; affected files are re-extracted at up to 1 MiB.  No user action required.

- **`skim search` manifest format: v2 → v3 (FileId↔path ordering skew fix)** (#373) —
  Standalone `--ast` queries and all other FileId consumers (lexical, blast-radius, temporal)
  could return the wrong files whenever the project contained nested directories (e.g.
  `foo/bar.rs` and `foo.rs`), because FileIds were assigned in `PathBuf` component order
  but resolved in `BTreeMap<String>` byte order.  The fix aligns both sides to byte-wise
  string order.  The manifest on-disk JSONL layout is unchanged; the version bump forces a
  one-time automatic rebuild on the first query after upgrade so no pre-existing index
  silently serves wrong files.  No manual `--rebuild` needed.

- **`skim search` index format: v3 → v4 (posting lists now delta+varint compressed)** (#358) —
  Posting entries changed from a fixed 9-byte layout to a variable-length delta+varint encoding
  (`[varint delta_doc_id][u8 field_id][varint delta_position]`), reducing the lexical index size
  by approximately 61% on a representative corpus (measured: 3.53x source ratio vs 9.04x before
  compression).  Any existing `.skim/` index written by a prior version is silently stale; the
  first query triggers an automatic rebuild (`auto_refresh_if_stale`).  To force an immediate
  rebuild: `skim search --rebuild`.

- **`skim search` index format: v2 → v3 (n-gram key widened u16 → u32)** (#355) —
  The n-gram inverted-index key is now a 32-bit trigram `(b1<<16)|(b2<<8)|b3` instead
  of a 16-bit bigram `(b1<<8)|b2`.  Any existing `.skim/` index written by a prior
  version is silently stale; the first query triggers an automatic rebuild
  (`auto_refresh_if_stale`).  To force an immediate rebuild: `skim search --rebuild`.

### Added
- **`skim search` AST size cap raised 100 KiB → 1 MiB** (#405): Files up to 1 MiB are
  now eligible for AST structural indexing (named patterns and containment queries via
  `--ast`).  Files that exceed 1 MiB remain excluded and are fully text-searchable.
  The cap is language-aware (`ast_size_limit(Language)`): data formats (JSON/YAML/TOML)
  are never AST-indexed (`ast_size_limit` returns `None` for them — they are
  non-participants, not uncapped participants).  Expect a proportionally
  larger `ast_index.skpost` on repos with large source files.

- **`ast_coverage` in `--ast` JSON output and `--stats --json`** (#405): The
  `--ast` JSON envelopes (`AstJsonEnvelope`, `QueryOutput`) now include an `ast_coverage`
  key when any files are excluded from AST indexing by the size cap.  The key is absent
  when all files are within cap (`is_clean()`).  Fields: `size_eligible_files`,
  `size_excluded_files`, `undetermined_files`, `excluded_by_lang` (per-language breakdown),
  and `excluded` (bounded path-sorted sample of up to 10 excluded files).
  `skim search --stats --json` applies the same omit-when-clean guard as the `--ast` surfaces.

- **`skim search` coverage notice on `--build` / `--rebuild` / `--update` / `--ast` / `--stats` / first-ever build**
  (#405): When files are excluded from AST indexing by the 1 MiB cap, a notice is printed
  to stderr on every explicit build, refresh, standalone `--ast` query, `--stats` invocation,
  and the first-ever build triggered by a pure-lexical query (NoIndex case).
  The notice lists the file count and per-language breakdown, and is suppressed when all
  files are within cap.  It does NOT fire on incremental self-heals (D-4 cadence).

- **`skim search --stats` AST coverage section (text mode)** (#405): `skim search --stats`
  now prints `ast eligible`, `ast excluded`, and (when non-zero) `ast undetermined` lines
  after the existing stats when any files are excluded by the cap.  The section is omitted
  on clean repos (no excluded or undetermined files), keeping `--stats` output byte-identical
  to the pre-cap binary on clean codebases.

- **`skim search --phrase --near N` composition**: `--phrase` and `--near N` may now be
  combined: the composed semantic is ordered (strictly ascending word positions) AND total span
  ≤ N word tokens - a `PhraseNear(N)` verify mode.  Previously `--near` was silently discarded
  whenever `--phrase` was also set.  Fix applies at both the index-reader layer (posting
  intersection) and the verify/CLI-gate layer.  `--phrase --near (k-1)` is semantically
  equivalent to `--phrase` for a k-word query; `--phrase --near N` ⊆ `--near N` (never wider
  than the bare near result set). (#403)
- **`verify_mode` in `skim search --json` output**: the `QueryOutput` envelope now includes a
  `verify_mode` key (`"phrase"`, `"near"`, or `"phrase_near"`) when a non-default positional
  mode is active.  The key is absent (not null) for plain substring queries to maintain
  byte-identity for existing callers. (#403)
- **Inert-flag notice for `--phrase` / `--near` on non-text arms**: using `--phrase` or
  `--near` with `--build`, `--rebuild`, `--update`, `--stats`, `--ast` (standalone), or
  temporal-only queries now prints a notice to stderr instead of silently discarding the flags.
  Exit code remains 0. (#403)
- **`skim search --offset N`** — skip `N` verified results before collecting `--limit` results,
  enabling pagination across all query paths (pure-lexical, compound text+`--ast`,
  `--blast-radius`, and temporal).  The offset is applied AFTER the verify gate so page
  boundaries are stable even when stale/incidental-overlap candidates are dropped.
  Default: 0 (no skip). (#372)
- **`skim search --weights lexical,ast,temporal`** — tune the `--blast-radius` composite
  ranking; default `0.5,0.3,0.2`. Ratios only (not normalized; zero and non-sum-to-1 are
  accepted, negative/NaN/inf rejected). On the `--blast-radius` path only the lexical and
  temporal signals are active — the AST weight is inert until the full text+AST+temporal
  compound dispatch lands (#339). (#200, #202)
- **`skim search --blast-radius` union fusion** — co-change peers are now union-fused with
  lexical hits via reciprocal-rank fusion: a file that only co-changes with the target
  (no lexical match) now appears in results, scored by fused RRF rather than being dropped.
  (#198, #200)
- **Temporal DB auto-refresh on `skim search`** — after an index (re)build, the temporal
  database is rebuilt when git `HEAD` has changed, keeping `--hot`/`--cold`/`--risky`/
  `--blast-radius` current without a manual rebuild step. Non-fatal and debug-gated: a
  temporal failure never fails the lexical search. (#289)
- **Incremental AST n-gram cache** — the index reuses per-file AST structural entries
  (`ast_index.skcache`) across builds for files whose content is unchanged, avoiding a
  full AST re-parse on every rebuild. (#290)
- **`skim search --` end-of-flags separator** (#412) — every token after a bare `--`
  is treated as literal query text, so dash-leading terms (`-Werror`, `->`, `-5`) and
  even flag-looking words (`--rebuild`, `-h`) can be searched: `skim search -- -Werror`.
  Output flags (`--json`, `--limit`, `--root`, …) must appear BEFORE `--`, and the
  `--help`/`-h` scan is likewise bounded at the first `--`.
- **`skim search` text-mode summary now echoes the effective query** (#412) — the
  non-empty human summary reads `N result(s) for "query" in Tms` (previously
  `N result(s) in Tms`) so a mangled query can never masquerade as a successful search.
  JSON output is unchanged.
- **`git_head_state` in `skim search --stats --json`** (#413) — the `--stats --json`
  object now includes a `"git_head_state"` string key alongside the existing
  `"git_head"` key.  Values: `"resolved"` (HEAD resolves to a SHA), `"unresolved"`
  (HEAD exists but cannot be resolved to a commit — unborn branch or reftable backend),
  `"not_a_repo"` (root is not inside a git repository).  Unlike `"git_head"` (which
  is the SHA stored at the last index build), `"git_head_state"` reflects the live
  resolution status at call time and can legitimately diverge from `"git_head"` before
  the first post-upgrade rebuild (e.g. a linked worktree with `"git_head": null` and
  `"git_head_state": "resolved"`).  Additive — all pre-existing keys are byte-identical
  on upgrade; the key is absent from the `{"error": "no index found"}` object (AC21).

- **`temporal_state` and `staleness` in `skim search --stats --json`** (#414) — the
  `--stats --json` object now includes two additional keys:
  - `"temporal_state"` — health of the temporal database at query time.  Values:
    `"ready"` (populated and consistent), `"empty"` (present but zero hotspot rows),
    `"corrupt"` (SQLite-level corruption; DB discarded and one rebuild attempt follows),
    `"newer-schema"` (written by a newer binary; refused — upgrade skim to access it),
    `"missing"` (no `temporal.db` found).
  - `"staleness"` — lexical index staleness at query time.  Values: `"current"` (index
    HEAD matches current HEAD and working tree is unchanged),
    `"stale (HEAD changed: <prev8>…→<cur8>…)"` (HEAD changed since last build),
    `"stale (no HEAD recorded)"` (manifest has no stored HEAD, or an artifact is missing
    or below its current format version), `"stale (working tree changed: N modified,
    N added, N removed)"`.
    `--stats` reports on an index and never creates one: with no `index.skidx` present it
    still prints `{"error":"no index found","cache_dir":"<path>"}` and exits 1 (unchanged),
    so the internal cold-start verdict `"no index"` is not among the values this key can
    take.
  **Snapshot asymmetry (AD-414-10):** `git_head`, `temporal_state`, and `staleness` are
  captured from the PRE-self-heal state.  All other fields (`file_count`, `skipped`,
  `ast_coverage`) are from the POST-self-heal state.  A `temporal_state` of `"missing"`
  or `"corrupt"`, or a `staleness` of `"stale (no HEAD recorded)"`, can therefore coexist
  with a valid `file_count` — this is the intended observable contract.  Additive — all
  pre-existing keys are byte-identical on upgrade.

- **`degraded` array in `skim search --json` when temporal ranking is unavailable** (#414) —
  when `--hot`, `--cold`, `--risky`, or `--blast-radius` is requested but temporal data
  cannot be served (DB missing, corrupt, newer-schema, empty, or repository mismatch),
  the `--json` envelope now includes a `"degraded"` array.  Each element is an object
  with keys: `subsystem` (always `"temporal"` in this release), `reason` (`"missing"`,
  `"corrupt"`, `"newer-schema"`, `"empty"`, or `"mismatch"`), `requested` (the flag that
  was requested), `applied` (`"lexical"` on text-query arms including text +
  `--blast-radius`; `"none"` on standalone temporal and standalone `--blast-radius`
  arms — no results served there; `"ast"` reserved for #483, not emitted today),
  `message` (human-readable: the stderr notice text without the leading
  `skim search: ` program-name prefix that the CLI output layer prepends, so
  `stderr.contains(message)` holds byte-for-byte while the two strings are not equal),
  `remediation` (actionable hint).  The field is absent (`skip_serializing_if`) on
  healthy queries to keep byte-identity for existing callers.

### Fixed
- **Documented that `degraded[].message` omits the `skim search: ` program-name
  prefix** (#414, documentation only). The stderr notice is printed as
  `skim search: {message}` by the CLI output layer, so the JSON `message` field is the
  notice text without that prefix. CLAUDE.md, the AD-414-1 rustdoc and the #414
  changelog entry above previously read as a byte-identity claim between the two, which
  a `message == first_stderr_line` comparison fails. The code is unchanged: the prefix
  belongs to the terminal presentation, not to the machine-readable contract.
- **`skim search` anchors substring-only matches instead of reporting
  `line_number: null`** (#395). A file that contains the query only inside a longer
  identifier (for example `mk4_longline_marker` inside the 919-byte token
  `AAAA...AAAAmk4_longline_marker`) stays in the result set for git-grep recall parity
  (ADR-007), but it carries no aligned whole-token posting because the AD-411-7
  `token_length` gate rejects it. Such candidates reach the snippet layer with an empty
  `match_positions` vec, and the AD-396-5 short-query guard nulled their content-derived
  anchor, so `--json` returned `line_number: null`, `line_range: null` and
  `snippet: null` for a genuinely matched file (an agent piping `path:line` into a read
  got nothing). The guard is now scoped to the case it was written for, a query too short
  to produce any trigram (`extract_query_ngrams(...).is_empty()`, the same predicate the
  reader uses to route to `short_query_fallback`), so these results now carry a real
  `line_number`, `line_range` and snippet, resolved by the substring-verify gate from the
  file bytes. Queries below the trigram threshold (`fn`, `if`) stay snippet-less exactly
  as before, and no line-length cap was introduced: a 20 KB single line is anchored too.
  The `0.0` score of a substring-only match is unchanged and deliberate: it is the marker
  that ranks these candidates below every exact whole-token BM25F match (AD-411-7).
- **`--blast-radius` no longer ranks a target that has no co-change partners** (#409).
  The blast-radius target was injected into the temporal layer unconditionally, so
  `skim search <text-that-matches-nothing> --blast-radius solo.rs` returned `solo.rs`
  as its own `co_change_partner` at the bare reciprocal-rank sentinel score, immediately
  after stderr had said `no co-change data for "solo.rs"`. #409 AC-20 forbids
  fabricating a ranking in that state. The target is now injected only when it actually
  has at least one co-change row; the seed-first rule for targets that do have partners
  (AC-2, AD-409-3 option A) is unchanged, as are the Jaccard ordering and the
  partial-drop notices. **Behaviour change:** on a target with zero co-change partners
  every `--blast-radius` arm now returns zero results, which matches what the standalone
  `--blast-radius` arm already returned for that target and follows ADR-009 (when the
  blast radius contributes nothing, return nothing rather than a confident ranking that
  is not a blast radius); text matches inside such a target are no longer surfaced by
  the composite arm. The redundant `blast-radius filter matched 0 indexed files` stderr
  line is suppressed when the allowlist is empty, so exactly one explanation reaches
  stderr.
- **Query-time empty-temporal notice now names the shallow-clone cause and remedy**
  (#414). `sync()` records `meta.is_shallow` on every build (AD-414-14) and the
  build-time zero-row notice already advised `git fetch --unshallow`, but the
  query-time notice and both the `degraded[].message` and `degraded[].remediation`
  fields advised `skim search --rebuild`, which on a still-shallow clone rebuilds the
  same zero rows. The query path now reads the stored flag from the connection it
  already holds and, when it is set, both fields name `git fetch --unshallow` first.
  A non-shallow repository with no analysable history, an unreadable `meta` table, and
  a pre-AD-414-14 database without the row all keep the previous wording.
- **Standalone `skim search --blast-radius FILE` now discloses an unusable temporal
  database** (#414). With `--blast-radius` as the only temporal flag there is no sort
  dimension to probe, so an entirely empty `temporal.db` produced
  `{"mode":"blast-radius","target":...,"total":0,"results":[]}` with no `degraded` key
  and nothing on stderr, which is indistinguishable from a healthy database in which the
  file simply has no co-change partners. The arm now emits the same `degraded` element
  the composite `text + --blast-radius` arm emits (`subsystem: "temporal"`, the typed
  `reason`, `requested: "blast-radius"`, `applied: "none"`) plus the matching stderr
  notice, for every non-ready temporal state. A healthy database whose target file has
  zero co-change partners is unaffected: it still returns zero results quietly, with no
  `degraded` element.
- **`skim search --build` on a repository with no commits now reports its empty
  history** (#414) — `skim search --build` (and `--rebuild` / `--update`) in a freshly
  `git init`-ed repository with files but no commits printed only the `indexed N files`
  line: no `temporal.db` was created and no temporal notice was emitted at all.  An
  unborn HEAD resolves to no SHA, and the temporal orchestrator returned on that absence
  before any temporal code ran, so the "no commits" case of the zero-row build notice was
  unreachable from every CLI arm.  A repository with no commits is an *empty history*,
  not a build failure: the explicit build arms now write a present-but-empty
  `temporal.db` and print one stderr line naming the cause
  (`temporal data is empty (0 rows) — this repository has no commit history skim can
  analyse`), which — correctly — does **not** mention `shallow` on a non-shallow
  repository.  The empty database records no `git_head`, so the first query after the
  repository's first commit rebuilds it automatically.  Plain queries are unaffected and
  stay silent.
- **`skim search` linked worktree HEAD resolution and temporal data** (#413) — in a
  repository with linked worktrees (`git worktree add`), `skim search` read HEAD from
  the per-worktree `.git` file and then attempted to resolve the symbolic ref in the same
  directory, finding nothing.  The result was `git HEAD : (none)`, a zero-byte temporal
  database, and `--hot`/`--cold`/`--risky` serving no temporal data in the linked worktree
  even though the history was fully present in the primary clone.  Fixed by following the
  `commondir` pointer from the per-worktree git dir to the shared repository, resolving the
  ref in the common directory's ref namespaces (loose refs then `packed-refs`).  Also fixes
  `--install-hooks`/`--remove-hooks` in a linked worktree (previously died with
  `Not a directory (os error 20)`): hooks now route to the shared `<commondir>/hooks`
  directory and both commands disclose the shared scope on stderr.  First-query cost after
  upgrade: one rebuild of `temporal.db` (previously the DB was absent or frozen).
  `--root <subdirectory-of-a-repo>` now also adopts the enclosing repository's HEAD
  instead of reporting no temporal data.
- **`skim search` symbolic-ref path validation tightened** (#482) — a `HEAD` file
  containing `ref: refs/../../../outside-sha` (a path that starts with `refs/` but
  escapes the git directory via `..` components) was read and its out-of-tree SHA was
  persisted into `index.skfiles` and `temporal.db`.  Fixed by applying the ADR-008
  canonical guard (`is_repo_relative_safe`) in addition to the existing `refs/` prefix
  check, so any symbolic-ref path containing `..`, an absolute root `/`, or a Windows
  prefix is rejected before the file is opened.

- **`skim search --rebuild` was a silent no-op when `temporal.db.build_backoff` was set**
  (#414, AD-414-16) — a per-HEAD backoff sentinel (`temporal.db.build_backoff`, written
  when a temporal build fails for a given HEAD commit) was checked unconditionally, so
  an explicit `--rebuild` was silently short-circuited as if it were an automatic quiet
  retry.  Fixed: `BuildLoudness::Loud` (the `--rebuild`/`--build`/`--update` path) now
  clears the sentinel at the start of the temporal rebuild (before the backoff gate),
  so an explicit rebuild always proceeds regardless of prior failures.  `--build` and
  `--rebuild` reach the clear unconditionally; `--update` reaches it only when
  `auto_refresh_if_stale` decides a rebuild is warranted.  Only the automatic quiet
  refresh path (`BuildLoudness::Silent`) still respects the sentinel to bound noisy
  retry loops.

- **`temporal.db` not rebuilt after SQLite-level corruption** (#414) — when
  `temporal.db` contained SQLite-level corruption (`SQLITE_CORRUPT` or `SQLITE_NOTADB`),
  skim now discards the corrupt file and immediately performs one rebuild attempt.
  Previously the corruption was reported in `temporal_state` but the file was left in
  place and no rebuild was triggered, leaving the temporal arm permanently degraded.

- **`--stats --json` emits a notice when `temporal.db` exists but has zero hotspot
  rows** (#414) — an existing but empty temporal DB (all hotspot rows deleted or a
  repo with only one commit) now reports `temporal_state: "empty"` and emits a
  degraded notice so callers know why temporal ranking returned no results.
- **`skim search --near` silently dropped when `--phrase` was also set** (#403):
  Two independent layers each had the same bug: reader.rs used `if want_phrase { phrase_alignments } else { near_match }`,
  and query.rs used `if phrase { Phrase } else if near { Near }`.  In both cases `--near N`
  was completely ignored when `--phrase` was present.  Fix: both layers now use an exhaustive
  `(phrase, near)` tuple match with a new `PhraseNear(N)` arm, so the composed semantic
  (ordered + total span ≤ N) is correctly dispatched at the posting-intersection layer and
  at the verify/CLI-gate layer. (#403)
- **`skim search --hot/--cold/--risky/--blast-radius` now honors `--offset`** (#404) —
  Standalone temporal paths silently ignored `--offset` because `limit` was threaded as a
  bare `usize` at the dispatch site and `offset` was never passed into `run_temporal_standalone`
  at all.  Fix: `Page{limit, offset}` is now propagated into `query_standalone` (all four
  temporal arms), `format_temporal_text` (page-aware headers and empty-page messages), and a
  bounded-page stderr notice is emitted when `has_more=true` so agents can detect the last
  page without the unsound `len < limit` heuristic.  `has_more` is also present in the JSON
  envelope on standalone temporal queries.  At `--offset 0` output is byte-identical to
  pre-#404 behavior for inputs with distinct temporal scores.  Equal-score results follow
  an updated path-ASC tiebreak (resolution 8) that differs from the implicit path-DESC
  ordering the old `.reverse()` produced — a negligible edge case in practice.

### Removed
- **`skim search index` legacy positional subcommand** (#375) — the bareword `index`
  as a leading positional to `skim search` was removed.  `skim search index` now
  runs a **lexical query** for the word "index" (exit 0, returns matching files) rather
  than building the index.  Builds go exclusively through the flag surface:
  `skim search --build` (incremental), `skim search --rebuild` (full rebuild from
  scratch), and `skim search --update` (refresh if stale).  A cold `skim search index`
  on a fresh project auto-builds the index before running the query (existing
  self-heal behavior — no change needed).  Historical `skim search index --rebuild`
  calls in previous release notes refer to past release behavior and are unchanged.

### Changed
- **`skim search --blast-radius` temporal ranking now uses co-change Jaccard strength** (#409) —
  The co-change POPULATION change (full DAG walk, merge commits skipped) shipped in #407 and is
  not re-described here.  This entry covers the RANKING change only.

  Prior to #409, the temporal RRF axis of a composite `skim search <text> --blast-radius FILE`
  query (including `--weights` variants) discarded each co-change partner's Jaccard score and
  assigned every partner a uniform temporal score of 1.0, sorted by internal FileId (which is
  the alphabetical index position of the file path in the manifest).  The result was that the
  co-change-strongest partner could rank last while the alphabetically-first file ranked first,
  regardless of co-change strength — a silent-degradation defect (ADR-009).

  After #409:
  - Each co-change partner carries its actual Jaccard co-change strength as its raw temporal score.
  - The blast-radius target (the `--blast-radius FILE` argument) ranks **first** in the temporal
    layer via a finite sentinel `SEED_STRENGTH = 2.0` (> maximum Jaccard of 1.0 by construction).
  - `merge_layer_scores`' per-layer sort is now a total comparator (score DESC, FileId ASC),
    eliminating any non-determinism from equal-score ties.
  - Unindexed co-change partners (paths recorded in `temporal.db` but absent from the lexical
    manifest — e.g., files outside a `--root` subtree) are now disclosed on stderr with a count
    of dropped partners (excluding the seed); exit code remains 0.  Additionally, when the
    blast-radius target file itself is absent from the indexed manifest, a separate notice is
    emitted on stderr (the target is excluded from scoring but the query continues).

  **User-visible consequences:**
  - `skim search <text> --blast-radius FILE --limit 1 --json` with a temporal-dominant
    `--weights` (e.g. `0,0,1`) now returns the **seed** (`FILE` itself), not the
    alphabetically-first co-change partner.  At default weights (`0.5,0.3,0.2`) the seed tops
    the temporal layer, but the fused ranking still combines the lexical axis, so a file with
    a strong lexical match may outrank it in the composite score.
  - `skim search <text> --blast-radius FILE --hot` (and `--cold`, `--risky`) may return a
    **different set** because the hotspot re-sort window is drawn from the newly-ordered fused
    ranking, not the old alphabetical ordering.  This is a correctness improvement, not a
    regression: the window now reflects the strongest co-change partners rather than the
    alphabetically-earliest ones (AC-19 user-visible consequence).
  - `skim search <text> --blast-radius FILE` with a co-change allowlist whose partners all
    resolve to zero indexed files (e.g. all partners deleted or outside the `--root` subtree)
    now returns zero results with the partial-drop notice on stderr, rather than silently
    falling back to an unfiltered lexical result list (AD-413-16 semantics restored).

- **`skim search` single-token queries now use AND-intersection + raw occurrence-count ranking** (#372) —
  Prior to this change, all lexical queries used a BM25F UNION pool: candidates ranked by BM25F score,
  which divides term-frequency by field length, penalising large files.  For single contiguous tokens
  (≥ 3 bytes, no interior whitespace — the common identifier search), the engine now:
  (1) AND-intersects the query's trigram posting lists (grep-exact, corpus-size-independent recall),
  (2) ranks surviving files by raw occurrence count (length-norm-free, AD-372-6) so large-file definers
  with multiple references are not buried by small stubs that have 1 occurrence in a tiny file.
  BM25F UNION is unchanged for multi-word queries.  The verify gate (literal substring membership)
  is preserved on both paths.  Result ordering for single-token queries may change after upgrade.
- **`skim search` lexical results are now filtered to files literally containing the query** (#355) —
  Prior to this change the n-gram index returned candidates ranked by BM25F score, but no
  literal-substring check was performed: a file could appear in results even if none of its
  bytes contained the exact query string (false positives from bigram-overlap noise).  A
  candidate-then-verify gate now reads each candidate file once and confirms the query string
  is present as a literal substring before the result is emitted.  Files that pass the trigram
  index but fail the literal check are silently dropped.  **Short queries (< 3 bytes)**:
  queries too short to generate any trigrams now trigger an all-files fallback (AD-355-7);
  the same verify gate applies, so only files literally containing the 1–2 byte query are
  returned.  Scores for short-query results are 0.0 (no trigram ranking possible).
- **`skim search --ast` output format** — text rows now render the score as `[N]`
  (previously `score: N`) and append a `:line` suffix plus a source snippet when the
  matched pattern node is line-recovered; degraded (non-recovered) rows omit both. JSON
  output gains optional `line` and `snippet` fields — additive, so existing consumers of
  `path`/`score` are unaffected. (#201)
- **`--root <subdirectory-of-a-repo>` now resolves the enclosing repository** (#413) —
  a `--root` that is a subdirectory of a git repository adopts that repository's HEAD
  (bounded ancestor walk, nearest match) and therefore builds real temporal data, where
  it previously reported `git HEAD : (none)` and `no temporal data`.  The temporal rows
  are scoped and re-anchored to the indexed subtree, so one `--root` is one result
  universe: every temporal arm returns only paths inside the subtree, and `--blast-radius`
  co-change peers outside it are dropped.  Pass the repository toplevel as `--root` for
  repository-wide ranking.  The repository that produced the rows is recorded as
  `meta.git_toplevel`; if the enclosing repository later changes, temporal arms refuse
  (no rows served, `temporal.db` byte-unchanged, exit 0) instead of silently rescoring —
  `--build`/`--rebuild`/`--update` re-anchor and disclose the old and the new toplevel.
  A subdirectory root gains its own `temporal.db`, so its first build walks history once.
  Staleness for adopted roots is scoped to a working-tree metadata scan (mtime + size)
  rather than a HEAD-SHA comparison: a commit that touches only files OUTSIDE the
  subtree does not trigger a rebuild of the subdirectory index, because the repo-wide
  HEAD advancing is not evidence that the subtree changed.
- **`skim search --install-hooks`/`--remove-hooks` now resolve git's own hooks directory**
  (#413) — the hooks path is resolved through the `commondir` chain (matching
  `git rev-parse --git-path hooks`) instead of being hand-built as `<root>/.git/hooks`.
  In a linked worktree this is the shared `<commondir>/hooks`, so installing or removing
  from one worktree changes hook behaviour for **every worktree** of the clone; both
  commands print the absolute resolved directory and disclose that scope on stderr, and
  `--remove-hooks` no longer prints a success line when nothing was removed.  Plain
  repositories and non-repository roots resolve to the same path as before.
  A `--root` that is a subdirectory of a git repository but has no `.git` entry of
  its own is **refused** — the command exits with an error naming the enclosing
  repository so the caller can re-run with the correct `--root`.
- **`skim search` temporal-arm degradation messages are now reason-specific** (#413) —
  previously, all "no temporal data" conditions on `--hot`/`--cold`/`--risky`/
  `--blast-radius` (and the temporal path of `--ast`) emitted a single generic message:
  `"no temporal data — run 'skim search' on a git repo to auto-populate"`.  That
  message is now reserved for the non-git case (root is not inside any git repository).
  Three reason-specific messages replace it for the remaining conditions:
  (1) **Unresolved HEAD** (unborn branch or reftable backend): starts with
  `"git HEAD could not be resolved to a SHA"`;
  (2) **Resolved HEAD, empty temporal build** (no git-log entries for the root):
  starts with `"git HEAD resolved but the temporal build produced no data"`;
  (3) **Resolved HEAD, anchor mismatch** (on-disk `temporal.db` was built from a
  different repository): starts with `"temporal data on disk was built from a
  different repository"`.
  Scripts or automation that matched the previous generic text will not match
  conditions (1)–(3); the stable prefix of each new message is the named constant
  in source (`HEAD_UNRESOLVED_TEMPORAL_MSG`, `TEMPORAL_BUILD_EMPTY_MSG`,
  `SUBDIR_ROOT_TEMPORAL_MSG`) for tests that need a reliable assertion target.

### Fixed
- **`skim search --rebuild`/`--build` now populate `temporal.db`** (#357) — explicit
  rebuilds previously produced only the lexical+AST index; temporal/co-change data
  (`--hot`/`--cold`/`--risky`/`--blast-radius`) was silently unavailable until the
  next auto-refresh cycle.  The rebuild path now calls `rebuild_temporal` after
  `build_index`, producing a complete index in one step.
- **`--hot`/`--cold`/`--risky`/`--blast-radius` self-heal a stale or missing `temporal.db`**
  (#357) — when the lexical index was Current but `temporal.db` was absent or its stored
  `META_GIT_HEAD` diverged from the current HEAD (e.g. post-upgrade, manual deletion, or
  a first rebuild after the above fix landed), these flags silently returned degraded
  output.  `auto_refresh_if_stale` now checks temporal staleness independently of lexical
  staleness and self-heals before the early-return.  Extends the #289 temporal auto-refresh
  to cover this previously-unguarded gap.  Non-fatal: a temporal failure never fails the
  lexical search (ADR-006/D5).
- **`skim search <text> --ast <pattern>` compound intersection no longer silently drops
  valid matches** (#356) — the old `CANDIDATE_POOL_K = 4` multiplier capped the lexical
  candidate pool at `limit * 4`, so files ranking beyond position `limit * 4` in the
  unfiltered lexical list were invisible to the intersection even when they satisfied both
  the text query and the AST pattern.  The lexical pool is now restricted to the exact
  AST-matched file set (`file_filter = AST set`, `sq.limit = |AST set|`), making the
  compound intersection complete by construction.  Part of the #198/#200 compound
  text+AST path.
### Changed
- **`skim proxy` is now gated behind a non-default `proxy` cargo feature** — default builds are
  HTTP/TLS-free (AC9); release binaries include the proxy. Source builds opt in via
  `cargo build -p rskim --features proxy` or `cargo install --path crates/rskim --features proxy`. (#352)
- **Proxy egress compression is now lossless-only (#427)** — All active engines on the
  `skim proxy` egress path are information-preserving:
  - **JSON minification** — structural whitespace removal only; value-equivalent, dup-key-safe,
    runtime-gated via `value_equivalent_raw` (budget: 200k nodes/request). Blocked on
    budget exhaustion or dup-key detection → byte-identical passthrough.
  - **Log deduplication** — annotated dedup with ×N counts and timestamp min–max ranges;
    all unique content preserved. Log header arithmetic fix: X lines → Y unique (Z duplicates
    removed) now correctly satisfies X−Z=Y.
  - **Code blocks** — pass through byte-identical on the proxy path (tree-sitter removed
    from the egress pipeline entirely). Measured win: ~14.6 ms → ~0.6 ms per 90 KB block.
  - **Policy tiers re-scoped** — `Policy::LosslessOnly` = byte-exact passthrough (no re-encoding,
    Subscription/Bearer auth); `Policy::Default` = lossless re-encoding allowed (ApiKey auth).

- **Cursor is IDE-only** — Cursor CLI has no rewrite-capable hook event; only the IDE
  (`.cursor/rules/*.mdc` guidance injection) is supported by `skim init`. No permissions
  seeding is offered for Cursor. Documented in `session/types.rs` operational contract.

- **Per-agent `<AGENT>_CONFIG_DIR` overrides honored on the write path** —
  `DetectionEnv::resolve()` now applies agent-specific env overrides on the install and
  uninstall write path in addition to the pre-existing detection path. `CLAUDE_CONFIG_DIR`,
  `GEMINI_CONFIG_DIR`, `CODEX_CONFIG_DIR`, `COPILOT_CONFIG_DIR`, and equivalents redirect
  `skim init` to the specified directory, enabling fully sandboxed integration tests without
  touching real agent config locations.

  > **Rollout note:** Binary-side changes (`ls -a` fidelity, Copilot hook response
  > strategy) take effect immediately after upgrading the binary. Config/guidance changes
  > (permissions seeding, Copilot hook re-home and legacy migration, updated agent guidance)
  > activate at the next `skim init` re-run.

### Removed
- **Lossy egress transforms removed (#427)** — The following content-discarding egress
  transforms are removed from the proxy path:
  - Code-body stripping via tree-sitter (replaced by byte-identical passthrough; latency
    improvement ~14.6 ms → ~0.6 ms per 90 KB block).
  - JSON value placeholders (replaced by minification or byte-identical passthrough).
  - Content-discarding log axes.
  - Tabular re-encoding is explicitly excluded from v1 (tracked in #430 with evidence gate).
  - Per-block agent-consent code compression deferred to #429.

### Breaking Changes

- **Exit-code remap: parse errors → 2, unsupported language → 3** — Scripts that
  branched on a specific non-zero exit code (not just `!= 0`) may need updating.
  See **Changed** below for full details.
- **Unknown-extension files now degrade to lossless passthrough (exit 0)** —
  Files with an unrecognised extension or unrecognised shebang previously produced
  a non-zero exit; they now fall back to byte-faithful passthrough (exit 0,
  applies ADR-002). Scripts that relied on a non-zero exit to detect unrecognised
  input must instead inspect the output. See **Fixed** below for full details.
- **`skim -` (stdin) without a language hint now exits 0** — Bare stdin with no
  `--language` flag, no `--filename` hint, and no recognisable shebang previously
  errored (non-zero). It now degrades to lossless passthrough (exit 0,
  applies ADR-002). See **Fixed** below for full details.
- **`skim grep`/`rg` output format changed to native passthrough — grouped renderer removed (ADR-009)** —
  `skim grep` and `skim rg` now emit output byte-identical to raw `grep`/`rg`
  (one `path:line:content` line per match), replacing the previous grouped
  file-header-per-match envelope. **Consumers that parsed the grouped format (bare file
  path lines followed by indented `:line: content` entries) must switch to the native
  `path:line:content` shape.** Tabs and leading whitespace are preserved. Line-count
  consumers (`| head -N`, `| wc -l`, `| sed -n`, `awk NR<=`) now see line-count ==
  match-count as expected.
- **`skim git log` silent 20-commit cap removed (ADR-010)** — `skim git log` no longer
  injects a silent `-n 20` limit on invocations without an explicit count flag.
  **Scripts or agents that relied on log output being bounded to 20 commits will now
  see the full log.** Explicit caps (`-n N`, `--max-count=N`, rev-ranges such as
  `HEAD~N..HEAD`) still work as supplied. Note: `git log -p` on large repos may
  approach the 64 MiB output ceiling.
- **`wc`, `df`, `du`, `find`, `ps` output format changed to native passthrough (ADR-009)** —
  These wrappers now emit output byte-identical to the raw tool, including control bytes:
  TAB (0x09) column separators and ESC (0x1b) sequences are no longer stripped. This replaces
  the previous `<tool> N` header/entry envelope and its silent 100-entry display cap. `du`'s
  POSIX `size<TAB>path` format is preserved, and an ESC byte anywhere in the output — in a
  colorized path or in a file name — no longer destroys the tabs on every line. Two documented
  limits remain: output is decoded as lossy UTF-8, so non-UTF-8 bytes in path names become
  U+FFFD, and a trailing newline is appended when the tool's output does not end with one.
  Measured impact of the old path: `find crates -name '*.rs'` lost 355 of 457 paths; `ps aux`
  dropped 705 of 805 processes and produced output 180 bytes larger than native for the records
  it did show; `wc` reformatted `      300 total` into ` total: 300`,
  silently breaking `| tail -1 | awk '{print $1}'` pipes. **Consumers parsing the old envelope
  format must switch to native output.** For `ps` specifically, truncation was the only mechanism
  reducing output volume — callers wanting fewer rows should pipe through `head`.
- **`skim ls` output format changed to native passthrough (ADR-009)** — `skim ls` now emits
  output byte-identical to raw `ls`, including the native `total <blocks>` header and control
  bytes (TAB, ESC) — `ls -G` / `CLICOLOR_FORCE=1 ls` color sequences are preserved, subject to
  the same lossy-UTF-8 and trailing-newline limits noted above. The previous path silently
  dropped 102 of 202 entries at the display cap and omitted the `total` header.
  **`tree` is unchanged** and still compresses. Consumers parsing the old skim-formatted `ls`
  output must switch to native format.
- **`skim golangci` subcommand renamed to `skim golangci-lint`** — The old `skim golangci`
  invocation now errors with "No such file or directory". Update any scripts or hooks that
  called `skim golangci` or used the `golangci` rewrite rule to use `golangci-lint` instead.
- **Every Full- or Degraded-tier `--json` run now emits one unconditional stderr line** —
  `ParseResult::completeness()` maps `Full` and `Degraded` completeness to `Lossy`, causing
  the JSON disclosure gate to write a `[skim] lossy view — …` line to stderr on every such
  invocation. A pipeline that collects both streams — `skim git status --json 2>&1 | jq` —
  now feeds non-JSON to `jq`. Redirect stderr before the `| jq` step: `skim … --json 2>/dev/null | jq`.
- **`createdAt`, `updatedAt`, and `targetCommitish` removed from `gh run view` and
  `gh release view` injected `--json` field sets** — `jq` expressions that extract these
  fields will see `null` or an absent-key error. Update field references accordingly.
- **`truncate_to_token_budget` signature extended (published rskim-core API)** — Two
  required parameters were added on this branch: `elision_hint: Option<&str>` (6th) and
  `source_line_count: Option<usize>` (7th). External callers compiled against the
  5-parameter signature fail to compile. Pass `None, None` to restore pre-branch behaviour.
  The next release **must be a major version bump** (3.0.0); `crates/rskim-core/Cargo.toml`
  and `crates/rskim/Cargo.toml` remain at `2.11.0` until `./scripts/release-prep.sh 3.0.0`
  runs on a `release/v3.0.0` branch.
- **`TransformConfig` gained a new `pub` field `elision_hint: Option<String>`** — The
  struct was not `#[non_exhaustive]`, so any downstream code that constructs `TransformConfig`
  with a struct literal fails to compile ("missing field `elision_hint`"). `#[non_exhaustive]`
  has been added to `TransformConfig` on this branch; existing callers that used struct-literal
  syntax must add `..Default::default()` or switch to the builder API
  (`TransformConfig::with_mode(mode)` and the `with_*` methods).
- **`truncate_to_token_budget` return contract inverted** — Previously, if the token budget
  was smaller than the omission marker, an empty string was returned. Now, a compact marker
  (no hint) is always returned for non-empty input even if it nominally exceeds the budget.
  Callers that branched on `output.is_empty()` to detect an over-tight budget must instead
  check whether the output equals the compact marker line.
- **`SkimError` is now `#[non_exhaustive]` (published rskim-core API)** — External code
  that performs an exhaustive `match` on `SkimError` without a catch-all arm fails to
  compile on the next release. Add a `_ => …` arm. New variants may be added in minor
  releases. `SkimError` carried no `#[non_exhaustive]` annotation at v2.10.0 — this is a
  new constraint on the published enum.
- **Literal-scanner errors surface instead of silently degrading** — Files exceeding
  `MAX_AST_NODES` or `MAX_AST_DEPTH` during literal collection now return
  `Err(SkimError::ComplexityLimit)` instead of silently stopping at the cap with a partial
  result and no signal. Callers that previously assumed `Ok` on every non-empty input must
  now handle this variant (`is_complexity_limit()` tests for it selectively).

### Added
- **`ElidedSide` enum (new, `#[non_exhaustive]`)** — New public type in `rskim-core`
  exposing which side of the retained window an elision marker accounts for. Six variants:
  `Truncated`, `Above`, `TruncatedInsideLiteral`, `TruncatedInsideFence`,
  `AboveInsideLiteral`, `AboveInsideFence`. The four inside-literal/fence variants support
  the literal- and fence-aware cut placement feature (#511). Already `#[non_exhaustive]`
  — new variants may be added in minor releases without a semver bump.
- **`skim doctor` subcommand** — Reports the running binary (absolute path + commit),
  every `skim` binary on `$PATH` with its commit and which one wins, hook pin state for
  each installed agent (pinned commit vs running commit, staleness verdict), the wrapper
  directory, and the cache/analytics database locations. Exit `0` when no drift is
  detected; exit `1` on any drift, so the command works as a CI pre-flight check. Commit
  resolution reads from `--version` output (`skim x.y.z (sha)`) rather than a `--commit`
  flag, so it correctly identifies binaries that predate the doctor subcommand itself.

- **`skim init --permissions` / `--no-permissions` / `--permissions-tier=<tier>`** —
  Consent-gated allowlist seeding for Claude, Gemini, Codex, and Copilot. Three tiers:
  - **seed** (default): seeds 8 arg-safe read-only wrapped tools (`df`, `diff`, `du`,
    `grep`, `ls`, `rg`, `tree`, `wc`) as allowlist entries. Excluded-for-cause:
    `find`, `env`, `printenv`, `dig`, `nslookup`, `ps` (network or process-enumeration
    risk). `Bash(skim <tool>:*)` prefix entries do NOT bound tool arguments — the seed
    set is individually arg-safety-vetted.
  - **mirror**: proposes exact-shape mirrors of the agent's existing allow rules, with
    mutating tools highlighted; sourced from the live settings file; deny/ask-aware (skips
    already-restricted rules). Claude-scoped only.
  - **blanket**: seeds all wrapped subcommands; requires a second hazard confirmation at
    the TTY prompt; refused for Codex (Codex is explicit-opt-in only for `--permissions`).
  - Interactive TTY consent is required before any entries are written — `--yes` never
    bypasses the grant prompt.
  - A sidecar manifest (`skim-permissions.json`) is written alongside the agent config on
    every seed; `skim init --uninstall` reads the sidecar for targeted removal so only
    skim-seeded entries are touched.
  - `--dry-run` enumerates the entries that would be written (with `[mutating tool]`
    annotations on mirror tier) without modifying any files.
  - Cursor and Crush have no permissions seeding (IDE-hook / no-hook channel only).

- **Transparency marker for hook-rewritten file reads** — When the PreToolUse hook
  rewrites `cat`/`head`/`tail` on a code file into `skim <file> --mode=pseudo` (or
  `--mode=structure` for declaration files), the rewritten command now carries a
  `SKIM_REWRITTEN_FROM=<cat|head|tail>` env token. After transformation, if the served
  view differs from raw file bytes, skim emits a one-line stderr notice:
  `[skim] transformed view (cat → skim --mode=pseudo): not raw file bytes — SKIM_PASSTHROUGH=1 for raw output`.
  Multi-file: one aggregate line (`2/3 files not raw bytes`). The marker is silent for
  byte-identical outputs (guardrail passthrough, unbounded `--mode=full`), direct `skim` calls
  (no tag), and unknown-value env vars (closed-vocabulary guard prevents injection).
  Cache hits also emit the marker when the cached view differs from raw.
- **Agent guidance documents command wrapping** — The guidance injected by `skim init`
  now includes a "Command wrapping" section explaining that the rewrite hook may run
  supported commands as `skim <tool>` (same arguments, same exit code, compressed
  output). Guidance wording corrected: file reads (`cat`, `head`, `tail`) are rewritten
  into direct skim reads showing a structured view (not raw contents), and skim prints
  a one-line stderr notice whenever the served view differs from the raw file.
  The previous claim "does not change what the command did" has been replaced with
  accurate wording. Agents are instructed to flag garbled or incomplete compressed
  output to the user rather than silently working around it. Existing installs pick up
  the new section on the next version bump + re-pin (per ADR-004; binary-side fixes
  below are effective immediately after rebuild).
- **Bash / shell language support** — Full tree-sitter-bash grammar integration
  (`Language::Bash`). Structure mode strips `function_definition` bodies to `{...}`
  while preserving function names and all top-level commands/variable assignments.
  Zero-function scripts (pure top-level commands like deploy.sh) render meaningfully:
  all commands and variable assignments are visible. Shebang auto-detection recognises
  `#!/bin/bash`, `#!/bin/sh`, `#!/usr/bin/env bash`, and the `env -S` form; supports
  `dash`, `zsh`, `ksh`, `mksh`, `fish` dialects. CRLF-tolerant (`\r\n` shebangs work).
  Also detects shebangs for `python`, `node`, and `ruby` on extensionless files.
  `--language bash` (alias `sh`) available for explicit override. Unknown-extension
  files with an unrecognised shebang degrade to lossless passthrough (ADR-002) with a
  `SKIM_DEBUG=1` notice; all 6 modes have explicit Bash arms.

### Fixed
- **`skim ls -a` / `--all` now retains `.` and `..` entries** — `parse_ls` previously
  stripped `.` and `..` unconditionally, silently truncating listings requested with
  `-a`/`--all`. Fix threads an `include_dotdirs` flag through both long-format and
  plain-format accumulation paths; retained dotdirs are included in the entry count.
  Honors compress-never-truncate (#317).

- **Copilot CLI hook re-homed to `~/.copilot/hooks/skim.json`** — Skim previously
  installed Copilot hook config under `~/.github/` (a location the Copilot CLI never
  reads). The hook is now written to `~/.copilot/hooks/skim.json` (or
  `$COPILOT_HOME/hooks/skim.json`) using the documented hook-file envelope
  (`{"version":1,"hooks":{"preToolUse":[…]}}`). On re-init, guarded migration
  removes legacy `~/.github` artifacts (settings entry, hook script, SHA sidecar)
  only when the new-location artifacts already exist; each removal is non-fatal and
  idempotent.

- **Copilot hook response now uses `modifiedArgs`** — Skim's Copilot PreToolUse response
  previously included a `permissionDecision` field the protocol does not require. The
  response is now `{"modifiedArgs":{"command":"<rewritten>"}}` with no `permissionDecision`
  or `reason`. No-rewrite invocations emit no output (empty stdout, existing convention).
  Requires Copilot CLI >= 1.0.24 (released 2026-04-10); older CLIs silently ignore
  `modifiedArgs` — inert passthrough, not breakage. Schema verified 2026-07-11 against
  GitHub Copilot CLI hooks-reference and hooks-configuration documentation.

- **`head`/`tail` rewrite now uses `--mode=full` (verbatim lines)** — The rewrite hook
  previously mapped `head -N file` / `tail -N file` on code files to `--mode=pseudo`,
  mutating the shown lines (e.g. stripping trailing `;`). The hook now uses
  `--mode=full --max-lines N` / `--mode=full --last-lines N`, so every shown line is
  verbatim source. Per ADR-016 the elision marker occupies one of the N slots, and the
  count in the marker is in source lines. Declaration files no longer get
  `--mode=structure`; all code-file `head`/`tail` reads now use `--mode=full`.

- **Bare `head`/`tail` now apply the POSIX default bound** — Previously, bare
  `head file` / `tail file` (no count) were rewritten with no line bound, rendering the
  whole file. They now produce `--mode=full --max-lines 10` / `--last-lines 10`,
  matching POSIX default behaviour.

- **Signed `head`/`tail` counts are no longer rewritten** — `tail -n +5` (skip-to-line
  form) was previously inverted into "last 5 lines". Signed counts (`+N`, `-N` forms)
  are now passed through raw alongside the already-excluded `tail -f` and `head -c`
  forms.

- **`skim doctor` exit-code contract changes (#488)** — Two user-visible changes
  to which conditions drive `skim doctor`'s exit 1:

  - **Binary pin mismatch is now advisory (⚠), not drift (✗)** — Previously, when the
    hook script pinned a different binary path than the one currently running (same
    version and commit, different absolute path — the two-clone scenario), `skim doctor`
    exited 1. It now exits 0 and prints a `⚠` advisory line, because the running binary
    is identical in every meaningful way. **If you use `skim doctor` as a CI pre-flight
    to catch wrong-clone issues, note that this signal has been demoted.** The wrapper
    surface (below) now contributes to exit 1 instead, providing an equivalent signal
    via a different mechanism.

  - **Compiled SHA absent from the current repo no longer exits 1 (fix)** — When a user
    ran `skim doctor` inside their own project (not the skim source repository),
    `git cat-file -e <sha>^{commit}` failed in their repo (the sha has never been there)
    and doctor incorrectly exited 1. The staleness section now returns neutral (`–`) for
    an absent SHA rather than treating absence as drift.

  - **Wrapper target drift now exits 1 (new signal)** — `skim doctor` now resolves each
    wrapper symlink in `~/.skim/bin/` with `read_link` and compares the canonical target
    against the running binary. A wrapper pointing at a stale or foreign skim binary now
    reports `✗` and exits 1, partially restoring the wrong-clone detection signal removed
    by the pin-mismatch demotion above. Foreign symlinks (target stem ≠ `skim`/`rskim`)
    are reported as `⚠` and do not affect the exit code.

- **`skim init` now REPAIRS tampered hook scripts instead of laundering them** — When
  `skim init` ran on an install where the hook script had been manually edited (tampered)
  but the version/commit markers were unchanged, the previous self-heal path would
  re-hash the on-disk tampered bytes and write them into the integrity manifest, so a
  subsequent `skim doctor` would report Verified — for the wrong content. The installer
  now classifies script integrity before deciding whether to return early: a `Tampered`
  verdict falls through to the full regeneration path (restoring the known-good script
  content), while `Verified`/`NoManifest` continue to return early as before (applies
  PF-016, ADR-004).

- **`skim doctor` now detects tampered hook scripts (#471)** — Previously, doctor
  derived its hook-health verdict entirely from `SKIM_HOOK_*` markers parsed out of the
  hook script text, so a tampered or manually edited script could still pass as healthy
  (the verdict came from the very bytes under test). Doctor now consults the SHA-256
  manifest written at install time — an independent artefact the hook script cannot
  influence — before checking pin/currency state. A mismatched hash exits 1 and names
  the suppression coupling ("a failed integrity check also silences drift detection on
  this agent's hook channel") so users know both output channels are untrusted.
  **Intended behaviour change:** `skim doctor` now iterates all supported agents
  (`AgentKind::all_supported()`) for integrity checks, while hook-time integrity
  verification remains ClaudeCode-only (`rewrite/hook.rs`). Machines with hand-edited
  codex, gemini, cursor, copilot, or crush hook scripts will **newly report ✗ on
  `skim doctor`**; run `skim init --agent <name>` to reinstall and clear the flag.
  Pre-manifest installs (no `.sha256` sidecar) remain advisory (`⚠`) and do not drive
  exit 1 — backward compatibility is preserved for installs predating the manifest feature.
  **Widened (#471 follow-up):** the `NoManifest` path now falls through to the pin/currency
  checks rather than returning early, so drift in the hook version or binary pin is still
  reported even when the manifest is absent.  The advisory message is appended to the
  pin/currency verdict; drift=false is preserved.

- **`strip_ansi` no longer destroys TABs and other C0 controls when an ESC byte is
  present (#465)** — `strip_ansi()` previously delegated to `strip_ansi_escapes::strip_str`,
  which drives a `vte` state machine that emits only printables + `\n`, silently discarding
  ALL C0 control bytes including TABs whenever a single ESC byte appeared anywhere in the
  buffer. A single colour code on line 2 would destroy the `\t` column separators on lines 1
  and 3. The function now uses `strip_escape_sequences` — the same ESC-scoped scanner already
  used by `strip_ansi_cow` — which removes only ESC-rooted sequences and leaves every other
  byte unchanged. **Scope:** both `strip_ansi()` and `strip_ansi_cow()` were affected —
  `strip_ansi_cow`'s no-ESC fast path only skipped the *allocation*, and once any ESC byte
  was present it fell through to the same vte stripper. Both now route to the new scanner,
  which covers every caller of
  `strip_ansi()`: cargo/make/gradle/maven/tsc build output, pytest/jest/vitest combined output,
  `gh` streaming lines, `git status` raw baseline, and vitest regex parsing. TABs, BEL, BS,
  VT, FF, and CR bytes in build/test/VCS output now survive ANSI stripping in all paths.
  The `strip-ansi-escapes` crate dependency is removed from the workspace (no remaining callers).

- **`strip_escape_sequences` unterminated-sequence safety (#317 / #465 follow-up)** —
  Previously, an unterminated CSI (`ESC [` with no final byte before end-of-input) or OSC
  (`ESC ]` with no BEL or ST before end-of-input) silently discarded all remaining content
  in the buffer — a "compress, never truncate" violation. Both loops now cap at 2 KiB and
  emit the consumed bytes **literally** rather than dropping them when the cap is exceeded or
  the input ends mid-sequence.  Additionally, the bare-ESC arm no longer consumes the
  following byte unconditionally: only bytes in `0x20..=0x7e` (valid 2-byte-sequence second
  bytes) are consumed, so a lone ESC before `\n` no longer merges two lines.  The same
  guarantee now covers bytes that cannot legally appear *inside* a sequence body: a CSI byte
  outside `0x20..=0x3f`, or a C0 control other than BEL/ESC inside an OSC body, ends the scan
  and emits the consumed bytes literally.  Without this, a malformed `ESC [ 3 2` kept scanning
  past the line break to the first byte in `0x40..=0x7e` — the next line's first letter —
  swallowing the newline and that letter, merging two lines.

- **`skim git show` reads AST breadcrumb source from the commit, not the working tree
  (#467)** — `git show <ref>` rendered its AST breadcrumbs from whatever the file looks like
  on disk *now*, so any uncommitted edit produced breadcrumbs describing symbols that do not
  exist in the commit being shown. The rendering path now takes an explicit `is_show` intent
  parameter (rather than re-sniffing argv) and resolves the blob at the shown ref; `git diff
  A B` likewise resolves the new-side ref. Independently, a `source_matches_diff` backstop
  verifies every context and added line against the resolved source before any breadcrumb is
  emitted — on mismatch the file falls back to raw hunks. This catches what the ADR-001
  net-savings guard cannot: a wrong-revision render can be *smaller* than raw and so passes a
  size check while showing wrong content. The fallback is a no-loss raw fallback and is
  therefore `SKIM_DEBUG`-gated per ADR-011. `git diff <ref> <path>` written without `--`
  (e.g. `git diff HEAD src/foo.ts`) still resolves to the working tree.

- **`SKIM_WRAPPERS_DIR`** — new override for the `~/.skim/bin/` wrapper symlink directory
  used by `skim init --wrappers` and `skim init --uninstall`; an empty value is treated as
  unset. Added so the test suite can confine wrapper installation to a sandbox instead of
  mutating the developer's real home directory (#472). `InstructionEnv` now also honours
  `GEMINI_CONFIG_DIR` and `COPILOT_CONFIG_DIR` when resolving guidance files, matching the
  `DetectionEnv` behaviour those variables already had — previously `skim init --uninstall`
  could remove the real `~/.gemini/GEMINI.md` even under a redirected config dir.

- **`skim init` self-heals a missing SHA-256 manifest (#471 follow-up)** — Previously, if
  the `.sha256` sidecar was absent (e.g. due to a transient write failure at install time,
  a backup tool removing it, or a read-only filesystem edge case), re-running `skim init`
  on an already-current install would hit the "already up to date" fast path and return
  without restoring the manifest — making `skim doctor`'s advice ("run `skim init --agent
  {agent}`") a no-op.  Fixed by: (1) adding a manifest-presence check to the fast path so
  a missing manifest bypasses it; (2) writing the manifest on the "already current" script
  path in `create_hook_script` before printing "Skipped"; (3) propagating manifest write
  errors with `?` instead of swallowing them silently (the error names the manifest path and
  says the hook directory must be writable).  Manifest removal during uninstall now also runs
  outside the `if script_exists` guard, so a sidecar left behind by a hook whose script file
  was deleted out from under it is cleaned up along with the registration.  (An uninstall
  still short-circuits when neither the registration nor the script exists, so a fully
  orphaned sidecar is left in place — harmless, since re-installing always rewrites it.)

- **`skim init --yes` now re-pins the hook script after an in-place rebuild at the same
  version (#466)** — `hook_is_current()` previously compared only the binary path and
  version string, so a `cargo build` that incremented the commit SHA while keeping the
  same `x.y.z` version was treated as "already up to date" and the stale commit pin was
  left in place. The predicate now additionally compares `SKIM_HOOK_COMMIT` against the
  compiled-in SHA, so any rebuild triggers a re-pin.

- **`skim init` now fails loudly if it cannot resolve its own binary path** — A
  `.unwrap_or_default()` fallback in `generate_hook_script` would silently produce a hook
  script with an empty `SKIM_HOOK_BINARY` value, writing an unpinned script with no
  error. This is replaced by a loud `Result` failure and an empty-path assertion, so the
  error surfaces before any script is written.

- **`SKIM_DEBUG=1` startup provenance line routes to `hook.log` in hook mode, not
  stderr** — In prior versions, enabling `SKIM_DEBUG` while running under the hook emitted
  a startup notice to stderr, violating the GRANITE #361 Bug 3 requirement (skim must
  never write to stderr in hook mode). The startup line is now routed to `hook.log` when
  the hook context is active, keeping stderr byte-clean.

- **`skim git status` branch header now mirrors native `git status -sb` format** — The
  branch line now renders as `## branch...upstream [ahead N, behind M]` (matching native
  `git status -sb` output exactly), with counts derived from the `# branch.ab`
  porcelain-v2 field. A missing `# branch.ab` line (upstream ref deleted) renders
  `[gone]`. Previously the bracket format differed from native git output.
- **`skim diff` now includes unified patch content alongside file statistics** — In
  addition to the per-file `+N,-M` stat header, the diff renderer now emits the actual
  changed lines (unified patch body). Files beyond the display cap produce an elision
  marker with exact counts and a `SKIM_PASSTHROUGH=1` hint for lossless access
  (applies ADR-011).
- **No-loss raw-fallback stderr banners now gated behind `SKIM_DEBUG`/`--debug` (ADR-011)** —
  Notices that fire when skim chose to emit raw bytes (guardrail chose raw, unexpected
  tool exit, tool killed by signal) are now silent by default and appear only when
  `SKIM_DEBUG=1` (or `--debug`) is set. **Loss-bearing elision markers** (truncation
  notices with exact counts and a `SKIM_PASSTHROUGH=1` hint) and the ADR-008 lossy-view
  transparency marker **remain unconditional.** Set `SKIM_DEBUG=1` to restore diagnostic
  banner output.
- **Fileops dispatcher no longer intercepts tool-level `-h` as help** — `file/mod.rs`
  narrowed its help guard to `--help` only, mirroring the `db/mod.rs` hostname-flag
  precedent. `grep -h` (no-filename), `ls -h`/`du -h`/`df -h` (human-readable sizes)
  now reach their handlers instead of printing skim's fileops help. `rg -h`/`rg --help`
  added to rg's rewrite skip-list (for rg, unlike grep, `-h` is a genuine help flag;
  without the skip, `rg --help` would be rewritten and show skim's help instead of rg's).

- **Pseudo mode preserves function return types as API surface (A4 contract)** —
  Return type annotations are API contracts callers depend on; they are now preserved
  in pseudo mode alongside visibility modifiers, mirroring the commit c244a12
  visibility fix. For Python and TypeScript, param, variable, and property type
  annotations are still stripped. Rust preserves parameter types (pseudo mode strips
  only lifetimes, type parameters, where clauses, and attributes for Rust).
  Affected languages: Python (`-> T`), TypeScript (`: T` at return position), Rust
  (`-> T` via normal recursion — the former strip_rust_return_type special-case is
  removed). A position-aware guard (`is_return_type_annotation`) stops recursion at
  the `return_type` field child, preserving nested generics (`Promise<User>`,
  `tuple[int, str]`) wholesale.

- **`skim init` summary and dry-run output protocol-driven for Copilot and Gemini** —
  `print_install_summary` and `print_dry_run_actions` now accept an explicit
  `AgentKind` parameter and branch on `protocol.uses_dedicated_hook_file()`:
  Copilot CLI (the only dedicated-file agent) prints a "Register hook: …/skim.json"
  / "Would write: …/skim.json" line instead of the incorrect "Patch settings" /
  "Would patch settings.json" wording. Settings-based agents use `hook_event_key()`
  instead of a hardcoded `"PreToolUse"`, so Gemini shows `BeforeTool` and Cursor
  shows `preToolUse` in their respective output lines.

- **`skim gh pr checks` tabs destroyed by ANSI-strip + exit-8 raw-forwarded before
  parse** — `gh pr checks` emits TAB-separated output but gh's `ToolRunConfig` had
  `skip_ansi_strip: false`, so `strip_ansi_escapes` dropped `\t` before
  `RE_GH_CHECK_TAB` could match, causing fall-through to Passthrough. Independently,
  `expected_exit_codes: &[]` classified gh's exit 8 (pending/failing checks) as
  `UnexpectedFailure`, raw-forwarding the output before parsing. Fixed: set
  `skip_ansi_strip: true` (gh emits no ANSI when piped) and `expected_exit_codes:
  &[8]`. Exit 8 is still propagated so callers see the true check state. Blast
  radius: CONFIG is shared by all `run_tool` gh routes; `gh run watch` is unaffected
  (streaming path). A hypothetical gh exit-8 from a non-checks route falls to
  Tier-3 passthrough with exit code preserved.

- **`skim diff` tab-split header fused path to mtime** — `diff -u` emits
  `--- path\t<mtime>` headers and `try_parse_standalone_unified` splits on `\t` to
  extract the path. With `skip_ansi_strip: false`, the tab was dropped by
  `strip_ansi_escapes`, fusing path and timestamp into a single token. Fixed:
  set `skip_ansi_strip: true` (diff emits no ANSI). The ADR-001 net-savings guard
  is undisturbed.

- **`git diff` output could exceed raw size** — The default diff renderer walked the
  full AST node body for each hunk, emitting 2–5× the raw patch size for large files.
  Replaced with a hunk-scoped path (`render_default_scoped`) that emits only the
  container breadcrumb header plus the hunk's own changed lines, so output is ≤ raw in
  all cases. Orphan hunks (changed lines outside all AST node ranges, e.g. EOF
  deletions or between-function additions) render as raw patch lines so no content is
  silently dropped. An ADR-001 guardrail is wired into `run_diff` (text output) so a
  net-expansion is never forwarded.

- **`mypy` produced blank output on a clean run when injecting `--output json`** —
  mypy writes nothing to stdout in JSON mode when there are zero issues. Agents
  received empty output instead of "Success: …". A new `synthesize_success_line`
  knob on `ToolRunConfig` emits a configured line when exit code is 0 and compressed
  output is empty. mypy is configured with `synthesize_success_line = "mypy OK 0
  issues"` and `injected_format_flag = "--output"`. Synthesis is suppressed when the
  user already supplied `--output` themselves. A companion `injected_format_flag`
  field prevents prepare_args from injecting the format flag twice.

- **`ls -R` and multi-path `ls` lost per-directory section structure** — `try_parse_ls_long`
  was a flat single-pass parser that ignored `"dir:"` section headers from `ls -R` and
  multi-path invocations. Empty directories silently vanished (only `total`/`.`/`..`
  lines were present). Fix dispatches to a sectioned parser when the output contains
  section headers, rendering each section with its label header. Empty directories now
  produce a labelled section with 0 entries rather than disappearing.

- **`skim grep`/`rg` matched-content parser removed — native byte-faithful passthrough (ADR-009)** —
  The grouped parser (`try_parse_single_target`, `try_parse_file_line_content`,
  `extract_match_fields`) has been removed along with its content-normalization logic.
  `skim grep`/`rg` now emit output byte-identical to raw `grep`/`rg`, preserving all
  tabs and leading whitespace intact. See **Breaking Changes** for consumer impact
  (applies ADR-009).

- **Hook scripts used a bare `skim` exec that silently ran the wrong binary after
  `skim` was updated or reinstalled** — Generated hook scripts now embed `SKIM_HOOK_BINARY`
  (the canonicalized absolute install-time path) and `SKIM_HOOK_COMMIT` (short git SHA)
  at generation time via a `build.rs` compile-time constant. At runtime the hook
  executes via the pinned binary with a PATH fallback. `hook_is_current()` now checks
  for the `SKIM_HOOK_BINARY` export — hooks generated before this fix are treated as
  stale and `skim init` will prompt to reinstall. A version-mismatch helper warns when
  the running binary differs from the pinned binary SHA.

- **Manually repointing a pinned hook script's binary path triggers an integrity warning**
  — This is expected behaviour. Editing the script bytes by hand changes its SHA-256
  checksum, so the run-time integrity check (`check_hook_integrity`) reports the script
  as "tampered"; a repointed `SKIM_HOOK_BINARY` path also trips the binary-path check
  (`check_hook_binary_mismatch`). Both checks fire at hook run time — the install-time
  currency predicate (`hook_is_current`) is not involved and never yields "tampered".
  Run `skim init --uninstall --force` to remove the modified script (the `--force`
  flag bypasses the tamper guard on uninstall), then `skim init` to regenerate a
  clean script pointed at the current install location (applies ADR-004).

- **`--version` now prints `x.y.z (<shortsha>)`** — The version output includes the short
  git SHA of the build commit (compiled in via `build.rs`). This makes it straightforward
  to identify which exact commit a running binary was built from, which is useful when
  debugging hook-version mismatches reported by `hook_is_current()`.

- **Markdown headings appear in reverse order in structure/signatures output** — The
  `extract_markdown_headers_with_spans` function collected headings via a depth-first
  visit stack (LIFO) which emitted sibling headings in reverse source order; a document
  with `# A`, `## B`, `## C` produced `C → B → A` output. The fix adds a single
  ascending sort on `source_start_line` before the texts/spans/line-map pipeline, so
  headings are always emitted top-to-bottom regardless of tree traversal order.

- **`cargo nextest run` dropped the `run` subcommand token in rewrites** — The rewrite
  rule for `cargo nextest run` was `rewrite_to: &["skim", "cargo", "nextest"]`,
  silently dropping `run`. This caused the dispatch layer to receive `nextest` without
  `run`, fell through to the wrong handler, and also triggered a fragile
  `args.iter().any(|a| a == "nextest")` sniff in the cargo test driver that
  occasionally mis-identified standard `cargo test` runs. Three-layer fix: (a) preserve
  `run` in the rewrite rule; (b) replace the sniff with an explicit
  `runner_args.first() == Some("nextest")` check threaded from the dispatcher (A2
  contract); (c) correct the test-failure output path — nextest writes its entire report
  (including the summary) to *stderr*, leaving stdout empty, so its failures must be
  forwarded raw rather than routed into skim's stdout-keyed compress path (which would
  emit nothing — the net-savings guard baselines against the empty stdout — or
  mis-count, since the embedded per-process libtest line reports a single binary, not
  the whole run). nextest's test-failure exit `100` (distinct from libtest's `101`) is
  therefore deliberately *not* added to the compressible-exit set; every non-zero
  nextest exit forwards the full, accurate report verbatim. (#317 compress-never-truncate)

- **Pseudo mode stripped visibility/export modifiers, losing API surface** — Pseudo mode
  is intended to remove syntactic noise while preserving code semantics. Visibility
  modifiers (`pub`, `export`, `public`, `private`, `protected`, `internal`,
  `fileprivate`, `open` in Swift) are API surface — they affect what callers can see —
  not noise. Removing them silently changed the semantics an LLM reads. The fix removes
  visibility keywords and node kinds from all per-language `PseudoRules` strip lists.
  Non-visibility structural modifiers (`static`, `final`, `abstract`, `virtual`,
  `override`, `sealed`, Kotlin `open`/`data`) remain stripped as before. C++ access
  specifiers (`public:`, `private:`) are similarly preserved. (A4 contract)

- **`ls -la` output double-counted `.`/`..` entries and emitted a redundant header** —
  `try_parse_ls_long` matched the permission-line regex against `.` and `..` dotdir
  entries, inflating the dir count by 2. It also prepended a `"LS: N entries …"`
  summary line before the file list; `FileResult::render` then emitted a second `ls N`
  header, producing two headers in the rendered output. Fixes: skip `.` and `..` before
  counting (trimming the trailing `/` added by `-F`/`-p` before the name comparison);
  remove the prepended summary entry; fold the dir/file breakdown into the footer so it
  reads `"… — D dirs, F files"` when entries are elided or `"D dirs, F files"` when all
  fit. Empty directories (only `total`/`.`/`..` lines) return a well-formed `Full`
  result with 0 entries rather than `None`, preventing Tier-2 from mis-tokenising those
  lines.

- **Unified `SKIM_CACHE_DIR` resolution — honored by all cache subsystems (#359 Phase B)** —
  Previously `SKIM_CACHE_DIR` was silently ignored by the parser cache and the default
  `analytics.db` path (`cache::get_cache_dir` read only `dirs::cache_dir()`) while the
  search index and hook log respected it. This caused partial relocation: some skim state
  moved, some stayed under `~/.cache/skim` (PF-002).

  The fix introduces a single source of truth:
  - `cache::cache_root_from(override_dir)` — pure resolver (no I/O); filters empty paths.
  - `cache::cache_root()` — reads `SKIM_CACHE_DIR` and delegates to `cache_root_from`.
  - `cache::get_cache_dir()` now calls `cache_root()` before the mkdir/chmod block.
  - `cmd::hook_log::CacheEnv::resolve_cache_dir()` now delegates to `cache::cache_root_from`
    instead of its own inline resolver.

  **Behavior change:** `SKIM_CACHE_DIR` now also relocates the default `analytics.db`
  (previously it did not). `SKIM_ANALYTICS_DB` still takes precedence over the relocated
  default when explicitly set. Empty `SKIM_CACHE_DIR` is treated as unset (falls back to
  the platform default `~/.cache/skim`). **Caveat:** pre-existing history at the old
  `~/.cache/skim/analytics.db` is **not migrated** — setting `SKIM_CACHE_DIR` for the
  first time causes `skim stats` to start from an empty DB at the new location; the old
  file remains at `~/.cache/skim/analytics.db` and must be moved manually if you want to
  preserve history.

- **Plain `skim <file>` now always records token-savings analytics (#359 Phase A)** —
  Previously a plain `skim <file>` (and stdin, glob, and directory invocations) only
  recorded analytics when token counts were already present in the parser cache from a
  prior `--show-stats` run; cold-cache and plain-warmed-cache runs silently dropped all
  data. The fix introduces a unified `record_file_ops` path that records token counts
  independent of cache state, with the detected language attached to each row. Multi-file
  invocations (glob, directory) now emit one analytics row per file instead of a single
  aggregate. **Dashboard metric note:** `skim stats` computes `invocations` as a row count,
  so a 3-file run now contributes +3 to the invocations counter instead of +1; historical
  data recorded before this release used the old single-row-per-invocation convention, so
  `invocations` comparisons across the upgrade point will reflect this change in counting
  semantics.

- **Oversized files now degrade to a lossless raw passthrough instead of erroring** — Files
  exceeding the AST node cap or line cap previously aborted with "Too many AST nodes / Possible
  malicious input". They now fall back to a full byte-faithful raw pass-through (signalled via a
  typed `ComplexityLimit`), so agents always see content rather than an error. `--max-lines` and
  `--last-lines` are honored, so a head-style request still yields the requested window. AST depth
  caps (guarding against unbounded recursion) remain hard errors.

- **`skim -` (stdin) without a language hint now degrades to lossless passthrough (exit 0)
  instead of erroring** — Previously, piping content to skim with no `--language` flag,
  no `--filename` hint, and no recognisable shebang produced an error and exited non-zero.
  stdin now falls back to a full byte-faithful passthrough consistent with the file-path
  degrade policy. Shebang auto-detection (`#!/usr/bin/env python3`, `#!/bin/bash`, etc.)
  still applies before the passthrough decision — only plain content with no detectable
  language degrades. Use `--language` for reliable transformation when the language cannot
  be inferred (applies ADR-002).

- **`skim search index` no longer shadows the search term "index"** — Previously `skim search index`
  always triggered an index build, making the literal term "index" unsearchable. The dispatch now
  routes to the build path only when trailing args fit the build grammar (`--force`, `--root`,
  `--max-files`, `--index-dir`); with any query flag or extra positional terms it searches for the
  literal string "index". `skim search -- index` forces a search via the POSIX `--` escape. Bare
  `skim search index` (no extra args) still triggers a build (backward-compatible).

### Added
- **`rskim-tokens` crate (L3 Wave-1)** — Multi-provider token counting library (cl100k /
  o200k / Anthropic-offline / heuristic). Default build is HTTP-free; `net-anthropic` feature
  gates the API-backed counter. `skim`'s internal token counting now delegates here
  (`--show-stats` output unchanged). (#300)
- **`rskim-contract` crate (L3 Wave-1)** — Byte-faithful contract / fail-open guardrail layer
  for LLM transcript mutation; codifies 8 safety invariants as a typed contract + conformance
  harness. (#301)
- **`rskim-llm` crate (L3 Wave-1)** — Typed LLM request model for Anthropic/OpenAI bodies
  with byte-identical round-trips, provider auto-detection, and content-block classification.
  (#302)

### Fixed
- **`gh` output-steering flags now pass through on both paths** — Two bugs
  caused `gh issue view 93 -q .body` and similar invocations to be reformatted + truncated
  instead of passed through raw:
  1. The hook rewrite skip-list (`rules.rs`) only contained the long-form flags (`--jq`,
     `--template`, `--web`) but missed the short aliases (`-q`, `-t`, `-w`) and `--json`.
     Now every gh rule that skips on a long form also skips on the short alias; `--json`
     is added to every gh rule except `gh api` (which has no `--json` flag) and
     `gh run watch` (streaming TUI).
  2. The handler (`cmd/infra/gh/mod.rs`) — reached via the PATH wrapper and direct
     `skim gh …` — had no output-steering check, so it reformatted and truncated output
     regardless of flags. A new transparency gate fires before the subcommand match:
     when `--json`, `--jq`, `-q`, `--template`, or `-t` are present (before `--`), gh
     is invoked via `run_raw_passthrough` (UTF-8, capped at `MAX_OUTPUT_BYTES`; see
     tracking issue #317 for the streaming/non-UTF-8 follow-up).

  `--web`/`-w` are intentionally excluded from the handler gate (no stdout to corrupt;
  `-w` is `--workflow` on `gh run list`). Glued short values like `-q.body` are not
  matched by design — consistent with the existing engine strict-match semantics.
  Plain `gh issue view N` (no output flag) still compresses as before.
  `gh api` and `gh run watch` are exempt from the `--json` steering check at the
  handler gate (matching the rewrite skip-list); only `--jq`/`-q`/`--template`/`-t`
  trigger passthrough for those subcommands.
- **Test-runner exit-code fidelity** (#350) — A passing suite whose output skim cannot
  parse now exits 0 instead of 1. Previously `resolve_exit_code` treated an unparseable
  exit-0 result as a failure (exit 1); it now propagates the child's zero exit code
  verbatim. Genuine non-zero exits from failing suites are preserved unchanged on all paths.
- **Git diff changed-line de-duplication** (#350) — Lines appearing in a hunk covered by
  adjacent diff ranges are now emitted exactly once. A per-`FileDiff` `EmittedCursor` tracks
  the last-written position; overlapping ranges advance the cursor rather than re-emitting
  the shared lines. No change to diff output for non-overlapping hunks.

### Changed
- **Exit codes refined: parse errors → 2, unsupported language → 3** — Previously all
  `skim` errors that prevented transformation exited 1. The CLI now maps known failure
  classes to distinct codes: exit 2 for grammar/syntax parse failures
  (`SkimError::ParseError`), exit 3 for unrecognised language when a `--filename`
  hint carries an extension skim does not recognise (`SkimError::UnsupportedLanguage`).
  Exit 1 is preserved for all other errors (I/O, config, etc.). Shebang-only or
  extension-based detection failures degrade to lossless passthrough (exit 0) rather
  than exiting 3; exit 3 fires only when a `--filename` hint carries an extension skim
  does not recognise. Scripts that tested for `exit != 0` are unaffected; scripts that branched on
  the exact exit code may need updating.
- **Session-id attribution priority inverted: sidecar > env > flag** (#350) — The hook no longer
  injects `--session-id` into rewritten commands; flag injection caused hard failures
  (`"unexpected argument --session-id"`) on older binaries. Attribution now resolves in order:
  sidecar (written out-of-band by the hook; found via ancestry walk) → `SKIM_SESSION_ID` env var
  (wrapper-surface attribution; export alongside `PATH`) → `--session-id=VALUE` flag
  (forward-compat fallback; honoured so old hooks that still inject the flag are not lost).
- **Net-savings guard token-decision cap raised 64 KiB → 256 KiB; new 4 KiB longest-run guard
  for degenerate inputs** (#317 / #350) — The cap controlling when `savings_decision` falls
  back from exact token counts to fast byte comparison is raised from 64 KiB to 256 KiB,
  improving token-accurate decisions for moderately large outputs.  A complementary
  longest-run guard is added: when either string contains a non-whitespace run exceeding
  4 KiB (and both strings are below the size cap), the function falls back to byte comparison
  to avoid O(n²) BPE merge cost on minified JS / base64 / binary-as-text single-line inputs.
  Real line-oriented shell output never triggers the run guard; the "never expand" safety
  invariant is unchanged on all paths.
- **Analytics stores true (gross) compressed-token counts on expansion rows** (#317 / #350) —
  Previously `compressed_tokens` was clamped to `raw_tokens` when the output expanded.  It is
  now stored as the true value.  The `tokens_saved` aggregate (in `query_summary`, `query_daily`,
  and all other aggregate queries) is floored per-row to 0 via `CASE WHEN`, consistent with
  existing `query_by_command` / `query_by_language` / `query_by_mode` / `query_by_session`
  behavior.  Row-level `raw_tokens` / `compressed_tokens` now carry true gross counts, allowing
  accurate expansion-rate analysis.  **Note:** rows written before this change remain clamped
  (mixed historical data); this is acceptable for cumulative analytics — no migration is needed.
- **`--show-stats` token counts reused for analytics recording** (#317 / #350) — When
  `--show-stats` is active, the token counts already computed for the stats display are reused
  to record the analytics row via `try_record_command_with_counts`, avoiding redundant
  background re-tokenization.  The common path (no `--show-stats`) is unchanged.
- **`serde_json` `preserve_order` feature enabled workspace-wide — key ordering changes** — (#302)
  Enabling `preserve_order` switches `serde_json::Map` from `BTreeMap` (alphabetical) to
  `IndexMap` (declaration/insertion order) for every crate in the workspace. Visible effects:
  - `skim stats --json` and `skim init`'s settings.json rewrite now emit keys in
    logical/insertion order instead of alphabetical order.
  - `skim aws`, `skim gh api`, and `skim curl` JSON-compression output changes key ordering
    from alphabetical to source order in truncated responses (first-N-key truncation paths).
  - `skim aws` primary-data-key selection is now explicitly alphabetical (restored by sorting
    candidate keys) so the summarised dataset is stable regardless of AWS response field order.
  JSON-spec-compatible; no test pins key order. Downstream `| jq` pipelines that relied on
  alphabetical key ordering may need to add an explicit `| keys_unsorted` or `| to_entries`
  sort step.
- **Removed internal command-execution timeout caps (ADR-008)** — `CommandRunner` no longer
  imposes a wall-clock cap on wrapped commands. Previous versions killed `cargo test`,
  `npm build`, and other long-but-finite commands after 300 s (default) or 600 s (builds).
  Skim is a transparent command wrapper; a transparent wrapper must not change whether or
  when a command completes. Bind child-process lifetime externally when needed: CI step
  timeout, the shell `timeout(1)` utility, the agent tool timeout, or `Ctrl-C`. The 64 MiB
  output memory cap (`MAX_OUTPUT_BYTES`) is unchanged — only the TIME bound is removed.
  **Accepted side-effect**: long finite commands now produce no output until they exit
  (skim buffers to compress); `SKIM_PASSTHROUGH=1` is the human escape hatch.
- **`skim vitest` now runs in watch mode by default (ADR-008 Part C)** — bare `skim vitest`
  and `cat output | skim vitest` are detected as indefinite and passed through live (no
  compression). To compress a one-shot run, use `skim vitest run` (or set
  `SKIM_PASSTHROUGH=1` to forward piped content).

### Fixed
- **Kill-on-drop guard for spawned children (ADR-008)** — `CommandRunner` now wraps every
  spawned process in a `ChildGuard` RAII struct. On any early-return path (size-cap error,
  pipe-capture failure, reader-thread panic) the guard calls `kill()` + `wait()` on the
  still-running child, preventing orphan processes. On the normal path the child has already
  exited before drop fires, so `kill()` is a harmless no-op. This also fixes the pre-existing
  orphan on the 64 MiB size-cap path.

### Added
- **Daemon / streaming command passthrough (ADR-008 Part C)** — Indefinitely-running
  commands (`vite dev`, `npm run dev`, `jest --watch`, `tail -f`, `kubectl logs -f`, etc.)
  are now detected before skim tries to capture their output. They are passed through with
  fully inherited stdio: live output streams to the terminal, stdin is forwarded (interactive
  dev servers work), and `Ctrl-C` terminates the child normally. Detection is heuristic and
  conservative — a missed daemon degrades to the old buffered path (64 MiB cap still applies);
  `SKIM_PASSTHROUGH=1` is an explicit escape hatch.
  **Accepted limitation**: stdin-reading interactive commands on the buffered (non-daemon)
  path could block on stdin; this is pre-existing and out of scope.

### Added
- **Wave 3e: AST Pattern Library & Structural Index v2** — `rskim-search` AST index format bumped to v2 (breaking; re-index required). Adds per-file structural metrics (max depth, max block statements, max params, branch count) and synthetic n-gram markers (EMPTY_BODY, DEEP_NODE, LARGE_BODY, MANY_PARAMS) emitted via a single-pass extraction. Pattern library catalog with 29 named patterns (ErrorHandling, Performance, Concurrency, Quality, Structure) GOLD-verified against real parse output; each pattern is either exact (reliable subset of every occurrence) or approximate (description says "approximation" or "structural"). (#196)

### Migration Note
- **AST index format v2 (breaking change)** — Files written by Wave 3d (`format_version=1`) are rejected with "please rebuild". Run `skim search index --rebuild` (or `--force`) to regenerate. The v2 format adds 10 bytes per file entry for structural metrics and stores `avg_max_depth:f32` in the header. No data loss: v2 is a strict superset of v1.

### Added
- **Universal shell interception via PATH wrappers** — `skim init --wrappers` creates symlinks in `~/.skim/bin/` for all supported tools. The skim binary detects `argv[0]` and dispatches through the existing handlers. Recursion is prevented by stripping `~/.skim/bin` from PATH as the very first action in `main()`. `--no-wrappers` skips wrapper installation unconditionally; in TTY environments without either flag, the user is prompted interactively. Non-TTY environments default to skipping. (#258)
- **Hook scripts include PATH prepend for wrapper activation** — Generated hook scripts now prepend `~/.skim/bin` to PATH so that sub-agents in restricted PATH environments still resolve wrapper symlinks. The prepend is guarded by a `[ -d "$HOME/.skim/bin" ]` check, so hooks installed before `skim init --wrappers` was run are unaffected. The skim binary's startup PATH strip prevents infinite recursion. (#258)

### Changed
- **`skim init` prompts interactively for wrapper installation on TTY** — When neither `--wrappers` nor `--no-wrappers` is supplied and stdin is a TTY, `skim init` now asks whether to install PATH wrappers. Non-TTY environments (CI, scripted installs) are unaffected and default to skipping wrappers. Use `--no-wrappers` as an escape hatch in scripted TTY contexts. (#258)

### Added
- **Temporal search flags** — Composable sort and filter flags for `skim search`: `--hot` (sort by hotspot score), `--cold` (invert hotspot sort), `--risky` (sort by fix-commit risk score), and `--blast-radius FILE` (pre-filter results to co-change peers of FILE before ranking). Flags compose freely; `--blast-radius` narrows the candidate set, then sort flags rank within it. 4 new CLI flags, 6 new public methods on `SearchQuery`/`SearchResults`, schema v2 migration (performance indexes for top-N and per-file lookup queries). (#189)
- **`skim search index` subcommand** — Build or update the n-gram search index for the current project. Walk/classify/build pipeline with parallel tree-sitter classification (rayon), JSONL manifest sidecar for incremental builds (SHA-256 cache hits skip re-classification), atomic write ordering, minified file detection, and 50K file cap. `--force` flag for full rebuild, `--root` for explicit project root, `--max-files` override. (#182)
- **`skim dig` / `skim nslookup` subcommands** — DNS query output compression via two independent parsers: `dig` uses section-based parsing (QUESTION/ANSWER sections), `nslookup` uses key-value line parsing. Both support three-tier degradation, `--json` structured output, error state compression, and macOS + Linux format variants. `nslookup` includes no-args guard. 2 new rewrite rules (total: 148) (#168)
- **`skim make` / `skim gmake` subcommands** — GNU Make build output compression via three-tier parser: Tier 1 (GCC/Clang diagnostics regex + make failure lines), Tier 2 (noise-stripped invocation/directory-change lines), Tier 3 (passthrough). Includes `gmake` rewrite rule for hook integration. 17 unit tests, 2 E2E tests (#167)

### Fixed
- **`skim env` no longer leaks short credentials** — Credential redaction was previously gated
  behind the ADR-001 net-savings guard: a redacted view that was not shorter than raw lost to
  raw passthrough, emitting secrets verbatim. Measured leaks included `GITHUB_TOKEN=ab`,
  `GITHUB_TOKEN=abcd1234`, and `NPM_TOKEN=xy`. Redaction is a security control and is no longer
  subject to byte arithmetic; the redacted view is always served.
- **Lossless degrade at `MAX_INPUT_LINES` cap for system-utility wrappers** — `wc`, `df`,
  `du`, `find`, `ps`, and `env` previously used `break` / `.take(..)` at `MAX_INPUT_LINES`,
  silently truncating output with an elision marker that understated the true loss (totals were
  computed after the break, omitting dropped records). These wrappers now return `None` at the
  cap for a lossless passthrough degrade, consistent with the documented degrade policy;
  `env` returns `None` explicitly.

### Changed
- **ADR-012: escape sequences in wrapped-tool CONTENT are not filtered** — Skim does not strip
  terminal escape sequences originating in content processed by wrappers (e.g. `skim diff`
  patch-content lines), matching what the raw tool emits and the #317 byte-faithfulness MUST.
  A wrapped tool's own colorization is still neutralized at the child-invocation boundary via
  `--no-color`.

### Fixed (#370 backfill)
- **`skim grep`/`skim rg` emitted a double-header with a mis-pluralised file count (#370)** —
  The grep/rg handler prepended a `GREP: N matches in M files` summary line AND a canonical
  `tool N` header, producing two consecutive header lines. The file count also pluralised
  incorrectly ("1 files"). Fixed by removing the duplicate prepend and correcting pluralisation.
- **Rewrite engine no longer rewrites commands that redirect stdout to a file (#370)** —
  A command such as `gh api repos/o/r > out.json` was being rewritten to
  `skim gh api repos/o/r > out.json`, causing skim's compressed summary to land in the file
  instead of the raw tool bytes. The rewrite engine now detects `> file`, `>> file`, and
  `N> file` redirections and bails (leaves the command unchanged). Both the PreToolUse hook
  and the `skim rewrite` CLI apply this check. The wrapper surface was unaffected — it
  uses `stdout_should_serve_raw()`: compress iff fd 1 is a terminal (`isatty`) or a FIFO.

### Fixed
- **Net-savings guard baseline always measured; 256-byte floor removed** — The
  fidelity gate that decides whether to serve compressed or raw output previously skipped the
  baseline measurement on some paths, and a 256-byte floor allowed expansions to pass as
  improvements. Both defects are fixed: raw bytes are always measured before the
  compression/passthrough decision, and a tie now routes to Passthrough.
- **Standalone `diff` routes to raw passthrough; dead `-u` injection removed** —
  `diff` has no text-compression benefit (PF-011), so the dispatch now routes it directly
  to `run_raw_passthrough`. The `prepare_args` function no longer injects `-u` when the
  caller has not requested it, eliminating a silent argument mutation. Conflicting-flag
  detection prevents skim from injecting flags that would override user-supplied format flags.
- **`SKIM_PASSTHROUGH=1` convergence gate restored at dispatch** — The gate that
  bypasses all compression when `SKIM_PASSTHROUGH=1` is set was missing from the primary
  `cmd::dispatch::dispatch()` entry point, requiring each handler to re-check the variable
  independently (and many did not). The gate is now the first check in `dispatch()`, before
  any family match arm. `env` is explicitly excluded at the gate (PF-012 credential
  redaction) and retains its `never_passthrough: true` handler-level guard as a second layer.
- **Lossy-view transparency marker added to all truncation paths** — Handlers that
  elide entries (line caps, file-count caps, field drops) now emit an `output::elision_marker`
  carrying exact counts (`N of M shown`) and a `SKIM_PASSTHROUGH=1` hint. The hint is also
  threaded through `rskim-core` truncation markers, so core-level elision is observable
  without `SKIM_DEBUG=1` (per ADR-011). Raw-fallback banners remain debug-gated.
- **Wrapper and rewrite surfaces now share a single skip-flag registry** — The rewrite
  engine's per-tool skip-flag table (`rules.rs`) was previously unreachable from the wrapper
  surface: wrappers dispatched directly to handlers which had no flag-skip step. A new
  `skip_flags_for_tool()` function in `registry.rs` is consulted by `dispatch_for_wrapper()`
  before entering any handler. Tools where specific flags suppress compression (`rg --json`,
  `tree --json`, `grep --help`) now pass through on both surfaces.
- **Unknown wrapper subcommands exec the real tool instead of returning an error** —
  The wrapper-surface catch-all previously called `bail!` for any subcommand not in the
  explicit dispatch table, so `git branch -a` via a PATH wrapper would fail. The catch-all
  now calls `run_raw_passthrough`, which exec-replaces the process with the real binary.
- **`dispatch_for_wrapper()` passes through `--help`/`-h`/`--version`/`-V` to the native
  tool** — Help and version flags are now detected in `dispatch_for_wrapper()` before
  entering `dispatch()`. When detected, the native binary is exec-replaced without any
  skim processing. Previously these flags fell into skim's own handler, printing skim
  output instead of the tool's.
- **Diff render replaced with single-pass positional walk; verifier added** —
  The previous two-pass diff renderer could duplicate hunks when AST node ranges overlapped.
  The replacement uses a monotonically-advancing `EmittedCursor` so each byte is emitted
  exactly once. A post-render verifier (gated behind `cfg(test)`) checks for duplicate output
  lines, backward cursor jumps, and lines added-as-context on every test run. The cursor/
  marker-aware structure and full-mode diff render is bounded by the ADR-001 net-savings guard:
  if the enriched render exceeds the raw diff size, raw is emitted instead.
- **Pseudo and minimal mode literal preservation** — Five defects fixed:
  (C2a) string-literal content was stripped by the type-annotation stripper for some
  languages; (C2b) numeric literals inside struct initialisers were replaced with a
  placeholder; (C2c) minimal mode incorrectly stripped non-doc inline comments inside
  function bodies; (C2d) the pseudo pass for TypeScript parameter annotations incorrectly
  walked into return-type position; (C2e) the minimal strip incorrectly removed module-level
  comments in Python/Ruby/SQL/Bash files.
- **Pseudo mode TypeScript/Rust parameter type annotations preserved** — Pseudo mode
  was stripping TypeScript and Rust parameter type annotations as if they were Python
  annotations. TypeScript and Rust parameter types are API surface per ADR-008; only Python
  parameter types (`: int`, `: str`) are removed. Return types are preserved in all languages.
- **`gh` JSON-field extractor no longer drops `conclusion` field** — The structured
  `gh` response handler omitted `conclusion` from its extraction set, so `gh run list --json`
  responses silently dropped the conclusion status column.
- **Truncation off-by-one corrected in list-elision paths** — Several handlers used
  `items[..cap]` (exclusive upper bound) when they intended `items[..=cap]` (inclusive),
  emitting one fewer item than the cap. The elision marker counts are now consistent with
  the actual number of emitted items.
- **stdout-destination parity across both interception surfaces** — Previously the
  wrapper surface used a `is_passthrough_mode()` flag with no terminal-detection refinement,
  serving compressed output even when fd 1 was a regular file. The wrapper surface now calls
  `isatty(1)` (via `stdout_should_serve_raw()`) and serves compressed output only when fd 1
  is a terminal or named pipe (FIFO). For the pipe→file case (a shell has already redirected
  fd 1 before exec-ing the wrapper), a force-raw sidecar file keyed by
  `{ppid}.{tool}.raw` (wildcard fallback: `{ppid}.raw` when command-head extraction fails)
  is written by the rewrite-engine hook and read by the wrapper — both surfaces are
  fstat-equivalent for the common case; the sidecar bridges the gap for hook-mediated
  redirections. Accepted limitations: (1) a bare wrapper invocation with no PreToolUse hook
  active uses fstat-only behaviour (sidecar is absent); (2) two same-tool commands under one
  agent share a sidecar key, so a concurrent `git status` can clear a live `git log | tee f`
  marker — measured at 304 bytes written instead of 6803 (silent byte loss, #514); (3) PID
  reuse inside the 300 s reap window fails toward lossless compression, not byte loss.

### Added
- **Cross-surface conformance harness** — 22 integration tests that drive both the
  rewrite surface (`skim rewrite '<cmd>'` then execute the emitted command) and the argv0
  wrapper surface (skim binary invoked with `arg0("<tool>")`) for the same tool × arg-set
  matrix. Coverage: 9 Class-A families that previously `bail!`-ed on the wrapper surface
  (`git rev-parse`, `git branch`, `cargo run`, `cargo --version`, `go build`, `go install`,
  `npm publish`, `pip freeze`, `pnpm add`); skip-flag suppression (`grep --help`,
  `rg --json`, `tree --json`); `env FOO=1 printenv FOO` exclusion on both surfaces;
  `diff` across three flag forms; `SKIM_PASSTHROUGH=1` convergence on both surfaces.
  Surface divergences are pinned with explicit `diverge_note` strings so regressions are
  detected immediately. Each test binary sandboxes `SKIM_CACHE_DIR` in a fresh TempDir
  to prevent force-raw sidecar cross-contamination.

### Added
- **`--passthrough` CLI flag** — `skim --passthrough <tool> [args]` is a synonym for
  setting `SKIM_PASSTHROUGH=1`. Both cause skim to exec the real tool directly, stripping
  skim-only flags (`--mode`, `--show-stats`, `--json`) from the forwarded argv so the tool
  never sees flags it does not understand.
- **`git diff` and `git show --json` carry patch bodies (#510)** — The structured JSON
  envelope now includes a `patch` field per changed file containing the raw unified diff
  hunk text. Binary files, pure renames, and mode-only changes produce `"patch": null` with
  completeness set accordingly. `git diff --dirstat`, `--raw`, and `--word-diff` now also
  produce a proper envelope instead of writing plain text when `--json` is requested.
- **Literal- and fence-aware cut placement (#511)** — `--max-lines`, `--last-lines`, and
  the `--tokens` cascade now pull the cut point back when it would land inside a multi-line
  string literal or a Markdown fenced code block. If pulling back would leave zero content
  lines (the literal opens on line 1 of the retained window), the compact marker carries a
  disclosure clause ("cut inside a string literal" / "cut inside a code fence"). Applies to
  all 15 tree-sitter languages plus Markdown. The pull-back is a bounded fixpoint so close-
  and-reopen shapes converge correctly.

### Changed
- **`--max-lines N` now means N lines total including the truncation marker (ADR-016)** —
  The marker previously occupied line N+1. It now takes one of the N slots; content fills
  the remaining N−1. Carve-out: when N=1, one content line plus the marker is served
  (2 lines) so the only slot is not wasted on the marker alone. The `head -N` rewrite uses
  this bound.
- **`--last-lines N` applies the same N-total semantics with the same N=1 carve-out** —
  The leading "N lines above" marker occupies one slot; the tail window fills at most N−1
  lines. The `tail -N` rewrite uses this bound.
- **Elision marker is now single-sourced with a language-appropriate comment prefix** —
  All truncation paths call a single `elision_marker_line()` helper rather than building
  the marker independently. Every path that crosses a language boundary — including the
  post-guardrail path and the serde (YAML/JSON/TOML) path — now emits the language-correct
  prefix. Markdown files render the hint inside `<!-- … -->` instead of `# … `.
- **`gh pr list --json` and `gh issue list --json` now include author and labels** —
  Every entry gains a trailing ` @<login>` field and a ` [label, label]` bracket when
  labels are present. Items with no labels omit the bracket. The existing `conclusion`
  field is unaffected.
- **`gh run watch --json` now fails loudly instead of ignoring the flag** — The flag
  was previously parsed but never acted on; the command returned plain streaming text.
  There is no well-defined JSON envelope for a live TUI stream, so the flag is now
  rejected with an explicit error.

### Fixed
- **`skim log` now exits 141 on a closed downstream pipe** — `parser.finalize()` was
  discarding its write result and then returning the child's exit code. A pipe closure
  during finalize reported exit 0; it now reports 141 consistent with every other
  write-failure path. The incomplete run also suppresses the analytics row.
- **`--max-lines 1` and `--last-lines 1` no longer produce zero content lines** — The
  N=1 carve-out (ADR-016) ensures the single slot is used for a content line plus a
  marker, not consumed entirely by the marker. Before this fix, N=1 returned only the
  elision marker with no code at all.
- **`--tokens` cascade no longer serves empty stdout when every mode escalates** — The
  cascade previously returned an empty string when it exhausted all modes without finding
  one that fit the budget. It now always returns at least the compact elision marker so
  the sink sees some output and the token loss is disclosed.
- **`--debug` flag no longer stripped from tools that own it** — `skim --debug <tool>`
  was forwarding `--debug` to tools such as `cargo` that interpret it themselves, causing
  spurious "unexpected argument" errors. Skim-only flags are now identified by a registry
  and stripped only when the real tool does not accept them.
- **Wrapper stdout-destination gate uses a real interactivity predicate** — The initial
  stdout-destination fix gated on `isatty(1)` for the wrapper surface; a follow-up replaced
  the incomplete `is_passthrough_mode` flag with a proper per-surface predicate so both
  surfaces use the same interactivity criterion without diverging on edge cases.

## [2.10.0] - 2026-05-13

Container, cloud, database compression; search crate foundation; heatmap insights. 3,558 tests passing (up from 3,310 in v2.9.0).

### Added
- **`rskim-search` crate (Wave 0)** — New workspace crate providing the search foundation: `SearchLayer`, `LayerBuilder`, and `FieldClassifier` traits, `SearchQuery`/`SearchResult`/`IndexStats` types, AST-aware `SearchField` classification (8 field variants), and typed `SearchError` hierarchy. Pure library with no I/O — CLI integration in future waves (#213)
- **`skim heatmap --insights` flag** — threshold-filtered one-liner findings for focused risk analysis. Reports only CRITICAL/WARNING severity metrics (fix-risk, bus-factor, churn, coupling) in text and JSON formats, skipping healthy files (#215)
- **`skim psql` subcommand** — PostgreSQL query output compression via three-tier degradation: Tier 1 (tabular `----+----` format), Tier 2 (regex row-count extraction), Tier 3 (passthrough). Supports `--json` for structured `DbResult` output (#117)
- **`skim mysql` subcommand** — MySQL query output compression: Tier 1 (TSV batch output), Tier 2 (bordered `+---+` table format), Tier 3 (passthrough). Handles empty-set detection and multi-result sets. Supports `--json` (#117)
- **`skim sqlite3` subcommand** — SQLite query output compression: Tier 1 (pipe-separated with `-header -separator |` injection), Tier 3 (passthrough for schema dumps and meta-commands). Supports `--json` (#117)
- **`DbResult` canonical type** — Structured database query result with column/row data, row count, truncation flag, and pre-rendered aligned table output. Part of the canonical output type system (#117)
- **`skim docker` subcommand** — Docker output compression for `ps`, `images`, `inspect`, `build`, `logs`, `compose` via three-tier degradation (#117)
- **`skim kubectl` subcommand** — Kubernetes output compression for `get`, `describe`, `logs`. Injects `-o json` for `get` (skipped for watch/existing format flags) (#117)
- **`skim terraform` subcommand** — Terraform output compression for `plan` and `apply`: Tier 1 (NDJSON from `-json`), Tier 2 (regex on human-readable text). Safety invariant: never injects `-json` for plan/apply to preserve interactive approval prompts (#117)
- **15 new rewrite rules** — Docker (ps, images, build, inspect, logs, compose ps, compose logs), kubectl (get, describe, logs), terraform (plan, apply), psql (-c), mysql (-e), sqlite3. Total: 122 rules across 8 categories (#117)

### Fixed
- **DB family ANSI strip bypass** — `strip_ansi_escapes` was stripping ASCII tab characters (0x09) from stdin content, causing MySQL TSV parsers to receive tab-free data and fall through to passthrough. DB family commands now bypass ANSI stripping to preserve tab separators (#117)
- **Heatmap `set_var`/`remove_var` unsafe blocks** — Rust 2024 edition requires explicit `unsafe {}` blocks for `std::env::set_var` and `std::env::remove_var` in test code
- **Test isolation for `SKIM_PASSTHROUGH`** — Hook and parser E2E tests now clear `SKIM_PASSTHROUGH` from inherited environment, preventing false failures when tests run inside a skim hook session

### Testing
- 3,558 tests passing (up from 3,310 in v2.9.0)
- 14 new E2E parser tests: psql (tier 1, empty, tier 2, tier 3, JSON), mysql (tier 1 TSV, tier 2 bordered, tier 3, empty set, JSON), sqlite3 (tier 1, empty, tier 3 schema, JSON)
- 19 new E2E rewrite tests: docker (5 positive, 1 skip), kubectl (3 positive, 2 skip), terraform (2 positive, 1 skip), DB tools (3 positive, 1 skip)
- 22 new `rskim-search` unit tests: type roundtrips, trait contracts, field classifier, serde agreement (#213)

## [2.9.0] - 2026-05-08

Heatmap analysis, system utility parsers, curl hardening. 3,310 tests passing (up from 3,103 in v2.8.0).

### Added
- **`skim heatmap` subcommand** — Git history risk and coupling analysis. Mines git log to produce 6 metrics: file churn, co-change coupling (blast radius), stability scores, author concentration (bus factor), fix-after-touch risk, and module encapsulation health. Supports adaptive dual windowing (max of 90 days / 200 commits), auto-exclusion of lock files and build artifacts, JSON and text output, and path scoping. 87 new tests (#163)
- **Heatmap file targeting** — positional file args, `--diff` flag for changed-files-only analysis, display filter for focusing output on specific paths (#171)
- **System utility parsers** — `df`, `du`, `env`, `printenv`, `ps`, `wc`, `diff`, `rg`, `tree` output compression via flat dispatch subcommands (#166)

### Changed
- **Curl parser hardened** — error status detection, redirect chain compression, HTML body truncation, verbose header filtering, write-out format support (#169)

### Fixed
- **CI release workflow** — fail hard on real publish errors, skip gracefully on already-published versions (#165)

### Testing
- 3,310 tests passing (up from 3,103 in v2.8.0)

## [2.8.0] - 2026-05-07

Flat dispatch, Crush agent, multi-file args. 3,103 tests passing (up from 3,002 in v2.7.0).

### Breaking Changes

- **Flat dispatch CLI syntax** — Tool names are now top-level subcommands instead of being grouped under family prefixes (#158). The old `skim <family> <tool>` syntax is removed. Hooks auto-adapt — no user action needed for rewrite rules.

  **Migration Guide:**

  | v2.7.x | v2.8.0 |
  |---|---|
  | `skim test cargo` | `skim cargo test` |
  | `skim test vitest` | `skim vitest` |
  | `skim test pytest` | `skim pytest` |
  | `skim test jest` | `skim jest` |
  | `skim test go` | `skim go test` |
  | `skim build cargo` | `skim cargo build` |
  | `skim build clippy` | `skim cargo clippy` |
  | `skim build tsc` | `skim tsc` |
  | `skim lint eslint` | `skim eslint` |
  | `skim lint ruff` | `skim ruff` |
  | `skim lint biome` | `skim biome` |
  | `skim pkg npm audit` | `skim npm audit` |
  | `skim pkg pip install` | `skim pip install` |
  | `skim file find .` | `skim find .` |
  | `skim file ls` | `skim ls` |
  | `skim file grep pattern` | `skim grep pattern` |
  | `skim infra gh pr view` | `skim gh pr view` |
  | `skim infra curl` | `skim curl` |
  | `skim infra aws` | `skim aws` |

- **OpenCode agent removed** — `skim init --agent opencode` is no longer supported. Use `skim init --agent crush` instead (#160).

### Added
- **Multiple file args** — CLI now accepts multiple file arguments and absolute glob paths (`skim src/main.rs src/lib.rs`, `skim /absolute/**/*.ts`) (#161)
- **Session ID sidecar** — fallback attribution for analytics when session ID is not available from the agent hook (#159)
- **Crush agent support** — `skim init --agent crush` installs hooks for the Crush AI agent; `HookProtocol` extended with config lifecycle methods (#160)

### Changed
- **Init guidance refactored** — prescriptive decision table replaced with principle-based agent guidance for clearer, more maintainable hook installation output (b79f6e3)
- **Dispatch architecture rewritten** — family-grouped subcommands (`test`, `build`, `lint`, `pkg`, `file`, `infra`) replaced with flat dispatch where tool names (`cargo`, `vitest`, `eslint`, `npm`, `find`, `gh`) are top-level subcommands (#158)

### Fixed
- **Clippy lint scoping** — `allow(unwrap/expect/panic)` attributes scoped to inline `#[cfg(test)]` modules in rskim-core, not the entire crate (#162)

### Removed
- **OpenCode agent** — removed from `HookProtocol` implementations; `skim init --agent opencode` no longer supported (#160)

### Testing
- 3,103 tests passing (up from 3,002 in v2.7.0)

## [2.7.0] - 2026-05-01

Line numbers, session tracking, output sanitization. 3,002 tests passing (up from 2,883 in v2.6.0).

### Added
- `-n`/`--line-numbers` flag — prefix output lines with source line numbers across all transformation modes (#155)
- Session tracking pipeline — `session_id` extraction from agent hooks (Claude, Cursor, Copilot, Gemini), injection into rewritten commands, per-session stats on analytics dashboard (#150)
- Schema v3 migration — nullable `session_id` column with index in analytics database
- Advanced $5/MTok pricing tier between Standard ($3) and Premium ($15)
- `RecordingContext<'a>` struct — eliminates parameter threading in analytics pipeline
- `is_safe_session_id()` — centralized session ID validation (128-char max, rejects metacharacters)

### Changed
- Output sanitization across all parsers: dropped command-type prefixes (BUILD/LINT/PKG/TEST/INFRA/LOG/FILE), lowercase status labels (pass/fail/skip), reduced indentation, collapsed body stubs (`{...}` from `{ /* ... */ }`), simplified multi-file separators and diff headers
- Git operation prefixes simplified: `[status]`/`[log]`/`[fetch]` → `status`/`log`/`fetch`
- `serde(skip_serializing)` added to all rendered fields in canonical types
- Init guidance uses `--line-numbers` instead of `-n` for clarity

### Testing
- 3,002 tests passing (up from 2,883 in v2.6.0)

## [2.6.0] - 2026-04-27

Terminal UX overhaul, non-interactive init, plugin ecosystem removal. 2,883 tests passing (up from 2,800 in v2.5.1).

### Added
- `--no-truncate` flag for `discover` and `learn` subcommands — disables terminal-width-aware table truncation (#154)
- Terminal UX primitives (`cmd/ux.rs`): `with_spinner` closure helper, `print_indented_table`, comfy-table formatting, colored output across `discover`, `learn`, `agents`, `init` (#153)
- Responsive table truncation — auto-detect terminal width, truncate wide columns to fit viewport, graceful fallback for non-TTY (#154)

### Changed
- `skim init` install is always non-interactive — removed scope/marketplace prompts and confirmation; `--yes` still accepted for backward compatibility (#151)
- Hook scripts use bare `exec skim rewrite --hook` (PATH-resolved) instead of hardcoded absolute binary paths — eliminates "unknown git subcommand" failures after npm upgrades (#151)
- Format-aware idempotency — old-format hooks with absolute paths are detected and force-regenerated even when version matches (#151)
- Stats dashboard shows savings percentage only once (on bar line), not redundantly next to token count (#153)

### Fixed
- Hook script absolute path failures after upgrading skim via npm (#151)

### Removed
- Plugin ecosystem — `.claude-plugin/` directory, `plugins/skimmer/` directory, `.github/workflows/sync-skimmer-plugin.yml` CI workflow, marketplace registration from init state (#153)
- `validate_shell_safe_path()`, `SHELL_UNSAFE_CHARS`, and 12 associated tests — attack surface no longer exists with bare command approach (#151)
- `prompt_choice()` helper (dead code after non-interactive install change) (#151)

### Testing
- 2,883 tests passing (up from 2,800 in v2.5.1)

## [2.5.1] - 2026-04-20

Hook safety and command coverage gaps — SKIM_PASSTHROUGH bypass, npx fallback, tiered test compression, 5 new parsers, streaming primitive. 2,800 tests passing (up from 2,629 in v2.5.0).

### Added
- **`skim git commit`** — new parser compressing `git commit` output: extracts commit hash, subject, and changed-files summary; terminates at verbose diff scissors line (`---...>8---`, AD-GC-1); skips hook noise (pre-commit, black, ruff, eslint output)
- **`skim git push`** — new parser compressing `git push` output: full porcelain mode (auto-injected `--porcelain`, AD-GP-2); per-ref status (`* new`, `= up to date`, `+ forced`, `! rejected`); credential URL scrubbing via `scrub_credential_url` (AD-GP-1)
- **`skim infra gh api`** — new parser compressing `gh api` / `gh api graphql` output: GraphQL `.data` unwrap + `.errors` prepend, base64 `content` field replacement, binary passthrough, depth-limited JSON compaction (AD-API-1)
- **`skim infra gh run watch`** — new streaming parser for `gh run watch`: emits job status transitions (queued → in-progress → completed/failed), suppresses progress noise, emits `Run complete: N/M succeeded` summary (AD-GRW-1)
- **`skim infra gh release view`** — new parser compressing `gh release view --json` output: extracts tag, name, dates, assets list (capped at 20), body truncation outside code fences (AD-RV-1)
- **Rewrite rules for new commands** — 7 new rules (93→100): 5 specific (`git commit`, `git push`, `gh run watch`, `gh release view`, `gh api`) + 2 catch-all (`ls`, `grep`) (AD-RW-2)
- **Catch-all ls/grep rewrite rules** (B.1/B.2) — any `ls` or `grep` invocation without a more-specific match is now rewritten; `--help`/`--version` pass through; pipe sources excluded from rewriting
- **Redirect stripping** (`strip_segment_redirects`) — per-segment redirect stripping in compound commands; redirects are restored at emission time (appended to end), preserving shell semantics
- **Streaming primitive** (`streaming.rs`) — `StreamingParser` trait, `run_streamed_spawned`, `DropGuard` for fire-and-forget analytics on streaming commands
- **Shared git helper** (`git/shared.rs`) — `scrub_credential_url` strips credential-embedded URLs (`https://<token>@github.com/...`) using lazy regex (AD-GP-1)
- **`SKIM_PASSTHROUGH` env var** — universal bypass for all compression (hook, vitest, go, pytest, generic); set to `1`/`true`/`yes` to disable skim rewriting for a single invocation
- **Cascading spawn fallback** — vitest/jest spawn attempts PATH → `./node_modules/.bin` → `npx --no-install`; prevents hook failures on projects where the binary is not globally installed
- **Tiered test compression** — on test failure, the last 50 lines of raw output are appended so agents see the full failure context without disabling compression
- **stderr hint on compressed test failures** — failed compressed test output includes a `SKIM_PASSTHROUGH=1` guidance hint on stderr for debugging
- **Troubleshooting section in `skim init` guidance output** — init instructions now include a troubleshooting block with `SKIM_PASSTHROUGH=1` usage
- **`emit_failure_context` shared helper** — DRY helper for appending raw failure context across vitest, go, pytest, and generic test handlers

### Fixed
- **`find` and `rg` pipe-source exclusion** — `find . | head` and `rg pattern | head` are no longer rewritten; `exclude_pipe_source: true` was missing from their rules despite having specific rule entries (regression vs. intended AD-RW-2 semantics). `is_catch_all` renamed to `exclude_pipe_source` to accurately describe the field's purpose.
- **`try_parse_porcelain` false-trigger** — porcelain parser now ignores informational lines starting with flag characters (`!`, `-`, `=`) that don't contain a ref path (`refs/` prefix) or src:dst notation (`:`). Prevents lines like `! [remote rejected] branch (pre-receive hook declined)` from being misparsed as ref-status entries. Root cause: `strip_ansi_escapes` strips tab bytes, so tab-based guard heuristics are unreliable.
- **Credential scrubbing on success and failure analytics paths** — `raw` (success) and `output.stdout` (failure) are now scrubbed line-by-line via `scrub_credential_url` before being passed to `finalize_git_output_owned` / `finalize_git_output_passthrough`. Previously, `analytics.db` could persist credential-bearing URLs from push/fetch output (PF-024).
- **`ssh://` credential scrubbing** — `CREDENTIAL_URL_RE` now matches `ssh://user@host/...` in addition to `https://` and `git://` (AD-GP-1). SSH-cloned repos with embedded credentials in push/fetch output are now scrubbed on the same code path.
- **`build_streaming_label` analytics label alignment** — `gh run watch` now produces analytics labels via the shared `build_streaming_label` helper, matching the `"skim {family} {program} {subcommand} {args}"` format used by non-streaming infra commands (PF-022). `gh api` uses the standard `ParsedCommandConfig` analytics path via `run_infra_tool` and does not need the streaming helper.
- **Node.js spawn fallback scoped to spawn failures only** — cascading PATH → `node_modules/.bin` → `npx` fallback only triggers on spawn errors (ENOENT/permission denied), not on non-zero test exit codes; stderr is routed correctly in passthrough mode

### Changed
- **`is_catch_all` renamed to `exclude_pipe_source`** — field semantics now describe the actual behavior (pipe-source suppression) rather than the matching strategy (AD-RW-2)
- **Rewrite engine deduplication** — `should_skip_by_flag` extracted as a named function (replacing two duplicated inline closures); `has_pipe_operator` and `reconstruct_pipe_parts` extracted to `compound.rs`; `splice_redirects_back` promoted to `pub(super)`. Dead index (`PIPE_EXCLUDED_SOURCES` slice) removed.

### Testing
- 2,800 tests passing (up from 2,629 in v2.5.0; +33 from hook safety (#149))
- Pipe-source exclusion tests for `find` and `rg` (standalone rewritten, piped suppressed, `||` chain not suppressed)
- Negative tests for compress-or-skip (`ls --help`, `grep --version` passthrough)
- Redirect stripping coverage for all 7 single-token forms + two-token `2> /dev/null`
- `scan_operator` regression test for `>&1&&` edge case
- Credential scrubbing error-path tests (stderr with `https://` and `ssh://` URLs)
- Porcelain parser false-trigger regression tests (informational `!`/`-` lines without tabs)
- Pipe/stdin E2E parsed-vs-raw compression comparison for `gh run watch` and `gh api`
- Hook safety E2E tests: `SKIM_PASSTHROUGH` bypass, spawn fallback (PATH/node_modules/.bin/npx), tiered failure context

## [2.5.0] - 2026-04-17

Formatter output compression — 8 new parsers for code formatter tools. 2,629 tests passing (up from 2,482 in v2.4.1).

### Added
- **`skim lint` formatter support** — 8 new parsers: ruff format, prettier --write, rustfmt, black, gofmt, biome, dprint, oxlint
- `LintResult.files_formatted` field to track formatted files separately from lint errors
- Path-aware regex patterns for files with spaces
- Rewrite rules for formatter commands (`ruff format`, `prettier --write`, `black`, `gofmt`, `biome check --write`, `dprint fmt`, `oxlint --fix`)

### Changed
- `skim lint` dispatcher unified — formatter and linter parsers use single dispatch path
- Tech debt consolidation: dispatch logic, canonical output helpers, file handler signatures unified across lint/file/infra/git modules

## [2.4.1] - 2026-04-15

### Changed
- **`skim stats` dashboard redesign** — weighted savings %, category grouping, column headers, by-command breakdown (top 15 commands by tokens saved), DRY render helpers, O(n) truncation
- **`skim stats --cost` deprecated** — cost estimates are now always shown; `--cost` flag prints a deprecation warning
- **`skim stats --verbose`** — new flag to show parse quality section
- **`skim stats --format json` schema updated** — `cost_estimate` is now always present (previously only included when `--cost` flag was passed). The `cost_estimate` object uses a `tier` key (e.g. `"Standard"`) instead of the former `model` key. Two new top-level fields are always present: `by_original_cmd` (array of top-15 commands by tokens saved, each with `original_cmd`, `invocations`, `tokens_saved`, `avg_savings_pct`, `avg_duration_ms`) and `summary.weighted_savings_pct` (tokens-weighted savings percentage, more accurate than `avg_savings_pct` for uneven workloads). Downstream consumers of `skim stats --format json` must update to use `tier` instead of `model` in `cost_estimate`.

### Fixed
- `skim git show` test now handles guardrail passthrough correctly when compressed output exceeds raw size
- Stats verbose test uses canonicalized fixture paths to work with `Language::from_path()` security check

## [2.4.0] - 2026-04-14

GitHub CLI compression, git subcommand completion, multi-agent handler fixes, quality improvements. 2,482 tests passing (up from 2,223 in v2.3.1).

### Added
- `skim infra gh pr view` now always renders `draft`, `mergeable`, and `ci` items so agents observe the full merge-readiness signal set even on clean PRs. A `[DRAFT]` prefix is added to the summary when the PR is a draft. CI aggregation: `FAILURE`/`CANCELLED`/`TIMED_OUT` → `failing`; `PENDING`/`QUEUED`/`IN_PROGRESS` → `pending`; else `passing`; null/empty → `none`. (AD-INFRA-9, commit 689e397, see `crates/rskim/src/cmd/infra/gh/pr_view.rs`)
- `prettier --check`, `rustfmt --check`, `cargo fmt --check`, and `cargo fmt -- --check` are now acknowledged as already-compact (AD-RW-11, compress-or-skip rule). `skim rewrite` echoes the original command instead of rewriting to `skim lint prettier/rustfmt`. This prevents the skim header from inflating output on clean or near-clean codebases.
- `parse_tier` field added to `GitResult` and propagated through all git handlers to the analytics DB (AD-GIT-12). Git invocations now appear with `"full"`, `"degraded"`, or `"passthrough"` tier labels, consistent with the file/lint/infra handler families.

### Fixed
- `skim git show <commit>` now preserves the full commit message body (multi-paragraph) and merge-parent hashes (`Merge: p1 p2` prefix in rendered output). Previously both were silently dropped. GPG/SSH signature blocks (`gpgsig`/`mergetag`) remain elided. (AD-GIT-8, commit 0f9c82b, see `ShowCommitResult::body` and `parents` fields in `crates/rskim/src/cmd/git/show.rs`)
- `skim git diff` now records a zero-compression analytics row when the diff is empty (previously uncounted). This unifies analytics recording across empty and non-empty invocations. ([#132](https://github.com/dean0x/skim/issues/132), [#135](https://github.com/dean0x/skim/pull/135))
- `skim git show <annotated-tag|blob|tree>` (non-commit passthrough) now records analytics (previously uncounted). This unifies analytics recording across all `git show` modes. ([#132](https://github.com/dean0x/skim/issues/132), [#135](https://github.com/dean0x/skim/pull/135))
- `skim git log`, `skim git status`, `skim git fetch`, `skim git diff` now record analytics on non-zero exit codes (previously, failed git invocations were silently dropped from the analytics DB). (AD-GIT-14, commit ea4e52f)
- `skim infra gh pr checks` and `skim infra gh run view` now include URLs for failing checks and run items so agents can navigate directly to the failure without a second command. (AD-INFRA-15, see `crates/rskim/src/cmd/infra/gh/pr_checks.rs` and `run_view.rs`)
- `skim pkg npm audit` and `skim pkg pnpm audit` now include advisory identifiers (`GHSA-xxxx-yyyy-zzzz` extracted from `via[i].url`, or `NPM-{source}` fallback for legacy numeric IDs) in rendered advisory details. Mirrors `skim pkg cargo audit` existing behaviour. (AD-PKG-18, commit 9041511)
- `skim test cargo` and `skim test vitest` now surface failing test names in their Tier-2 regex fallback paths (previously returned empty entries). Names are capped at 100 to match Tier-1 semantics. ANSI codes are stripped before regex matching. (commit cc662e6, see `crates/rskim/src/cmd/test/shared.rs::scrape_failures`)
- `skim test vitest` Tier-2 regex now tolerates leading whitespace on failing-test lines (e.g. `   × divides by zero`), matching real vitest output rather than only bare-`✕` hand-crafted fixtures. (AD-TEST-19, commit ea4e52f)
- `skim rewrite '<full command>'` with a single quoted-string argument now tokenizes the same way as stdin input (via `split_whitespace` inside `collect_input_tokens`). Previously the single-arg form produced a one-element vector that matched no rule and no ACK prefix, silently returning exit 1. (AD-RW-13, commit 48dded7)
- `skim log` pending_stack is now capped at 4 frames (sliding window); excess frames are elided incrementally rather than accumulating unboundedly. Output behavior is unchanged (last 3 frames shown + elision count in `LogResult.stack_frames_elided`), but memory is now bounded at O(1) regardless of input length. (DoS hardening, commit ec32165)
- `skim log` JSON log fields are now capped before processing: `level` at 32 chars, `message` at 16 KiB. Values that exceed the cap are truncated and suffixed with `[truncated]` so consumers can detect elision. Prevents resource exhaustion from adversarially large JSON log lines. (DoS hardening, commit ec32165)
- `skim log` deduplication allocations reduced: key construction no longer heap-allocates on the common (non-duplicate) path. (commit ec32165)
- `skim log` now tracks stack frames attached to the preceding log entry (up to 3 frames shown; elision count in `LogResult.stack_frames_elided`). Deduplication is level-aware (`level|message` key). (AD-LOG-10)
- `skim file ls` degradation marker now uses `"tree:"` prefix, matching the format contract for all `skim file` parsers. (commit e8fbf50)
- `skim infra curl` now surfaces up to 20 object keys (was 5) before truncating. The truncation notice displays the actual cap.
- `skim file tree` depth-capped output now reports the count of hidden deeper entries (`"(N deeper entries hidden)"`) instead of a generic cap notice.
- `skim lint golangci` severity now inferred from linter name and message text (was always `Warning`). (AD-LINT-16, see `crates/rskim/src/cmd/lint/golangci.rs::infer_severity_from_text`)
- `skim lint rustfmt` location messages now include the diff line number (`"formatting difference at line N"` vs. `"formatting difference detected"`). (AD-LINT-17, see `crates/rskim/src/cmd/lint/rustfmt.rs`)
- `skim git diff` warns on non-empty stderr at exit 0 (`[skim] git diff notice: ...`) so LF/CRLF replacement warnings are not silently discarded.
- PF-018 fully resolved: `finalize_git_output_passthrough` eliminates double-clone on passthrough paths across all git handlers. (commit 6f06e9d)
- PF-021 fully resolved: `run_passthrough` now uses `build_analytics_label` so format strings are not allocated when analytics are disabled. (commit 6f06e9d)

### Changed
- `git show` diff rendering (`render_show_diff`) now uses rayon parallel iteration for large multi-file diffs, consistent with other multi-file diff paths. (commit 6f06e9d)
- `parse_commit_header` refactored to borrow body slices from the input rather than cloning them, reducing allocations on the hot path. (commit 6f06e9d)
- `gh pr checks` parser extracted `ParsedCheck` struct and `non_empty_capture` helper, replacing positional tuple usage and eliminating silent field-swap risk. (commit d6ff12c)

### Testing
- **2,470 tests passing** (up from 2,223 in v2.3.1; +16 alignment E2E, +parse_tier unit tests, +stack-trace/dedup/npm-audit/gh-pr-view/scrape_failures/scrutinizer-regression unit tests, +Wave 1 regression tests for git show failure analytics and rewrite tokenization)
- New `cli_e2e_rewrite_alignment.rs` — 16 tests closing the rewrite→execute loop for all major command families
- Double ANSI strip eliminated in vitest Tier-2 test path (commit fd3ce4f)
- New regression tests: `git show` failure-path analytics, `skim rewrite` single-arg tokenization (commit fd3ce4f)

## [2.3.1] - 2026-04-09

Patch release: discover/rewrite alignment, rewritable gap closures, stats bar fix.

### Fixed
- `render_bar` zero-width ANSI color leak in stats dashboard
- Removed unjustified skip flags from rewrite rules (git status, git log, gh list)

### Added
- Jest / npx jest rewrite rules for test output compression
- `pub(crate) would_rewrite()` API for discover/rewrite alignment
- `--debug` flag for `skim discover` command

### Testing
- **2,223 tests passing** (consolidated from 2,306 in v2.3.0 via PR #130 alignment work)

## [2.3.0] - 2026-04-08

Minor release: Stats dashboard v3, debug-gated warnings, git fetch compression.

### Added
- `skim git fetch` subcommand — parses git fetch output (ref updates, new branches/tags, pruned refs, forced updates, submodule fetches)
- `--debug` flag and `SKIM_DEBUG` env var — gates `[skim:warning]`/`[skim:notice]` stderr markers (silent by default)
- `transform_with_quality()` public API in rskim-core — returns parse quality flag alongside content
- Enriched degradation markers across all 23 parsers (e.g., `"eslint: JSON parse failed, using regex"`)
- Stats dashboard v3 — green-only efficiency colors, daily trend subtitle, parse tier tracking

### Fixed
- Parse tier tracking through ProcessResult/cache/analytics chain
- Git diff rewrite rules: added `--shortstat`/`--numstat` to skip-flags
- `parse_fetch` submodule context bug (refs after submodule block incorrectly attributed)
- Debug module: atomic ordering upgraded to Release/Acquire, env var cached at startup
- Test pollution: `force_enable_debug()` now has `reset_debug_for_tests()` cleanup

### Testing
- **2,306 tests passing** (up from 2,226 in v2.2.0)

## [2.2.0] - 2026-04-06

Minor release: File, log, and infrastructure output compression (12 new tool parsers), learn command fix, rewrite/discover integration.

### Added — File Output Compression (`skim file`)
- New subcommand: `skim file <tool> [args...]`
- Supported tools: find, ls, tree, grep, rg
- grep/rg deduplication and match grouping
- Item limits and byte caps for large outputs

### Added — Log Output Compression (`skim log`)
- New subcommand: `skim log [args...]`
- JSON structured log deduplication with counts
- Regex-based plaintext log deduplication
- Debug/trace level filtering with `--debug-only` and `--keep-debug`
- Stack trace collapsing

### Added — Infrastructure Output Compression (`skim infra`)
- New subcommand: `skim infra <tool> [args...]`
- Supported tools: gh, aws, curl, wget
- Metadata stripping, pagination removal, response body extraction

### Added — Lint Extensions
- prettier check-mode output compression
- rustfmt check-mode output compression

### Added — Integration
- Rewrite rules updated for file, log, and infra subcommands
- Discover integration for new subcommands
- Shell completions for new subcommands

### Fixed
- Router: subcommands always take priority over filesystem paths (no more collisions with files/dirs named `test`, `log`, etc.)
- Learn command: fixed guidance injection and improved error handling (#115)

### Testing
- **2,226 tests passing** (up from 1,993 in v2.1.0 — 12% increase)

## [2.1.0] - 2026-04-01

Minor release: Kotlin + Swift language support (17 total), AST-aware git diff, lint and package manager output compression, canonical output types, and expanded rewrite rules.

### Added — Language Support
- **Kotlin** — data classes, sealed classes, coroutines, interfaces (tree-sitter-kotlin-ng)
- **Swift** — protocols, generics, SwiftUI structs (tree-sitter-swift)
- Now 17 languages total (was 15 at v2.0.0)

### Added — AST-Aware Git Diff (`skim git diff`)
- Function-boundary-aware diff rendering with `+`/`-` markers
- `--mode structure` — adds unchanged functions as signatures for architectural context
- `--mode full` — shows entire files with change markers
- `--json` output for machine-readable diff results
- Supports `--staged`, commit ranges (`HEAD~3`, `main..feature`), and all git diff flags

### Added — Lint Output Compression (`skim lint`)
- New subcommand: `skim lint <linter> [args...]`
- Supported linters: ESLint (JSON + text), Ruff (JSON + text), mypy (JSON + text), golangci-lint (JSON + text)
- Canonical `LintResult` output with severity grouping
- Three-tier degradation: Structured → Regex → Passthrough

### Added — Package Manager Output Compression (`skim pkg`)
- New subcommand: `skim pkg <tool> [subcmd] [args...]`
- npm: audit, install, ls, outdated
- pnpm: audit, install, outdated
- pip: install, check, outdated
- cargo: audit
- Input sanitization for terminal escape injection prevention

### Added — Infrastructure
- **Canonical output module** — strongly-typed `TestResult`, `LintResult`, `GitResult` types with `Display` that is compact on success, verbose on failure
- **Expanded rewrite rules** — `skim rewrite` now covers lint and pkg commands

### Changed — Architecture
- Git module refactored into `diff/`, `log.rs`, `status.rs` submodules
- AST diff pipeline: `parse.rs` → `ast.rs` → `source.rs` → `render.rs` → `types.rs`
- Tech debt from PRs #106 and #107 resolved

### Testing
- **1,993 tests passing** (up from 1,594 in v2.0.0 — 25% increase)
- New test suites: `cli_diff.rs`, `cli_e2e_lint_parsers.rs`, `cli_e2e_pkg_parsers.rs`, `cli_e2e_rewrite.rs`
- New fixtures: diff, lint, pkg, C#, Ruby, SQL, Kotlin, Swift

## [2.0.0] - 2026-03-28

Major release: skim evolves from a streaming code reader into a full context optimization engine for AI coding agents. Adds command output compression, agent hook integration, persistent analytics, and MCP server mode.

### Added — Command Output Compression
- **Test Output Parsers** — cargo test (`--message-format=json`), pytest (`--tb=short`), vitest/jest (`--reporter=json`), go test (`-json`) with three-tier degradation: Structured → Regex → Passthrough
- **Git Output Compression** — `skim git` compresses `git status`, `git diff`, `git log` output
- **Build Output Compression** — `skim build` compresses `cargo build`, `cargo clippy`, `tsc` output
- **Three-Tier Parse Degradation** — all parsers gracefully degrade: Structured JSON → Regex fallback → Passthrough (never corrupts output)
- **Output Guardrail** — compressed output is guaranteed never larger than raw input
- **Raw Output Recovery** — on parse failure, original output preserved via tee/recovery system

### Added — Agent Integration
- **`skim init`** — one-command hook installation for 6 AI agents: Claude Code, Cursor, Codex, Gemini, Copilot, OpenCode
- **`skim rewrite`** — declarative command rewriting engine with `--hook` mode for agent integration
- **Compound Shell Support** — rewrite engine handles piped commands and `&&`/`||` chains
- **`skim init --uninstall`** — clean hook removal with SHA-256 integrity verification
- **Multi-Agent Session Support** — discover and learn commands work across all 6 agent session formats

### Added — Token Analytics & Intelligence
- **`skim stats`** — persistent SQLite-based analytics dashboard with per-command savings, daily/weekly trends
- **`skim stats --cost`** — cost estimation with configurable $/MTok rate (`SKIM_INPUT_COST_PER_MTOK`)
- **`skim stats --format json`** — machine-readable analytics export
- **`skim discover`** — scan agent session history to identify missed optimization opportunities
- **`skim learn`** — detect CLI error-retry patterns and generate correction rules
- **Fire-and-forget recording** — analytics never blocks main output path (background threads)

### Added — Infrastructure
- **MCP Server Mode** — native Model Context Protocol integration for agent-native workflows
- **Shell Completions** — `skim completions bash|zsh|fish` for all subcommands
- **Homebrew Distribution** — `brew install dean0x/tap/skim`
- **`skim agents`** — display detected AI agents and their hook/session status (`--json`)
- **Pre-parse Router** — CLI subcommand dispatch without full argument parsing

### Added — Code Reading Enhancements
- **Pseudo Mode** — code-aware output with simplified bodies (human-readable, not just structural)
- **Gitignore Support** — `--no-ignore` override for directory traversal
- **`--last-lines N`** — show last N lines of output (tail mode)

### Changed
- Analytics database at `~/.cache/skim/analytics.db` (SQLite with WAL mode)
- `--clear-cache` clears parser cache only; `skim stats --clear` resets analytics
- Versioned database migrations (v1: token_savings, v2: analytics_meta)

### Architecture
- Extracted `cascade`, `process`, and `multi` modules from monolithic main.rs
- Agent detection centralized via `AgentKind` with SRP extraction
- `AnalyticsStore` trait enables mock-based testing without real database
- `OutputParser` trait standardizes command output compression interface

### Testing
- **1,594 tests passing** (up from 145 in v1.0.0 — 11x increase)
- End-to-end tests for all command compression paths
- Multi-agent session provider tests
- Analytics pipeline integration tests
- Three-tier degradation coverage for all parsers

## [1.0.0] - 2026-03-18

This is the first stable release. All publicly exported types and functions in `rskim-core` are
considered stable from this version forward. Users on `rskim-core = "0.9"` should update their
dependency to `rskim-core = "1.0"`.

### Added
- **Minimal Mode** (`--mode=minimal`) — aggressive transformation for maximum token reduction
- **Token Budget** (`--tokens N`) — cascade through modes to fit a target token count
- **Max Lines** (`--max-lines N`) — AST-aware smart truncation
- **C Language Support** — full C11 with tree-sitter
- **C++ Language Support** — C++20 including templates, namespaces, classes
- **TOML Language Support** — serde-based structure extraction
- **`--lang` alias** for `--language` flag
- **`--filename` flag** for stdin language detection from path
- **Skimmer plugin** for Claude Code — codebase orientation agent

### Changed
- Public API marked stable (`rskim-core` exports considered stable from this release)
- Unified node-kind tables and marker budget handling
- Encapsulated `truncate_to_token_budget` behind stable public API

### Fixed
- Eliminated redundant tokenization and binary search allocation churn
- Wave 1 tech debt cleanup (from issue #28)

### Performance
- Token budget cascade avoids re-parsing and redundant token counting

### Testing
- 145 tests passing (134 unit + 11 doc-tests)
- 12 languages supported: TypeScript, JavaScript, Python, Rust, Go, Java, C, C++, Markdown, JSON, YAML, TOML

## [0.9.0] - 2026-03-16

### Added
- **C Language Support** - Extract structure from C source files using tree-sitter
  - Full C11 support with excellent grammar coverage
  - Automatic language detection for `.c` and `.h` files
  - CLI support: `--language=c` for stdin processing
  - Supports all transformation modes (structure/signatures/types/full)
  - Function body stripping, struct/union/enum preservation
  - Test fixtures: functions, structs, enums, pointers, preprocessor directives

- **C++ Language Support** - Extract structure from C++ source files using tree-sitter
  - C++20 support including templates, classes, namespaces
  - Automatic language detection for `.cpp`, `.hpp`, `.cc`, `.hh`, `.cxx`, `.hxx` files
  - CLI support: `--language=cpp` for stdin processing
  - Supports all transformation modes (structure/signatures/types/full)
  - Class/template/namespace preservation with body stripping
  - Test fixtures: classes, templates, namespaces, inheritance, modern C++ features

- **TOML Language Support** - Extract structure from TOML configuration files
  - Strips all values, keeps only keys and nesting structure
  - Automatic language detection for `.toml` files
  - CLI support: `--language=toml` for stdin processing
  - Security limits: MAX_TOML_DEPTH=500, MAX_TOML_KEYS=10,000
  - Uses toml crate (Strategy Pattern for non-tree-sitter languages)
  - All modes (structure/signatures/types) produce identical output (TOML is data, not code)
  - Test fixtures: Cargo.toml-style configs, nested tables, arrays of tables

### Testing
- **400 total tests** - All passing (up from 186 in v0.8.0)
  - New C language tests (CLI and integration)
  - New C++ language tests (CLI and integration)
  - New TOML language tests (CLI and integration)

## [0.8.0] - 2025-12-06

### Added
- **YAML Language Support** - Extract structure from YAML files for LLM context optimization
  - Strips all values, keeps only keys and nesting structure
  - Multi-document support (preserves `---` separators between documents)
  - Automatic language detection for `.yaml` and `.yml` files
  - CLI support: `--language=yaml` or `--language=yml` for stdin processing
  - 60-80% token reduction for typical YAML files
  - Security limits: MAX_YAML_DEPTH=500, MAX_YAML_KEYS=10,000
  - Uses serde_yaml_ng (maintained fork, Strategy Pattern for non-tree-sitter languages)
  - All modes (structure/signatures/types) produce identical output (YAML is data, not code)
  - Real-world fixtures: Kubernetes manifests, GitHub Actions workflows
  - Note: Anchors/aliases are resolved by serde_yaml_ng parser (not preserved in output)

## [0.7.0] - 2025-11-16

### Added
- **JSON Language Support** - Extract structure from JSON files for LLM context optimization
  - Strips all values, keeps only keys and nesting structure
  - Automatic language detection for `.json` files
  - CLI support: `--language=json` for stdin processing
  - 60-80% token reduction for typical JSON files
  - Security limits: MAX_JSON_DEPTH=500, MAX_JSON_KEYS=10,000
  - Uses serde_json (Strategy Pattern for non-tree-sitter languages)
  - All modes (structure/signatures/types) produce identical output (JSON is data, not code)

### Changed
- **Architecture Improvement** - Strategy Pattern for language-specific parsing
  - `Language::transform_source()` routes each language to appropriate parser
  - Non-tree-sitter languages (JSON, future YAML/TOML) handled cleanly
  - Type-safe Option returns instead of unreachable!() panics
  - Eliminates special-case conditionals in transform function

### Fixed
- Type safety violations in transform modules (replaced unreachable!() with Option types)
- Missing JSON in CLI language argument options

## [0.6.1] - 2025-11-12

### Added
- **ARM64 Linux Support** - Added `aarch64-unknown-linux-gnu` target for Linux ARM64 systems
  - Fixes npm installation on ARM64 Linux (Raspberry Pi, AWS Graviton, etc.)
  - Uses cross-compilation via `cross-rs` for reliable builds
  - npm package now includes `bin/linux/arm64/skim` binary
  - Updated platform support documentation

### Security
- **HIGH**: Semantic version validation to prevent command injection in release workflow
- **CRITICAL**: Pin cross-rs to stable v0.2.5 from crates.io (supply chain hardening)
- **HIGH**: Pin Ubuntu runner to 22.04 for deterministic QEMU version
- **MEDIUM**: Quote glob patterns in artifact extraction (shell injection prevention)
- **MEDIUM**: Use quoted HERE-doc for package.json generation (JSON injection prevention)

### Fixed
- npm installation failure on ARM64 Linux platforms
- Version consistency checks now prevent Cargo.toml/tag mismatches
- Code formatting (rustfmt) across all source files

### Changed
- **Smoke Tests in CI** - All release binaries now verified before publishing
  - Native platform tests execute `--version` and basic transformation
  - ARM64 Linux tested via QEMU emulation
  - Prevents shipping broken cross-compiled binaries
- **Comprehensive Test Suites** - 38 new security regression tests
  - npm wrapper test suite (21 tests) validates platform detection and error handling
  - Version check validation tests (17 tests) ensure regex extraction correctness
  - Tests run automatically in CI before builds
  - Prevents security regressions (command injection, shell injection, JSON injection)
- **Improved npm Error Messages** - Better diagnostics for installation failures
  - Lists all supported platforms explicitly
  - Distinguishes "unsupported platform" from "packaging bug" from "libc mismatch"
  - Suggests `cargo install rskim` workaround when appropriate
  - Detects Alpine Linux (musl) incompatibility and provides guidance
- CI/CD now builds 5 platform targets (was 4)
- Release workflow uses `cross` for ARM64 Linux cross-compilation

## [0.6.0] - 2025-10-23

### Added
- **Directory Support** - Process entire directories recursively
  - Process directories: `skim src/`, `skim .`
  - Recursive traversal of all subdirectories
  - Mixed-language support (process `.ts`, `.py`, `.rs` files in same directory)
  - Works with all existing flags (`--mode`, `--jobs`, `--show-stats`, etc.)
  - Compatible with caching and parallel processing

### Security & Hardening
- **Critical security fix** - Symlink detection bug in directory traversal
  - Changed from `entry.metadata()` to `path.symlink_metadata()`
  - Previous bug: `metadata()` follows symlinks, so `is_symlink()` check never triggered
  - Impact: Directory processing could follow symlinks to sensitive files
  - Now correctly detects and rejects symlinks for security

### Improvements
- **Language Detection** - Auto-detection is now primary, `--language` is fallback
  - Language detection always tries auto-detect from file extension first
  - `--language` flag now acts as fallback/override when auto-detection fails
  - Better experience: Most files "just work" without manual flag
  - Breaking change: None (backward compatible behavior)

### Code Quality
- Added `MAX_JOBS` constant (was magic number 128)
- Extracted `MultiFileOptions` struct to reduce function parameters (8 → 3)
- Added explanatory comments for symlink security checks
- Refactored `process_files()` for reuse by glob and directory inputs

### Documentation
- Updated README with directory examples and real-world use cases
- Added real-world benchmarks: 60-91% token reduction on 80-file codebase
- Clarified auto-detection is default, `--language` is fallback
- Updated CLI help text with directory processing examples
- Refactored documentation structure: moved detailed content to `docs/` folder
- Modernized README messaging and improved storytelling
- Added professional badges (crates.io, npm, downloads, Rust version)

### Testing
- **128 total tests** - All passing (+13 tests from v0.5.0's 115)
  - Added 13 new directory processing tests (`cli_directory.rs`)
  - Tests cover single/mixed languages, recursive directories, edge cases
  - Comprehensive testing of symlink rejection security fix

### Performance
- Maintains <50ms target for individual file processing
- Caching works seamlessly with directory processing
- Parallel processing with `--jobs` flag applies to directories
- Real-world verified: 80-file Next.js codebase processed efficiently

### Breaking Changes
None. All changes are backward compatible.

## [0.5.0] - 2025-10-21

### Added
- **Markdown Support** - Extract document structure from markdown files
  - Support for `.md` and `.markdown` file extensions
  - **Structure mode** - Extracts H1-H3 headers only (document outline)
  - **Signatures/Types modes** - Extracts all headers H1-H6 (complete structure)
  - **Full mode** - Returns original markdown unchanged
  - Supports both ATX headers (`# Title`) and Setext headers (underlined)
  - Auto-detection from file extension

### Internal
- New test fixture: `tests/fixtures/markdown/simple.md`
- Added 10 CLI integration tests for markdown (`cli_markdown.rs`)
- Added 4 core library unit tests for markdown (`integration.rs`)
- Updated `supported_languages()` API to include Markdown
- Added `Language::Markdown` to CLI `LanguageArg` enum

### Security & Hardening
- Added `MAX_MARKDOWN_DEPTH` (500) limit to prevent stack overflow
- Added `MAX_MARKDOWN_HEADERS` (10,000) limit to prevent memory exhaustion
- Improved setext header detection using AST instead of text matching
- Depth tracking in markdown AST traversal

### Dependencies
- **Updated** tree-sitter from 0.23 to 0.25 (ABI 15 support)
- **Updated** tree-sitter-javascript from 0.23 to 0.25
- **Updated** tree-sitter-python from 0.23 to 0.25
- **Updated** tree-sitter-go from 0.23 to 0.25
- **Added** tree-sitter-md 0.5 (markdown grammar)

### Testing
- **115 total tests** - All passing (+14% increase from v0.4.0's 101 tests)
  - 10 new markdown CLI tests
  - 4 new markdown integration tests
  - All existing tests continue to pass

### Breaking Changes
None. Markdown support is additive and auto-detected by file extension.

## [0.4.0] - 2025-10-17

### Added
- **Multi-file Glob Support** - Process multiple files with wildcard patterns
  - Glob pattern matching: `skim 'src/**/*.ts'`, `skim '*.{js,ts}'`
  - File header separators for multi-file output
  - `--no-header` flag to disable headers in multi-file mode
  - Recursive directory traversal with glob patterns

- **Parallel Processing** - Rayon-powered multi-core processing
  - `--jobs` flag for configurable parallelism (default: number of CPUs)
  - 2.4x speedup demonstrated with `--jobs 4`
  - Efficient thread pool management
  - Scales linearly with CPU cores

- **File-based Caching** - Massive speedup on repeated processing
  - **Enabled by default** for 40-50x speedup on cached reads
  - SHA256 cache keys with mtime-based invalidation
  - Platform-specific cache directory (`~/.cache/skim/`)
  - `--no-cache` flag to disable caching
  - `--clear-cache` command to clear cache directory
  - Smart invalidation on file modification

- **Token Counting** - Measure LLM context window savings
  - `--show-stats` flag shows token reduction statistics
  - Uses tiktoken with cl100k_base encoding (GPT-3.5/GPT-4 compatible)
  - Works with single files, globs, and stdin
  - Aggregates stats across multiple files
  - Output to stderr for clean piping

### Performance
- **Verified benchmarks**: 14.6ms for 3000-line files (3x faster than 50ms target)
- **Cached reads**: 5ms average (40-50x speedup)
- **Parallel processing**: 2.4x speedup with 4 cores
- **Token reduction**: 60-95% depending on mode

### Internal
- New module: `crates/rskim/src/cache.rs` - Caching implementation
- New module: `crates/rskim/src/tokens.rs` - Token counting with tiktoken
- Major refactor: `crates/rskim/src/main.rs` - Integrated all Phase 3 features
- Architecture cleanup: Removed unused exports, clarified core/CLI boundaries
- Dependencies added: glob, rayon, dirs, serde, serde_json, sha2, tiktoken-rs

### Documentation
- Updated all READMEs with Phase 3 features
- Updated CLAUDE.md to reflect 100% completion (70 tests passing)
- Updated CONTRIBUTING.md with accurate crate names and performance targets
- Fixed benchmark imports for consistency

### Security & Hardening
- **Path traversal prevention** - Glob patterns reject absolute paths and `..` components
- **Symlink filtering** - Glob processing skips symlinks to prevent sensitive file access
- **Secure cache permissions** - Cache directory set to 0700, files to 0600 (Unix)
- **Integer overflow protection** - Fixed overflow in token reduction calculation for edge cases

### Performance Optimizations
- **Lazy tokenizer initialization** - Using `OnceLock` to avoid recreating tokenizer on every call
- **Token count caching** - Extended `CacheEntry` struct to store token counts, eliminating double file reads
- **Improved glob validation** - Added `--jobs` upper bound validation (max 128) to prevent resource exhaustion

### Code Quality Improvements
- **Named return types** - Replaced tuple returns with `ProcessResult` struct for clarity
- **Reduced function parameters** - Created `ProcessOptions` struct (5 params → 1 struct)
- **Helper functions** - Extracted `report_token_stats()` to eliminate code duplication
- **Clippy fixes** - Renamed `Mode::from_str()` to `Mode::parse()` to avoid standard library conflicts
- **Lifetime cleanup** - Removed unnecessary lifetime annotations

### Dependencies
- **Updated** tiktoken-rs from 0.5 to 0.7 (latest stable)
- **Updated** dirs from 5.0 to 6.0 (latest stable)

### Testing
- **101 total tests** - All passing (+44% increase from v0.3.3's 70 tests)
  - 8 unit tests
  - 19 CLI tests
  - 10 glob pattern tests (NEW)
  - 9 caching tests (NEW)
  - 12 token stats tests (NEW)
  - 11 rskim-core tests
  - 24 integration tests
  - 8 doc tests
- Verified parallel processing with CPU usage tests
- Verified caching with repeated file processing
- Verified token counting accuracy
- Comprehensive glob security testing (path traversal, symlink rejection)

### Breaking Changes
None. All new features are opt-in via CLI flags.

## [0.3.3] - 2025-10-16

### Fixed
- **CLI README (crates.io)** - Critical branding and command errors
  - Title changed from "# rskim" to "# Skim" (official brand name)
  - Overview text changed from "rskim transforms..." to "**Skim** transforms..."
  - Fixed broken npx commands: `npx skim file.ts` → `npx rskim file.ts` (2 occurrences)

**Context**: The CLI README is displayed on crates.io and was showing incorrect branding and broken commands that would not work.

**Important distinction:**
- **Brand name**: Skim (official name)
- **Package name**: rskim (for `npm install -g rskim`, `npx rskim`, `cargo install rskim`)
- **Binary name**: skim (after installation: `skim file.ts`)

## [0.3.2] - 2025-10-16

### Fixed
- **Main README** - Project status showed outdated version (v0.2.3 → v0.3.1)
- **Main README** - Planned features example still used old binary name (`rskim` → `skim`)
- **Core library README** - Dependency version example showed `"0.2"` instead of `"0.3"`
- **Core library** - Doc tests and integration tests used wrong crate name (`skim_core` → `rskim_core`)
  - Affected files: `lib.rs`, `types.rs`, `integration.rs`, `transform/mod.rs`
  - All doc examples now use correct `rskim_core` import
  - Fixed unused import warning in transform module

**Context**: Documentation and naming issues discovered after v0.3.1 release. The `skim_core` references were remnants from original project naming before the v0.2.1 rename to `rskim`.

## [0.3.1] - 2025-10-16

### Fixed
- CLI README documentation still referenced old language names (`type-script`, `java-script`)
- Test files using incorrect language flag format (should be `typescript`, not `type-script`)
- Test version assertion updated to match current version (0.3.0 → 0.3.1)

**Context**: These issues were overlooked in v0.3.0 release. Language names were changed to lowercase in v0.2.4, but some documentation and test references weren't updated.

## [0.3.0] - 2025-10-16

### Changed
- **BREAKING:** Binary name changed from `rskim` to `skim`
  - Installation still uses `rskim`: `npm install -g rskim` or `cargo install rskim`
  - Command usage now uses `skim`: `skim file.ts` (shorter, cleaner)
  - Official branded name: **Skim**
  - Package name remains `rskim` to avoid conflicts

### Migration
```bash
# Installation (unchanged)
npm install -g rskim
cargo install rskim

# Old command (v0.2.x)
rskim file.ts

# New command (v0.3.0+)
skim file.ts
```

**Rationale**: Shorter command for daily use. Package name `rskim` avoids npm/crates.io namespace conflicts.

## [0.2.4] - 2025-10-16

### Fixed
- **BREAKING:** Language flag names now use lowercase instead of kebab-case
  - `--language=type-script` → `--language=typescript`
  - `--language=java-script` → `--language=javascript`
  - Short aliases still work: `--lang=ts`, `--lang=js`
- All README files updated to reflect current state (npm live, correct package names)
- CHANGELOG now includes all historical versions (0.2.1, 0.2.2, 0.2.3)
- Error message fixed: `skim` → `rskim`

### Changed
- Installation documentation now recommends `npx` for trial usage
- Clarified npx performance trade-offs (~100-500ms overhead per invocation)

## [0.2.3] - 2025-10-15

### Fixed
- npm wrapper script syntax error (template literal escaping)
- Binary now works correctly when installed via npm

## [0.2.2] - 2025-10-15

### Added
- npm distribution via GitHub Actions
- Automated cross-platform binary building (Linux, macOS x64/ARM, Windows)
- npm package published as `rskim`

### Fixed
- GitHub Actions workflow for npm publishing

## [0.2.1] - 2025-10-15

### Changed
- **BREAKING:** Renamed all packages to `rskim` for consistency
  - `skim-core` → `rskim-core`
  - `skim-cli` → `rskim` (binary also renamed)
  - Updated repository URLs to https://github.com/dean0x/skim
- Simplified distribution strategy: native CLI only (removed WASM)
- Configured cargo-dist for npm distribution as `rskim`

### Migration Guide
```bash
# Old (v0.1.0)
cargo install skim-cli

# New (v0.2.0+)
cargo install rskim

# Or via npm
npm install -g rskim
npx rskim file.ts  # no install required
```

## [0.1.0] - 2025-10-15

### Added
- 🎉 **Initial release** - Production-ready CLI tool

**Core Features:**
- Multi-language support: TypeScript, JavaScript, Python, Rust, Go, Java
- Four transformation modes: structure (70-80%), signatures (85-92%), types (90-95%), full (0%)
- CLI with stdin support and language auto-detection
- UTF-8/Unicode support (emoji, Chinese, multi-byte characters)
- Streaming output to stdout for pipe workflows

**Testing:**
- 62 total tests (11 unit, 24 integration, 19 CLI, 8 doc tests)
- 100% test pass rate
- Performance benchmarking suite with criterion
- Real-world testing on complex codebases

**Security:**
- Stack overflow protection (max recursion depth: 500)
- Memory exhaustion protection (max input: 50MB, max nodes: 100k)
- UTF-8 boundary validation (prevents panics)
- Path traversal protection (rejects `..` components)
- DoS-resistant with comprehensive input validation

**Developer Experience:**
- Comprehensive error messages
- Help and version flags
- Language detection with file extensions
- Explicit language override with `--language` flag

### Fixed
- Overlapping replacements bug in structure mode (nested functions)
- Path traversal validation (now allows absolute paths correctly)
- tree-sitter version compatibility (pinned to 0.23.x)
- Removed duplicate parser implementation
- Cleaned up unused code warnings

### Technical
- Zero-copy string operations where possible
- Streaming stdout output with buffering
- Error-tolerant parsing (handles incomplete/broken code gracefully)
- No panics in library code (enforced by clippy lints)
- Clean builds with comprehensive test coverage

---

## Version History

- **2.10.0** (2026-05-13): Container/cloud/database compression, search crate foundation, heatmap insights (3,558 tests)
- **2.9.0** (2026-05-08): Heatmap analysis, system utility parsers, curl hardening (3,310 tests)
- **2.8.0** (2026-05-07): Flat dispatch, Crush agent, multi-file args (3,103 tests)
- **2.7.0** (2026-05-01): Line numbers, session tracking, output sanitization (3,002 tests)
- **2.6.0** (2026-04-27): Terminal UX overhaul, non-interactive init, plugin ecosystem removal (2,883 tests)
- **2.5.1** (2026-04-20): Hook safety, SKIM_PASSTHROUGH bypass, npx fallback, 5 new parsers (2,800 tests)
- **2.5.0** (2026-04-17): Formatter output compression, 8 new lint parsers (2,629 tests)
- **2.4.1** (2026-04-15): Stats dashboard redesign, weighted %, by-command breakdown, --cost deprecation (2,482 tests)
- **2.4.0** (2026-04-14): GitHub CLI compression, git subcommand completion, quality improvements (2,482 tests)
- **2.3.1** (2026-04-09): Discover/rewrite alignment, rewritable gap closures, stats bar fix
- **2.3.0** (2026-04-08): Stats dashboard v3, debug-gated warnings, git fetch compression, parse tier tracking
- **2.2.0** (2026-04-06): File, log, infra output compression (12 new parsers), learn fix, rewrite/discover integration
- **2.1.0** (2026-04-01): Kotlin + Swift, AST-aware git diff, lint/pkg compression, canonical output
- **2.0.0** (2026-03-28): Context optimization engine — command compression, agent hooks, analytics, MCP server
- **1.0.0** (2026-03-18): First stable release — minimal mode, token budgets, max-lines, C/C++/TOML, skimmer plugin
- **0.9.0** (2026-03-16): C, C++, and TOML language support (12 languages total, 400 tests)
- **0.8.0** (2025-12-06): YAML language support
- **0.4.0** (2025-10-17): Multi-file glob support, caching, parallel processing, token counting (Phase 3 complete)
- **0.3.3** (2025-10-16): CLI README branding and broken npx command fixes
- **0.3.2** (2025-10-16): README documentation alignment fixes
- **0.3.1** (2025-10-16): Hotfix for remaining language name references in docs/tests
- **0.3.0** (2025-10-16): Binary renamed to `skim`, package remains `rskim`
- **0.2.4** (2025-10-16): Fixed language flag names, updated all documentation
- **0.2.3** (2025-10-15): Fixed npm wrapper script syntax
- **0.2.2** (2025-10-15): npm distribution via GitHub Actions
- **0.2.1** (2025-10-15): Renamed package to rskim with comprehensive documentation
- **0.1.0** (2025-10-15): Initial release as skim-cli

---

## Links

- [Repository](https://github.com/dean0x/skim)
- [Issues](https://github.com/dean0x/skim/issues)
- [Security Policy](SECURITY.md)
- [Contributing Guide](CONTRIBUTING.md)
