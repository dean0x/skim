# Rival tool pin transcript

## Pins and scope

The task draw in `freeze-transcript.md` was committed before the initial pin trials. Those trials used seen queries only.
The four corpus commits are those in `../corpora.toml`. The template matrix uses the pinned skim corpus.
`tools.toml` is the source of the release URLs, member names, hashes, version lines and licences.

Use `curl -q --proto '=https' --proto-redir '=https' --tlsv1.2 --max-redirs 5 --max-filesize CAP` with fail and redirect flags.
The trials used separate scratch folders outside the repository. Neither a package manager nor a PATH lookup selected a tool.
The rg and Probe archive hashes matched the upstream `.sha256` files for both targets.
The GitHub release asset `digest` fields matched the ast-grep archive hashes.

| ast-grep target | Source | Date | Result |
|---|---|---|---|
| `linux-x86_64` (initial musl pin) | `https://api.github.com/repos/ast-grep/ast-grep/releases/tags/0.51.3` | 2026-12-02 | Match |
| `macos-aarch64` | `https://api.github.com/repos/ast-grep/ast-grep/releases/tags/0.51.3` | 2026-12-02 | Match |

Check the pinned ast-grep Linux archive against its pin in CI.
Check the archive member name and hash before use. ZIP does not supply the ast-grep licence; `LICENSE` at tag `0.51.3` supplies it.
The rg archives supply `LICENSE-MIT` and `UNLICENSE`. The Probe archives supply `LICENSE` (Apache-2.0).

| Arm | Release tag | First line of `--version` on macOS arm64 |
|---|---|---|
| rg | `16.0.0` | `ripgrep 16.0.0 (rev 669cb4c755)` |
| ast-grep | `0.51.3` | `ast-grep 0.51.3` |
| Probe | `v0.6.0-rc347` | `probe-code 0.6.0` |
| skim | branch head at the trial | `skim 3.4.0 (0c378833)` |

The Linux archives and executable members passed hash checks. The Linux version lines are expectations for the same release tags.
The Linux proof must execute those copies. The skim arm has no release pin in `tools.toml`.
Probe's release is not immutable. A change to an asset does not change a pin or permit a run.

### Linux x86-64 ast-grep pin change (2026-12-02)

The initial ast-grep 0.51.3 binary needs the musl loader. The Ubuntu runner did not have that loader.
In [CI run 46831192527](https://github.com/dean0x/skim/actions/runs/46831192527), `Run all arms` got `ENOENT` from `ast-grep --version`.
The new pin uses the glibc asset of the same release. The highest required symbol version is `GLIBC_2.34`.
The failed run used Ubuntu 26.04. This check did not execute either Linux binary.

| Pin field | Old (musl) | New (glibc) |
|---|---|---|
| URL | `https://github.com/ast-grep/ast-grep/releases/download/0.51.3/app-x86_64-unknown-linux-musl.zip` | `https://github.com/ast-grep/ast-grep/releases/download/0.51.3/app-x86_64-unknown-linux-gnu.zip` |
| Archive SHA-256 | `eb8eb81d91cc7a90284068bc69ed0c2427174ba6d3ac60139cf4018d7641e6c6` | `22803eb0c5bf83164fb7fd76d4721d355ecf0c8466ef47342c1ec7d80897ca47` |
| `ast-grep` SHA-256 | `b4947853aaf480f3b35852059c1aa1627bdf3c3ec06ed7d16eea992912ea3f1f` | `9abc33cdb0e75c909bead3cefb94deccb1e4d71751392ff5f5bff7d1d09d6861` |

`file` results:

- Old: `ELF 64-bit LSB pie executable, x86-64, version 1 (SYSV), dynamically linked, interpreter /lib/ld-musl-x86_64.so.1, not stripped`
- New: `ELF 64-bit LSB pie executable, x86-64, version 1 (SYSV), dynamically linked, interpreter /lib64/ld-linux-x86-64.so.2, for GNU/Linux 3.2.0, BuildID[sha1]=86eb5f6dd67b74da9ea383a1f0b8c882e1add406, not stripped`

The release has no upstream checksum file. The GitHub release asset `digest` fields match both measured archive hashes.

## fff facts (2026-12-02)

The pin uses tag `0.11.1-nightly.d1c7dd4` and licence MIT. This release supplies bare executables.
Stable v0.11.0 lacks the `definitions_only` and `mode` query options.
Each download hash matches the upstream `.sha256` file and the GitHub release digest from the pin review.
The upstream checksum URL for each row is its asset URL plus `.sha256`.

| Target | Asset URL | SHA-256 |
|---|---|---|
| Linux x86-64 musl (pin) | `https://github.com/dmtrKovalenko/fff/releases/download/0.11.1-nightly.d1c7dd4/fff-mcp-x86_64-unknown-linux-musl` | `05dca02d340e2b26ee6f9e5224ed34a9ce5578f9b49f1f04d150758d7d223b16` |
| Linux x86-64 GNU | `https://github.com/dmtrKovalenko/fff/releases/download/0.11.1-nightly.d1c7dd4/fff-mcp-x86_64-unknown-linux-gnu` | `fa07641dca037a5bf45488aa241ad7351def3c0dfb55ff1ec5f3a8bc5df7358d` |
| macOS arm64 (pin) | `https://github.com/dmtrKovalenko/fff/releases/download/0.11.1-nightly.d1c7dd4/fff-mcp-aarch64-apple-darwin` | `03bbef15b793d9749b0385a5523b358c60d8a98a3f880e193939564aa68ad4f1` |

`file -b` results:

- Linux musl: `ELF 64-bit LSB pie executable, x86-64, version 1 (SYSV), static-pie linked, stripped`
- Linux GNU: `ELF 64-bit LSB pie executable, x86-64, version 1 (SYSV), dynamically linked, interpreter /lib64/ld-linux-x86-64.so.2, for GNU/Linux 2.0.0, stripped`
- macOS: `Mach-O 64-bit executable arm64`

The Linux pin uses musl because the asset needs no loader. Neither Linux binary ran in the initial pin check.
The first macOS `--version` check ran outside any repository or corpus. Its first line was:

```text
fff-mcp 0.11.0 (d1c7dd47130ca670ab71e7466a1a3b4a57d5348d)
```

The initial pin check used the macOS version line as the Linux expectation. The Linux CI check below confirmed it.

### fff build provenance (2026-12-02)

The two fresh copies match the pinned hashes. GitHub lists `github-actions[bot]` as the release author and both asset uploaders.
The tag points to the commit of [Build & Publish run 40264506114](https://github.com/dmtrKovalenko/fff/actions/runs/40264506114).
That run built and uploaded both MCP targets. Its release log names both uploads.
The attestation endpoint returned HTTP 404 for each digest. Neither asset had verifiable signed build provenance in this check.

Download, hash and attestation commands:

```sh
OUT=$(mktemp -d "${TMPDIR%/}/fff-provenance.XXXXXX")
gh release download 0.11.1-nightly.d1c7dd4 --repo dmtrKovalenko/fff --pattern fff-mcp-aarch64-apple-darwin --pattern fff-mcp-x86_64-unknown-linux-musl --dir "$OUT"
shasum -a 256 "$OUT/fff-mcp-aarch64-apple-darwin" "$OUT/fff-mcp-x86_64-unknown-linux-musl"
for asset in fff-mcp-aarch64-apple-darwin fff-mcp-x86_64-unknown-linux-musl; do
  printf '\nAsset: %s\n' "$asset"
  gh attestation verify "$OUT/$asset" --repo dmtrKovalenko/fff
  printf 'attestation exit=%s\n' "$?"
done
```

The download exited `0` with no output. Hash and attestation output:

```text
03bbef15b793d9749b0385a5523b358c60d8a98a3f880e193939564aa68ad4f1  /var/folders/fn/xhrkn4ys4d37t9fd8kfmd4rw0000gn/T/fff-provenance.XBfTRV/fff-mcp-aarch64-apple-darwin
05dca02d340e2b26ee6f9e5224ed34a9ce5578f9b49f1f04d150758d7d223b16  /var/folders/fn/xhrkn4ys4d37t9fd8kfmd4rw0000gn/T/fff-provenance.XBfTRV/fff-mcp-x86_64-unknown-linux-musl

Asset: fff-mcp-aarch64-apple-darwin

Error: HTTP 404: Not Found (https://api.github.com/repos/dmtrKovalenko/fff/attestations/sha256:03bbef15b793d9749b0385a5523b358c60d8a98a3f880e193939564aa68ad4f1?per_page=30&predicate_type=https://slsa.dev/provenance/v1)
attestation exit=1

Asset: fff-mcp-x86_64-unknown-linux-musl

Error: HTTP 404: Not Found (https://api.github.com/repos/dmtrKovalenko/fff/attestations/sha256:05dca02d340e2b26ee6f9e5224ed34a9ce5578f9b49f1f04d150758d7d223b16?per_page=30&predicate_type=https://slsa.dev/provenance/v1)
attestation exit=1
```

Release and tag commands. Both exited `0`.

```sh
gh api repos/dmtrKovalenko/fff/releases/tags/0.11.1-nightly.d1c7dd4 --jq '{tag_name,target_commitish,prerelease,published_at,author:.author.login,assets:[.assets[]|select(.name=="fff-mcp-aarch64-apple-darwin" or .name=="fff-mcp-x86_64-unknown-linux-musl")|{name,digest,uploader:.uploader.login}]}'
gh api repos/dmtrKovalenko/fff/git/ref/tags/0.11.1-nightly.d1c7dd4 --jq '{ref,object:{type:.object.type,sha:.object.sha}}'
```

```text
{"assets":[{"digest":"sha256:03bbef15b793d9749b0385a5523b358c60d8a98a3f880e193939564aa68ad4f1","name":"fff-mcp-aarch64-apple-darwin","uploader":"github-actions[bot]"},{"digest":"sha256:05dca02d340e2b26ee6f9e5224ed34a9ce5578f9b49f1f04d150758d7d223b16","name":"fff-mcp-x86_64-unknown-linux-musl","uploader":"github-actions[bot]"}],"author":"github-actions[bot]","prerelease":true,"published_at":"2026-10-26T04:18:09Z","tag_name":"0.11.1-nightly.d1c7dd4","target_commitish":"main"}
{"object":{"sha":"d1c7dd47130ca670ab71e7466a1a3b4a57d5348d","type":"commit"},"ref":"refs/tags/0.11.1-nightly.d1c7dd4"}
```

Workflow and job commands. Both exited `0`.

```sh
gh api 'repos/dmtrKovalenko/fff/actions/runs?head_sha=d1c7dd47130ca670ab71e7466a1a3b4a57d5348d&per_page=100' --jq '{total_count,runs:[.workflow_runs[]|select(.path==".github/workflows/release.yaml")|{name,path,id,event,conclusion,head_sha,run_started_at,updated_at,html_url}]}'
gh api 'repos/dmtrKovalenko/fff/actions/runs/40264506114/jobs?per_page=100' --jq '{total_count,jobs:[.jobs[]|select(.name=="Build MCP aarch64-apple-darwin" or .name=="Build MCP x86_64-unknown-linux-musl" or .name=="Release")|{name,id,conclusion,completed_at,steps:[.steps[]|select(.name|test("build|upload|release|download";"i"))|{name,conclusion}]}]}'
```

```text
{"runs":[{"conclusion":"success","event":"push","head_sha":"d1c7dd47130ca670ab71e7466a1a3b4a57d5348d","html_url":"https://github.com/dmtrKovalenko/fff/actions/runs/40264506114","id":40264506114,"name":"Build \u0026 Publish","path":".github/workflows/release.yaml","run_started_at":"2026-10-26T03:31:34Z","updated_at":"2026-10-26T04:20:16Z"}],"total_count":16}
{"jobs":[{"completed_at":"2026-10-26T04:06:55Z","conclusion":"success","id":121391711651,"name":"Build MCP aarch64-apple-darwin","steps":[{"conclusion":"skipped","name":"Install cargo-zigbuild"},{"conclusion":"skipped","name":"Build for Linux"},{"conclusion":"success","name":"Build for macOS"},{"conclusion":"skipped","name":"Build for Windows"},{"conclusion":"success","name":"Upload artifact"}]},{"completed_at":"2026-10-26T04:10:13Z","conclusion":"success","id":121391711690,"name":"Build MCP x86_64-unknown-linux-musl","steps":[{"conclusion":"success","name":"Install cargo-zigbuild"},{"conclusion":"success","name":"Build for Linux"},{"conclusion":"skipped","name":"Build for macOS"},{"conclusion":"skipped","name":"Build for Windows"},{"conclusion":"success","name":"Upload artifact"}]},{"completed_at":"2026-10-26T04:18:22Z","conclusion":"success","id":121395522090,"name":"Release","steps":[{"conclusion":"success","name":"Download artifacts"},{"conclusion":"success","name":"Move Python wheels to release directory"},{"conclusion":"success","name":"Remove npm package artifacts from release binaries"},{"conclusion":"success","name":"Upload Release Assets"}]}],"total_count":36}
```

Release log command and output for the named assets:

```sh
set -o pipefail
gh run view 40264506114 --repo dmtrKovalenko/fff --job 121395522090 --log | awk '/Uploaded fff-mcp-(aarch64-apple-darwin|x86_64-unknown-linux-musl)$/ {print $(NF-1), $NF}'
printf 'log exit=%s\n' "$?"
```

```text
Uploaded fff-mcp-aarch64-apple-darwin
Uploaded fff-mcp-x86_64-unknown-linux-musl
log exit=0
```

### fff request lines

Run `fff-mcp --no-update-check --no-watch` at the clone root. Use scratch `HOME` and XDG paths. Do not open a frecency database.
Send these LF-terminated lines in one write. For each trial, use the first two lines and the call for that class.
Replace `NAME` with the validated query. Close stdin after the complete reply with ID `2`.

```jsonl
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"rivals","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"grep","arguments":{"query":"NAME","mode":"literal","context":0,"definitions_only":true}}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"grep","arguments":{"query":"NAME","mode":"literal","context":0,"maxResults":200}}}
```

### fff macOS arm64 live proof (2026-12-02)

At `2c66dfb0`, `rivals fetch` installed four pinned tools and exited `0`. The macOS fff executable matched its pin.
A locked `rivals run --arms fff,rg` on all four corpora exited `0`. Neither arm returned an error row.
The fff arm verified the version line above. Its longest trial took 78.9647 ms (`strip_ansi` on skim).

Five more locked runs used `--arms fff`. A local diagnostic build of the same harness recorded reply bytes and monotonic timestamps.
It took the EOF timestamp just before stdin close and the exit timestamp after the child wait.
The trial time includes process start and exit but excludes parse, score and clone checks.
Each run completed 72 fff trials, with zero arm errors. All child processes and all five harness runs exited `0`.
The clone guard passed on all four corpora in all six report runs. The five diagnostic runs gave the same fff scores as the unmodified run.

| Run | UTC start | UTC finish | Elapsed (s) | Max trial (ms) | Max EOF to exit (ms) | Exit |
|---:|---|---|---:|---:|---:|---:|
| 1 | 10:10:29 | 10:10:44 | 15.36 | 78.7299 | 9.718833 | 0 |
| 2 | 10:10:44 | 10:10:59 | 14.71 | 79.1905 | 42.641375 | 0 |
| 3 | 10:10:59 | 10:11:14 | 14.79 | 84.1886 | 13.334500 | 0 |
| 4 | 10:11:14 | 10:11:28 | 14.80 | 78.0958 | 12.700167 | 0 |
| 5 | 10:11:28 | 10:11:43 | 14.77 | 77.6537 | 12.168291 | 0 |

The EOF-to-exit range was 2.566209–42.641375 ms over 360 trials. No trial exceeded the 4 s trial limit or the 2 s EOF limit.
For 52 of 52 seen tasks, all five runs gave the same sequence of `(path, line)` sites. All 20 held-out tasks also agreed.
The largest multi-location truth set had 41 sites (`strip_ansi` on skim), below the 200-line page limit. That query also gave the largest reply page: 107 match lines.

All 360 exchanges returned exactly two LF-terminated JSON-RPC responses, ID `1` then ID `2`. There was no unsolicited stdout.
The initialize result returned `protocolVersion: "2025-06-18"`, `capabilities: {"tools":{}}`, `serverInfo` and `instructions`.
The call result had `isError: false` and one `content` item of type `text`.
The text used relative path blocks and numbered hits, with no context rows.
Lookup for zod `Params` returned 30 hits and a blank line before `cursor: 1` in all five runs. No `X/Y matches shown` header appeared.
Two lookup queries per run returned the reference fallback notice. No fuzzy, no-hit, filename-only or scope notice appeared on these tasks.
The parser accepted every reply without a change. The page, timeout and clone guard limits stay the same.

### fff QA, Linux CI and resolve checks (2026-12-02)

The macOS QA run at `af5e5d458c66e85902f596d8cc9f5f58afc84a3d` exited `0`. The clone guard passed.
The report had zero fff arm errors and 72 fff trials: 40 seen lookup, 12 seen multi-location, 12 held-out lookup and eight held-out multi-location.

The Linux `rivals.yml` job for PR 676 passed in 7 min 32 s at the same commit. See [run 46866692412](https://github.com/dean0x/skim/actions/runs/46866692412).
The report gives fff status `run` and 72 fff rows with zero arm errors.
The fff binary and archive SHA-256 are both `05dca02d340e2b26ee6f9e5224ed34a9ce5578f9b49f1f04d150758d7d223b16`.
The version line is `fff-mcp 0.11.0 (d1c7dd47130ca670ab71e7466a1a3b4a57d5348d)`.
Probe had one arm error: the known `Version` query on ripgrep with reason `path outside the universe`.

The macOS arm64 resolve check used harness HEAD `30130486b69d6f3bbe7a369b9f5d1c4cafbbff10`.
A locked `rivals run --arms fff,rg` covered all four pinned corpora and exited `0` in 19.11 s.
The clone guard passed on all four corpora. The report had 172 rows: 72 fff and 100 rg.
Both arms had zero arm errors. The longest fff trial took 85.6508 ms (`default_ast_weights_json_path` on skim).

## Exact argv templates

Use separate argv elements, not a shell. `NAME` is a validated identifier, and `RULE` is a generated inline rule.
`ROOT` is the canonical clone root. Set cwd to that root. For the arms below, pass null stdin. Use the arm environment allow-list.
`CONFIG` is an absolute path to a harness file with `ruleDirs: []`. It is not a path in the clone.

```text
R   rg --no-config --sort=path --threads=1 --json --hidden --glob '!.git' --word-regexp --fixed-strings -- NAME .
AL  ast-grep scan -c CONFIG --threads 1 --json=stream --inline-rules=RULE -- .
AR  ast-grep run -c CONFIG --threads 1 --json=stream --lang LANG --pattern=NAME -- .
PL  probe search --exclude-filenames --exact --reranker=bm25 --allow-tests --no-merge --format=plain -- NAME .
PM  probe search --exclude-filenames --exact --reranker=bm25 --allow-tests --no-merge --format=outline -- NAME .
PC  probe grep --line-number --color=never -- '\bNAME\b' .
SL  skim search --root ROOT --def -- NAME
SR  skim search --root ROOT -- NAME
```

| Class | Seen query | rg | ast-grep | Probe | skim |
|---|---|---|---|---|---|
| Lookup | `default_ast_weights_json_path` (`skim-U01`) | R | AL | PL | SL |
| Multi-location | `is_passthrough_mode` (`skim-R01`) | R | AR | PM | SR |
| Clash | `run_parsed_command` (`skim-D01`) | R | AR | PC | SR |
| No-answer | `tesa_has_compound_operators_pipe_ampersand_combo` (seen one-letter variant) | R | AR | PM | SR |

The skim runs use `SkimSandbox` values in addition to the arm environment. The Probe runs use the one exception below.
The adapter must not accept an argv fragment, config path or rule from task data.

| Class | rg match lines | ast-grep records | Probe blocks or grep lines | skim total lines |
|---|---:|---:|---:|---:|
| Lookup | 3 | 1 | 3 | 3 |
| Multi-location | 23 | 13 | 19 blocks | 23 |
| Clash | 61 | 20 | 61 grep lines | 115 |
| No-answer | 0 | 0 | 0 | 0 |

The skim totals include lines it counts but does not list. The clash total also includes 54 partial matches.
The Probe outline groups 19 blocks under file headers. A block count does not give the number of file or line sites.

## rg facts

Pinned `--help`:

- `--no-config`: “When set, ripgrep will never read configuration files.” This also excludes `RIPGREP_CONFIG_PATH`.
- `--sort=path`: “Sort by file path. Always single-threaded.” Order follows directory traversal, not a byte sort of full paths.
- `--threads=NUM`: sets the approximate thread count. Sort already forces one thread.
- `--json`: “Enable printing results in a JSON Lines format.”
- `--hidden` includes hidden paths. `--glob=GLOB` includes or excludes paths. `!.git` excludes the Git directory.
- `--word-regexp` requires word boundaries. `--fixed-strings` treats patterns as literal strings.

The config control set `RIPGREP_CONFIG_PATH` to a file with `--max-count=1`. It gave one match. The same run with `--no-config` gave two.
JSON records are `begin`, `match`, `end` and `summary`. `context` is a possible help-listed type, not part of this template.
One sample match has `path.text = "./crates/rskim-research/src/ast_cmd.rs"` and `line_number = 103`.
Use `match` records for sites. Remove the initial `./` and require an exact universe key. Do not open the path.
`lines.bytes` carried base64 for a matching line with a non-UTF-8 byte. A normal line used `lines.text`.
Help also permits `path.bytes` for a non-UTF-8 path. Apply a bound before base64 decode. Require a valid universe path.
A hit exited 0. The no-hit run exited 1 with one `summary` and zero `matched_lines` and `matches`. An invalid regex exited 2.
Do not treat malformed JSON, a missing summary, or an unexpected exit as an empty answer.

All five match path and line sequences agreed in each class. Keep rg's native `--sort=path` order.
JSON is not byte-stable: `end.stats.elapsed` and `summary.data.elapsed_total` hold live durations. Do not use those fields as order evidence.

## ast-grep facts

Pinned `run --help` and `scan --help`:

- `-c, --config <CONFIG_FILE>`: “Path to ast-grep root config, default is sgconfig.yml”.
- `--inline-rules <RULE_TEXT>` defines a scan rule without a rule file. The inline value uses one `--inline-rules=RULE` element.
- `--json=stream`: “Prints each match as a separate JSON object, followed by a newline character”.
- `--threads <NUM>` sets an approximate thread count. Use `1` in all templates.
- `run --lang <LANG>` selects the language. `run --pattern <PATTERN>` matches an AST pattern.

With a malformed `sgconfig.yml` in a scratch tree, both `run` and `scan` exited 8 without `-c`.
Both exited 0 and gave matches with the harness config. The inline rule does not by itself isolate the config.
The arm used native order. Five stdout runs agreed in each class, with the full Rust rule in lookup.

One AL record held `file = "crates/rskim-research/src/ast_codegen.rs"`, `range.start.line = 411`, `range.end.line = 414`, and a `text` block.
Line indexes are zero-based. The sample span is 412–415. AR emits the range of the matched identifier, not its enclosing declaration.
Both modes skipped a file with a non-UTF-8 byte and matched the valid UTF-8 control file.
Hits exited 0. `run` no hit was exit 1 with no stdout or stderr. A warning-level `scan` no hit was exit 0 with no stdout or stderr.
An invalid run pattern and an invalid inline rule each exited 8. The empty rule for one subcommand does not apply to the other.

### Lookup rule and 40-span check

Set `id: rivals-lookup`, `language: LANG`, `severity: warning` and `message: Declaration`.
Use `rule.all` with two clauses. The first is `any` of the kinds below. The second is `has` with `field: name` and `regex: "^NAME$"`.
Escape the name for the regex and the serialized rule. Do not match a substring.

| Language | Alternatives in `any` |
|---|---|
| Rust | `function_item`, `function_signature_item`, `struct_item`, `enum_item`, `union_item`, `trait_item`, `type_item`, `const_item`, `static_item`, `mod_item`, `macro_definition`, `enum_variant`, `field_declaration` |
| Python | `function_definition`, `class_definition` |
| TypeScript | `function_declaration`, `generator_function_declaration`, `function_signature`, `class_declaration`, `abstract_class_declaration`, `interface_declaration`, `type_alias_declaration`, `enum_declaration`, `method_definition`, and the alternative below |

For the TypeScript `variable_declarator` alternative, require one of these conditions:

- `not: {inside: {kind: statement_block, stopBy: end}}`
- A direct `value` of kind `arrow_function`, `function_expression` or `generator_function`.

The second condition changes the template hash. With ast-grep 0.51.2 at the four corpus pins, all 40 frozen spans still match.

Use the declaration kinds from `rskim-oracle/queries/roles/definition.{rust,python,typescript}.scm` as the coverage reference.
Set `LANG` from the task language. Do not infer it from the query or an arm record.

| Corpus | Frozen lookup IDs | Exact file and span matches |
|---|---|---:|
| skim | `skim-U01`–`skim-U10` | 10 / 10 |
| ripgrep | `ripgrep-U01`–`ripgrep-U10` | 10 / 10 |
| flask | `flask-U01`–`flask-U10` | 10 / 10 |
| zod | `zod-U01`–`zod-U10` | 10 / 10 |

The check compared each emitted file and both line endpoints with the named golden row at its pin.

```text
PASS: 40 of 40 ast-grep lookup spans match the golden paths and ranges.
```

### Lookup check for a function variable inside a block (2026-12-23)

Run template AL at the scoreboard zod pin `bbc68f990c7e6a5e3f506c56fb04bd0279b9c9b5` with query `handleParsed`.
Use the TypeScript rule above and a scratch config with `ruleDirs: []`.
This run used the local macOS arm64 binary: `ast-grep 0.51.2`, not the `0.51.3` pin.
The template SHA-256 was `bdd6b3bfd6e1528ba74f2e8ec395b105884ff3d7a0ce3df46cfd0beca9d9a240`.
The run exited `0` with empty stderr. [zod-U11.jsonl](zod-U11.jsonl) holds its one stdout record.
The path and inclusive span match `zod-U11`: `packages/zod/src/v3/types.ts:3294-3316`.
The offline test checks the template hash and parses the record against the golden entry. This check does not add a rivals task.

## Probe facts

Pinned `search --help`:

- `--exclude-filenames`: excludes files whose names match query words from filename matches.
- `--exact`: “Perform exact search without tokenization (case-insensitive)”.
- `--reranker <RERANKER>`: specifies ranking. BM25 does not require a BERT model.
- `--allow-tests`: “Allow test files and test code blocks in search results”.
- `--no-merge`: disables merges of adjacent blocks after ranking.
- `--format <FORMAT>`: selects the output layout. `plain` gives full blocks; `outline` gives sparse lines.

Pinned `grep --help` states the format as `filename:line_number:matching_line`. `--line-number` shows line numbers.
`--color=never` disables color. Neither `search` nor `grep` offers a thread count in pinned help.

### CONFIG and offline proof

The Probe environment is the exact arm allow-list plus `PROBE_SKIP_PROJECT_CONFIG=1`. No other arm gets that name.
The env-set test must check this exact set. Put this rule in the Probe arm notes in both reports.
HOME and XDG isolate user state. The clear environment excludes `PROBE_CONFIG_PATH` and other Probe overrides.
At the release tag, `src/config.rs` lists `$HOME/.probe/settings.json`, `.probe/settings.json` and `.probe/settings.local.json`.
`PROBE_SKIP_PROJECT_CONFIG` skips the two relative paths. Do not pass `--session` or `--lsp`.
Session cache paths in `src/search/cache.rs` are below `$HOME/.cache/probe/sessions`. No session state was needed.
The Seatbelt profile denied network access and writes outside scratch state. No model, key or telemetry service was needed.
The four pinned work trees remained clean. Probe did not write to them or outside the sandbox in these trials.

Use a scratch fixture with `north.rs`, `south.rs` and `west.rs`. Each has one function with the same exact query term.
With the variable set, run PL with no project config five times. Plant `.probe/settings.json` with `{"search":{"max_results":1}}`.
Run PL five more times with the variable set. Run the planted case once without the variable as a control.

| Run | Base file order | Skip file order with config present |
|---|---|---|
| 1 | west, north, south | south, north, west |
| 2 | north, west, south | north, west, south |
| 3 | west, north, south | south, west, north |
| 4 | north, south, west | west, north, south |
| 5 | north, west, south | south, north, west |

The baseline varied without config. The tie order is not fixed. Compare sorted file names, line ranges and code lines for this config proof only.
All ten sets matched. The control returned just `north.rs`. The test distinguishes a config effect from a rank tie.

```text
PASS Probe CONFIG: five skip sets equal all five base sets; control differs.
PASS Probe skim-U01: five identical real-corpus stdout runs.
PASS Probe skim-R01: five identical real-corpus stdout runs.
```

### Order, paths and records

Keep native order for ranked `probe search`. Rank ties can change order, as the synthetic test shows.
The five real-corpus PL and PM runs kept the same order. The later two-run check must flag a change in ranked order.
Sort `probe grep` records in rg path order. No rank is measured for this template. The five runs had the same record set.
For Probe only, strip the exact canonical clone root followed by `/` from absolute paths. Reject any other absolute path.
Reject `..` components and paths outside the universe. Put both the order and path rules in the Probe arm notes.
Test that a new order of grep records gives the same parsed answer. Test that an absolute path outside the clone fails.

PL prints `Pattern:` and `Path:` headers, then `File: ROOT/relative/path`, `Lines: FIRST-LAST` and a fenced source block.
The lookup sample includes `crates/rskim-research/src/ast_codegen.rs`, `Lines: 412-415`.
Check the line count against the inclusive range. Do not mistake a source line that looks like a header or fence for a record boundary.
PM prints a `File:` header and lines with source numbers, with `...` for gaps. Do not infer sites from the gaps.
PC prints `./relative/path:NUMBER:TEXT`. The path and numeric line must have exactly one valid split against the universe.
Probe grep and search both skipped the file with a non-UTF-8 byte and matched its UTF-8 control.
`search` hit: exit 0. `search` no hit: exit 0 with the explicit `No results found.` line and tips, not a missing record marker.
`search` invalid format: exit 2. `grep` hit: exit 0. `grep` no hit: exit 0 with both streams empty.
`grep` invalid regex: exit 1 with a diagnostic. Do not treat that exit as empty.

## skim facts and arm capabilities

Use the agent-default `search` view, with `--root` and a name after `--`. `--def` is for lookup only.
The trial's `search --help` says `--root DIR` searches DIR and `--def` prints the body of one definition for a bare identifier.
A hit exited 0. The no-hit run exited 1, with empty stdout and a `skim search: no match` notice. An invalid regex exited 2.
`--def` prints the declaration block below `def PATH:FIRST-LAST:`. The sample block spans 412–415.
The multi-location sample prints `crates/rskim/src/cmd/dispatch.rs:1194: [dispatch_inner] ...`.
The agent view counts some other sites instead of listing them. A count does not give a file or line site.
The clash sample prints both definitions and says the calls are not split. A same-file fixture prints `[test_one] (def 1)`.
A top-level Python call prints `[top]`, the `module` case for the scorer. The invalid UTF-8 fixture matched only the valid file.
Five stdout runs agreed for each seen class. Keep native order.

| Arm | Lookup span | Call holder | Assignment |
|---|---|---|---|
| rg | No | No | No |
| ast-grep | Yes, AL range | No | No |
| Probe | Yes, PL line range | No | No |
| skim | Yes, definition range | Yes, name or `[top]` | Yes, `(def N)` when present |

The Step 0 holder truth is the innermost oracle declaration and its name line, or `module`.
Skim uses its own declaration walk and prints a holder name without the oracle name line or full holder span.
Probe returns a result block, which can be the declaration that contains the hit or another block. A result block is not a call-holder claim.
The ast-grep declaration rule does not label enclosing holders on AR records. The rg line format has no holder semantics.
These are limits of the stated answers. Use one holder truth for all arms. Do not open output-named paths to fill missing information.

### Known limits

Skim uses `[top]` for both module scope and a declaration named `top`.
Read `[top]` as module scope. If the frozen holder is `top`, count the holder row as n/a with reason `ambiguous top label`.
Use the same exclusion if the role oracle finds a declaration named `top` in that file.
Do not include these rows in the skim holder mean.

## Coarse local measurements

The matrix below gives exit code, stdout/stderr bytes in trial one, and median wall time over three trials in seconds.
These macOS trials use the pinned skim corpus, the final templates and a debug skim build. The time includes process and sandbox setup.
The full seen run sets the actual cap and timeout. The measured sample does not justify a ceiling for all tasks.

| Class | rg | ast-grep | Probe | skim |
|---|---|---|---|---|
| Lookup | `0; 1884/0; 0.06` | `0; 1441/0; 1.88` | `0; 2124/42; 0.09` | `0; 586/0; 0.08` |
| Multi-location | `0; 12823/0; 0.05` | `0; 3929/0; 1.25` | `0; 7512/42; 0.47` | `0; 1312/0; 0.12` |
| Clash | `0; 26379/0; 0.05` | `0; 5665/0; 1.25` | `0; 9894/0; 0.07` | `0; 1167/0; 0.11` |
| No-answer | `1; 273/0; 0.05` | `1; 0/0; 1.24` | `0; 534/42; 0.06` | `1; 0/111; 0.08` |

Bound the byte count before parse. An output-cap hit, signal, timeout, unexpected exit or invalid record is an arm error.
Keep raw stderr out of the report. Treat a valid empty answer as a result, not as the absence of an error message.

## Full seen-task measurements

Three locked macOS runs used the pinned tools and a release skim build from `7685701c`.
Each run had 224 trials on seen tasks. The clone guard passed on all runs.
Total elapsed times were 55.36 s, 54.21 s, and 54.35 s.
The JSON and Markdown bytes matched across all three runs after removal of the latency sections.

The rg scope check passed on all 12 multi-location tasks in each run.
It found no missing lines in scope and no extra lines.
It excluded one truth site on `strip_ansi`, which kept its native line recall of 0.9756.
Probe had one arm error per run: `Version` on ripgrep, with reason `path outside the universe`.
The ripgrep corpus has a tracked link at `HomebrewFormula`. The harness does not admit paths through that link.
No other arm errors occurred.

Each cell gives the median and the minimum–maximum range in milliseconds over 42 trials.
Time covers only the bounded tool execution, not parse, score, or clone checks.

| Corpus | rg | ast-grep | Probe | skim |
|---|---:|---:|---:|---:|
| flask | 10.0375 (9.754–10.717) | 68.140 (47.691–72.697) | 52.964 (22.532–145.555) | 13.108 (10.900–25.241) |
| ripgrep | 10.198 (9.768–10.894) | 190.232 (122.298–198.947) | 86.176 (18.580–256.945) | 19.665 (11.685–38.600) |
| skim | 34.2375 (32.040–35.778) | 1859.380 (1238.158–1890.663) | 93.5355 (57.090–1033.866) | 39.5275 (30.534–71.977) |
| zod | 18.3515 (17.532–20.461) | 322.160 (202.671–327.160) | 106.999 (33.976–501.979) | 36.2875 (17.436–69.244) |

Probe on zod `Params` had the largest stdout: 353,288 bytes. The largest stderr was 42 bytes.
Set the cap to four times the largest stream: 1,413,152 bytes per stream.
Ast-grep on skim `transform_toml` took the longest: 1.890663 s.
Set the timeout to four times this peak, rounded up to a whole second: 8 s.
This leaves 6.109337 s above the peak. The held-out and Linux runs must check these limits.

### Post-freeze live measurements (2026-12-02)

Three locked macOS arm64 runs used all four arms and the pinned corpora.
The checkout was at `195733e102ecb408f4c947ea43ad9cb5de378fea`.
The release binary reported `skim 3.5.0 (195733e1)`.
Fetch exited 0. Each run passed the tool and clone checks and reported 400 trials: 288 seen and 112 held-out.

| Run | UTC start | Elapsed (s) | Exit |
|---:|---|---:|---:|
| 1 | 2026-12-02T06:18:56Z | 85.85 | 0 |
| 2 | 2026-12-02T06:20:34Z | 85.67 | 0 |
| 3 | 2026-12-02T06:22:11Z | 85.67 | 0 |

TP-75: The first live run on held-out tasks started at `2026-12-02T06:18:56Z`, after `f6bcb074` and `195733e1`.
The commit time of `195733e1` was `2026-12-02T08:13:39+02:00` (`06:13:39Z`).

Remove `latency_info` from JSON and keep only the Markdown before `## Latency (INFO)`.
Each pair had the same bytes after these steps.

| Run pair | JSON `cmp` exit | Markdown `cmp` exit |
|---|---:|---:|
| 1 / 2 | 0 | 0 |
| 1 / 3 | 0 | 0 |
| 2 / 3 | 0 | 0 |

Each cell gives the median and the minimum–maximum range in milliseconds over 75 trials.
Time covers only the bounded tool execution, not parse, score, or clone checks.

| Corpus | rg | ast-grep | Probe | skim |
|---|---:|---:|---:|---:|
| flask | 9.8516 (9.4633–12.1828) | 67.0172 (47.3096–69.0103) | 52.2383 (18.4500–149.1798) | 13.0447 (10.0575–25.1140) |
| ripgrep | 10.0503 (9.8292–11.2694) | 186.8375 (120.5228–190.9910) | 63.4401 (17.6091–249.3963) | 18.3242 (10.1529–38.1843) |
| skim | 34.0833 (32.4228–36.8773) | 1828.1506 (1213.8088–1855.5657) | 89.6686 (41.2116–1027.4056) | 33.7646 (27.9095–72.1390) |
| zod | 18.0747 (16.5110–19.7568) | 316.3595 (197.9526–336.4313) | 80.2726 (25.2046–499.0099) | 34.3245 (16.4057–59.4628) |

The reports do not store byte counts. One extra locked pass used a scratch copy of the harness that logged only the stream lengths before parse.
It counted all 400 captures. Both reports matched run 1 apart from latency.

| Arm | Peak stdout task | Peak stdout (B) | Peak stderr (B) | Cap / peak stdout | Peak time (ms) |
|---|---|---:|---:|---:|---:|
| rg | zod `returns` | 51,297 | 0 | 27.55 | 36.8773 |
| ast-grep | skim `cross_surface` | 127,701 | 0 | 11.07 | 1855.5657 |
| Probe | zod `Params` | 353,288 | 42 | 4.00 | 1027.4056 |
| skim | skim `cross_surface` | 8,326 | 111 | 169.73 | 72.1390 |

On macOS, the 1,413,152 B cap remains four times the largest stream. No macOS run hit the cap or timed out.
Ast-grep on skim `PairEntry` took the longest in the three runs: 1.8555657 s.
The 8 s timeout leaves 6.1444343 s above that peak.

The scope check found zero missing lines in scope and zero extra lines on all 20 rg multi-location tasks in each run.
The native all-sites line recall was 1.0 on 19 tasks. An ignore rule still excludes one `strip_ansi` site that the seen run also missed.
Its native score remains 0.9756. The literal TP-52 check for 1.0 on every native row does not pass.

| Split | Corpus | Query | Run 1 | Run 2 | Run 3 |
|---|---|---|---:|---:|---:|
| Seen | flask | `find_best_app` | 1.0 | 1.0 | 1.0 |
| Seen | flask | `get_debug_flag` | 1.0 | 1.0 | 1.0 |
| Seen | flask | `has_level_handler` | 1.0 | 1.0 | 1.0 |
| Seen | ripgrep | `cmd_exists` | 1.0 | 1.0 | 1.0 |
| Seen | ripgrep | `find_iter_at_in_context` | 1.0 | 1.0 | 1.0 |
| Seen | ripgrep | `has_exceeded_match_limit` | 1.0 | 1.0 | 1.0 |
| Seen | skim | `cache_root_from` | 1.0 | 1.0 | 1.0 |
| Seen | skim | `is_passthrough_mode` | 1.0 | 1.0 | 1.0 |
| Seen | skim | `strip_ansi` | 0.9756 | 0.9756 | 0.9756 |
| Seen | zod | `escapeRegex` | 1.0 | 1.0 | 1.0 |
| Seen | zod | `mergeDefs` | 1.0 | 1.0 | 1.0 |
| Seen | zod | `shallowClone` | 1.0 | 1.0 | 1.0 |
| Held-out | flask | `__repr__` | 1.0 | 1.0 | 1.0 |
| Held-out | flask | `app_template_global` | 1.0 | 1.0 | 1.0 |
| Held-out | ripgrep | `line_ranges` | 1.0 | 1.0 | 1.0 |
| Held-out | ripgrep | `roundtrip_err` | 1.0 | 1.0 | 1.0 |
| Held-out | skim | `has_watch_flag` | 1.0 | 1.0 | 1.0 |
| Held-out | skim | `is_skimmable_file` | 1.0 | 1.0 | 1.0 |
| Held-out | zod | `handleCodecTxResult` | 1.0 | 1.0 | 1.0 |
| Held-out | zod | `uint32` | 1.0 | 1.0 | 1.0 |

| Arm | Error rows per run | Reason |
|---|---:|---|
| rg | 0 | None |
| ast-grep | 0 | None |
| Probe | 1 | `path outside the universe` on ripgrep `Version` |
| skim | 0 | None |

Each arm had 12 held-out lookup, eight multi-location, four clash, and four no-answer trials.
The seen no-answer cells each had 16 trials. The reports contain no `none frozen` cell.

### Post-freeze Linux check

[Run 46833727534](https://github.com/dean0x/skim/actions/runs/46833727534) used `ubuntu-latest` with PR head `d2722bd0`.
The report contains 400 trials: 288 seen and 112 held-out.

| Arm | Peak time (ms) |
|---|---:|
| rg | 16.0966 |
| ast-grep | 2,863.7899 |
| Probe | 1,598.2843 |
| skim | 118.4663 |

Ast-grep reached its peak on skim `read_cache_dir_env`. Thirteen ast-grep trials exceeded 2 s.
Probe on ripgrep `Version` had the only arm error: `path outside the universe`, as on macOS.
No trial timed out or hit the output cap. The artifact does not record peak stream bytes.

The 8 s timeout is 2.79 times the Linux peak and leaves 5.136 s above it.
This run shows headroom, not the fourfold margin that set 8 s from the seen-task peak.
For the Linux check, change a constant only if a run exceeds its bound.
Both constants stay unchanged. If a Linux run reports a timeout row, change the timeout.
