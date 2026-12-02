# Search rivals runbook

Rivals compares five search tools on pinned source files. It uses no model to score results.
The live report is INFO only. It does not replace the [search scoreboard](../README.md) or block a merge.

## Terms

- **Corpus:** A source repository at a commit in [`corpora.toml`](../corpora.toml).
- **Arm:** One tool with a fixed command for each task class.
- **Lookup:** A query for one declaration. The truth includes the declaration range.
- **Multi-location:** A query with several sites. A site is a path and a line number.
- **Clash:** A query with more than one declaration of the same name.
- **No-answer:** A query with no valid site. An empty answer scores separately from recall and precision.
- **Holder:** The innermost declaration that the role oracle lists and that contains a call.
  The name line identifies the declaration. A call outside all such declarations has the holder `module`.
- **Assignment:** The definition site that an arm links to a call in a clash task.
- **Seen and held-out:** Seen tasks reuse golden tasks or come from the new no-answer set.
  All new lookup, multi-location and clash tasks are held out. One new no-answer task per corpus is held out.
  The report shows separate tables. Held-out tasks are public, not secret.

The [selection rules](freeze-transcript.md#selection) fix the draw and holder rule.
They use pinned source and existing golden IDs, not arm output.

## Arm capabilities and order

| Arm | Lookup span | Call holder | Clash assignment | Order |
| --- | --- | --- | --- | --- |
| `skim` | Yes | Yes | Yes, when the result states it | Native |
| `rg` | No | No | No | `--sort=path` |
| `ast-grep` | Yes | No | No | Native |
| `probe` | Yes | No | No | Native for `search`; `rg` path order for clash `grep` |
| `fff` | No | No | No | Native: frecency and git recency rank files, then declarations come first |

The scorer does not infer a capability from a match site. It marks an unsupported measure `NA`.
The fff arm runs lookup and multi-location only. For clash and no-answer, the tables show `not supported`.
Skim can use `[top]` for module scope or a declaration named `top`. The scorer excludes an ambiguous holder from its mean.

The [pin transcript](pins-transcript.md) records the commands and order checks.
Use native order where five trials at the pinned version agree. If native order changes, stop and report the change.
The report run does not repeat a trial to test its order.
The 2,000- and 8,000-token cuts use sums of `cl100k_base` counts for complete stdout lines, with their line endings.
Probe clash uses sorted records with their original bytes. The fff arm counts only the decoded result text, not the JSON-RPC frames.
The counts estimate the context cost.

## Fetch and run locally

Use Linux x86-64 or macOS arm64. On Linux x86-64, the pinned ast-grep binary requires glibc 2.34 or newer.
The pinned Linux fff binary is static and needs no libc loader.
For the comparison tool versions and pins, see [`tools.toml`](tools.toml).
The skim arm uses your release build. It has no entry in `tools.toml`.

Run these commands from the repository root on macOS. On Linux, omit `/usr/bin/caffeinate -is`.
Use a new or empty fetch directory. Do not use tools from `PATH` in its place.

```sh
/usr/bin/caffeinate -is cargo build --release -p rskim
/usr/bin/caffeinate -is cargo build -p rskim-bench --features rivals --bin rivals
/usr/bin/caffeinate -is target/debug/rivals fetch --out target/rivals-tools
/usr/bin/caffeinate -is target/debug/rivals run --skim-bin target/release/skim \
  --data-dir crates/rskim-bench/scoreboard --tools-dir target/rivals-tools --out target/rivals
```

`fetch` installs the four pinned tools for the build target. It checks both the release asset and executable hashes.
`run` checks the installed tools before use. It uses `.bench-corpus/rivals` for corpus clones.
All five arms run by default. For a local subset, add `--arms fff,rg`. Omitted arms show as `not run`.

Read `target/rivals/rivals.md` for the tables and `target/rivals/rivals.json` for the data.
Check the sample count and arm errors before you compare scores. An arm error is not an empty answer.
Exit `0` means that the run wrote a report. Exit `2` means that a harness check failed.
The weekly and manual workflow runs also put the Markdown in the step summary and keep the `rivals-report` artifact for 30 days.

## Update a pin

1. For each supported target, record the release asset SHA-256 and the binary SHA-256.
   For a bare fff executable, use the same SHA-256 in both fields and set `member` to the asset file name.
2. Compare the release asset SHA-256 with the upstream sum. If upstream has no checksum file, record its release asset digest.
3. Record the absence of an upstream sum if neither source supplies one.
4. Update the tool entry in `tools.toml`.
5. Add a new Step 1 transcript to [`pins-transcript.md`](pins-transcript.md) with the hash checks, command checks and order checks.
6. Fetch into a new or empty directory to verify the new pins.

For a corpus pin change, [update the scoreboard pin](../README.md#bumping-a-corpus-pin) and freeze the rivals tasks again.
Use the [selection rules](freeze-transcript.md#selection) at the new pin. Check the sites, spans, holders and golden references.
The offline test checks the task files against the current corpus pins and golden IDs.

For a change to frozen tasks or a corpus pin, do one live check after the hand freeze.
Do this check before merge. Use one of these options:

- From the repository root, run this command under the shared heavy-test lock:

  ```sh
  cargo test -p rskim-bench --features rivals --test rivals real_task_integrity_at_pins -- --ignored
  ```

- Dispatch `rivals.yml` on the PR branch with `gh workflow run rivals.yml --ref <branch>`.
  Wait for the workflow result.

Record the result in the PR. The live check compares the frozen data with the pinned source.
It does not replace the hand read.

## Limits

- The harness redirects `HOME` and the XDG paths to scratch directories. These settings do not restrict filesystem access.
  Arm processes can read and write outside those directories wherever the account that starts the harness has permission.
  For example, they can read and write in the workspace `target` folder if that account has access.
  They can still use the network.
- The weekly job runs four prebuilt tools on the default branch. SHA-256 checks confirm that the assets and executables match the pins.
  The checks do not restrict what the tools can do.
- The fff arm runs `fff-mcp --no-update-check --no-watch` in the clone. It uses no frecency database.
  The arm sends one `grep` call over stdio MCP. It closes stdin after the call reply.
  The query uses a case-sensitive literal substring and `context:0`.
  Lookup uses `definitions_only:true` and gets at most 30 match lines. Multi-location gets at most 200 match lines.
  The arm reads one page and does not follow a cursor.
  If there are no exact results, fff can return references or fuzzy matches. The scorer treats that page as the answer.
- Rivals uses separate cache keys. The weekly job uses the default-branch Actions cache scope.
  The `ci.yml` workflow and the release test job can restore caches from that scope.
  The release build job does not restore a cache.
- Fetch does not support proxy-only networks.
- Skim text output is not a stable contract. A format change can cause arm errors.
- The report covers these tasks and pins only. Do not make a public “best” claim from it.
