# Rivals task freeze transcript

## Selection

This draw uses only the pinned Git objects and the existing golden tables.
It uses no skim, rival, or role-oracle output. It does not change the clones.
The pin and the golden table commit agree for each corpus.

### Rules

- Use ASCII identifiers of 6 to 128 bytes. Exclude identifier tokens from `id` and `query` in every golden table for that corpus.
- For each class, sort candidates by the lowercase SHA-256 of `corpus:name`, with no newline. Take the first candidates that pass.
- A truth declaration is not a variable declarator (const, let or var) inside a block.
- For lookup, take three names with one declaration line each. If all three are functions, replace the third with the first non-function.
- For multi-location, take two names with 5 to 25 whole-word lines and at least one `NAME(` call in source.
- For clash, take one name with at least two declaration lines and a `NAME(` call in source. If none passes, record `none` and `low n`.
- A call line is not a declaration line or a comment. Do not select the same ID for two tasks in one corpus.
- For no-answer, draw two identifiers whose whole-word hits are all comments or docs. Draw from tokens in `//` or `#` comment lines of the declared source types and in `.md` and `.rst` lines.
- Draw two one-letter substitutions of the selected lookup names. Replace one ASCII letter with another of the same case. Require zero whole-word lines.
- Draw one name with a declaration in exactly one other corpus and no whole-word lines in this corpus.
- A new task ID equals its query. Hold out every new lookup, multi-location and clash task. Hold out only the lowest-key no-answer task in each corpus.

**2026-12-02.** The TypeScript prefix also matches an indented `const` inside a block. The new rule states the role oracle's own exclusion for these variables. Apply it by hand to lookup, multi-location and clash truth declarations in every corpus. Do not apply it to no-answer source names, which supply no truth declaration. The 33 frozen skim, ripgrep and Flask names pass: `real_task_integrity_at_pins` checks their truth declarations against the role oracle. Keep those selections. A new draw under these rules gives the same 44 names as the revised selection below.

The golden tables supply 10 seen lookup, 3 seen multi-location and 1 seen clash task per corpus. The draw below adds 11 tasks per corpus. Seven of the 11 are held out per corpus. The four seen no-answer names per corpus are new data for the later freeze, not Step 1 inputs.

### Holder rule

The holder is the innermost enclosing declaration that the role oracle lists as a definition. Use the line of its name identifier, not an attribute or decorator line. A call in a closure in a method takes the method as holder. A call outside all listed declarations takes `module`. For a file with frozen holders, record a holder for every frozen call site in that file.

### Git commands

Use `/usr/bin/git` with `LC_ALL=C`, `GIT_CONFIG_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL=/dev/null` and `GIT_OPTIONAL_LOCKS=0`. `<clone>` is the path to the corpus clone. `PIN` is its commit from `corpora.toml`. Use the same commands for the source corpus of an other-corpus near miss.

```sh
/usr/bin/git -C '<clone>' rev-parse --verify "$PIN^{commit}"
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -nEo -e "$DECL" "$PIN" -- <source pathspecs>
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -nE -e "$COMMENT" "$PIN" -- <source pathspecs>
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -nE -e '[A-Za-z0-9_]{6}' "$PIN" -- '*.md' '*.rst'
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -cwF -e "$NAME" "$PIN" --
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -nwF -e "$NAME" "$PIN" --
/usr/bin/git -C '<clone>' show "$PIN:$PATH_IN_CORPUS"
printf '%s' "$CORPUS:$NAME" | shasum -a 256
```

Sum the `-cwF` counts and check that the sum equals the count of `-nwF` lines. A result of 1 from `git grep` means no match. Other errors stop the draw. Check every selected declaration in the full source line from `git show`. The declaration keyword must name the candidate. Do not count a comment or a string as a declaration. For a zero-hit task, show the source declaration that supplies its name or its original spelling. For a comment or doc task, show all its hit lines instead.

Append the same name part to each declaration prefix: `[[:blank:]]+([A-Za-z_][A-Za-z0-9_]{5,127})([^A-Za-z0-9_]|$)`.

| Language | Source pathspecs | Comment prefix |
|---|---|---|
| Rust | `*.rs` | `^[[:blank:]]*//` |
| Python | `*.py`, `*.pyi` | `^[[:blank:]]*#` |
| TypeScript | `*.ts`, `*.tsx`, `*.mts`, `*.cts` | `^[[:blank:]]*//` |

Rust declaration prefix:

```regex
^[[:blank:]]*(pub(\([^)]*\))?[[:blank:]]+)?((async|unsafe|default|extern([[:blank:]]+"[^"]+")?)[[:blank:]]+)*(const[[:blank:]]+fn|fn|struct|enum|trait|type|const|static([[:blank:]]+mut)?|mod)
```

Python declaration prefix:

```regex
^[[:blank:]]*(async[[:blank:]]+)?(def|class)
```

TypeScript declaration prefix:

```regex
^[[:blank:]]*((export|default|declare|abstract|async)[[:blank:]]+)*(const[[:blank:]]+enum|function\*?|class|interface|type|const|enum)
```

### Candidate log

Each table lists the candidates checked up to the quota for each class. A `Pass; replaces` row records a lookup replacement. Source excerpts omit outer whitespace.

### skim

Pin: `b8a0a79463382347820f1c2572bde37b68e87c76`.

| Class | Candidate | Key prefix | Definition lines | Whole-word lines | Result |
|---|---|---|---:|---:|---|
| lookup | `test_find_subcommand_index_no_global_flags` | `000284b00a03` | 1 | 1 | Pass |
| lookup | `test_has_compound_operators_pipe_ampersand_combo` | `00059c4125d5` | 1 | 1 | Pass |
| lookup | `test_tier1_success` | `00083f93211b` | 1 | 1 | Pass |
| lookup | `remedy_for_git_json_keeps_legacy_hint` | `000e1b861675` | 1 | 1 | Not a non-function replacement |
| lookup | `test_run_streamed_spawned_gh_not_found` | `000e66989f36` | 1 | 1 | Not a non-function replacement |
| lookup | `du_passthrough_tab_and_esc_both_surfaces` | `001136dc2f36` | 1 | 1 | Not a non-function replacement |
| lookup | `cross_surface` | `001acdd29c3b` | 1 | 1 | Pass; replaces `test_tier1_success` (all first three are functions) |
| multi-location | `test_find_subcommand_index_no_global_flags` | `000284b00a03` | 1 | 1 | Task ID already selected |
| multi-location | `test_has_compound_operators_pipe_ampersand_combo` | `00059c4125d5` | 1 | 1 | Task ID already selected |
| multi-location | `test_tier1_success` | `00083f93211b` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `remedy_for_git_json_keeps_legacy_hint` | `000e1b861675` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_run_streamed_spawned_gh_not_found` | `000e66989f36` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `du_passthrough_tab_and_esc_both_surfaces` | `001136dc2f36` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `cross_surface` | `001acdd29c3b` | 1 | 1 | Task ID already selected |
| multi-location | `test_411_markdown_heading_is_type_definition` | `002ec4a735d0` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_cursor_is_skim_entry_positive` | `00302e7be9cd` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_collect_python_multiline_string` | `0030ca5a5670` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `INJECTS` | `00312953f76b` | 3 | 19 | No call line |
| multi-location | `check_pathological_inputs` | `0034eebe8319` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `test_git_commit_safety_predicate` | `00363e77b520` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `UserName` | `00389405ec95` | 2 | 4 | Outside 5 to 25 lines |
| multi-location | `test_default_scan_other_hooks_empty_when_only_skim` | `003954d5ba8e` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `positional_tokens_alpha_beta_have_expected_trigrams` | `0043e769175f` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_gemini_hook_timeout_is_milliseconds` | `00471eb81044` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_x_ray_job_name_not_truncated` | `004747ae6136` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `sidecar` | `00496fa2e4f8` | 1 | 407 | Outside 5 to 25 lines |
| multi-location | `test_show_stats_empty_file` | `004b26a8231c` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_extract_tool_compound_semicolon` | `004b635f9967` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `t19b_remediation_text_conformance` | `00535397fda9` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_csharp_pseudo_preserves_visibility` | `0059d825e8fa` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_supported_languages` | `005b78224334` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_swift_minimal_preserves_triple_slash` | `006f9e2ea654` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `parse_msg_idx_simple_m0` | `00743e6e55e4` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_format_tab_separated_no_fixed_width` | `0074f839018c` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_catch_all_grep_matches_all_flags` | `0077b355bfde` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `compressible_anthropic_body` | `007913b4e1af` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `test_heatmap_diff_path_replaced_by_directory_warns` | `008377fb97ae` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `test_find_skim_section_empty_input` | `0088bb9d0ae0` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `has_watch_flag` | `00a30d22a516` | 1 | 6 | Pass |
| multi-location | `test_tokens_with_max_lines` | `00a42b114fcf` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_c3_stdout_byte_identical_analytics_on_vs_off` | `00aab170b95e` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `COROUTINES_KT` | `00c0f548ec48` | 1 | 4 | Outside 5 to 25 lines |
| multi-location | `matches_function_node` | `00d8976eb6bd` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `test_from_process_passes_session_id` | `00fb5dc1352d` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `cli_ac8_near_duplicate_query_words` | `00fbb95f4943` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `storage_types` | `00fe53002089` | 1 | 15 | No call line |
| multi-location | `test_skim_test_go_real_execution` | `00ff5699a9e1` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `is_skimmable_file` | `01087b10897b` | 1 | 11 | Pass |
| clash | `test_find_subcommand_index_no_global_flags` | `000284b00a03` | 1 | 1 | Task ID already selected |
| clash | `test_has_compound_operators_pipe_ampersand_combo` | `00059c4125d5` | 1 | 1 | Task ID already selected |
| clash | `test_tier1_success` | `00083f93211b` | 1 | 1 | Fewer than two declarations |
| clash | `remedy_for_git_json_keeps_legacy_hint` | `000e1b861675` | 1 | 1 | Fewer than two declarations |
| clash | `test_run_streamed_spawned_gh_not_found` | `000e66989f36` | 1 | 1 | Fewer than two declarations |
| clash | `du_passthrough_tab_and_esc_both_surfaces` | `001136dc2f36` | 1 | 1 | Fewer than two declarations |
| clash | `cross_surface` | `001acdd29c3b` | 1 | 1 | Task ID already selected |
| clash | `test_411_markdown_heading_is_type_definition` | `002ec4a735d0` | 1 | 1 | Fewer than two declarations |
| clash | `test_cursor_is_skim_entry_positive` | `00302e7be9cd` | 1 | 1 | Fewer than two declarations |
| clash | `test_collect_python_multiline_string` | `0030ca5a5670` | 1 | 1 | Fewer than two declarations |
| clash | `INJECTS` | `00312953f76b` | 3 | 19 | No call line |
| clash | `check_pathological_inputs` | `0034eebe8319` | 1 | 2 | Fewer than two declarations |
| clash | `test_git_commit_safety_predicate` | `00363e77b520` | 1 | 1 | Fewer than two declarations |
| clash | `UserName` | `00389405ec95` | 2 | 4 | No call line |
| clash | `test_default_scan_other_hooks_empty_when_only_skim` | `003954d5ba8e` | 1 | 1 | Fewer than two declarations |
| clash | `positional_tokens_alpha_beta_have_expected_trigrams` | `0043e769175f` | 1 | 1 | Fewer than two declarations |
| clash | `test_gemini_hook_timeout_is_milliseconds` | `00471eb81044` | 1 | 1 | Fewer than two declarations |
| clash | `test_x_ray_job_name_not_truncated` | `004747ae6136` | 1 | 1 | Fewer than two declarations |
| clash | `sidecar` | `00496fa2e4f8` | 1 | 407 | Fewer than two declarations |
| clash | `test_show_stats_empty_file` | `004b26a8231c` | 1 | 1 | Fewer than two declarations |
| clash | `test_extract_tool_compound_semicolon` | `004b635f9967` | 1 | 1 | Fewer than two declarations |
| clash | `t19b_remediation_text_conformance` | `00535397fda9` | 1 | 1 | Fewer than two declarations |
| clash | `test_csharp_pseudo_preserves_visibility` | `0059d825e8fa` | 1 | 1 | Fewer than two declarations |
| clash | `test_supported_languages` | `005b78224334` | 1 | 1 | Fewer than two declarations |
| clash | `test_swift_minimal_preserves_triple_slash` | `006f9e2ea654` | 1 | 1 | Fewer than two declarations |
| clash | `parse_msg_idx_simple_m0` | `00743e6e55e4` | 1 | 1 | Fewer than two declarations |
| clash | `test_format_tab_separated_no_fixed_width` | `0074f839018c` | 1 | 1 | Fewer than two declarations |
| clash | `test_catch_all_grep_matches_all_flags` | `0077b355bfde` | 1 | 1 | Fewer than two declarations |
| clash | `compressible_anthropic_body` | `007913b4e1af` | 1 | 3 | Fewer than two declarations |
| clash | `test_heatmap_diff_path_replaced_by_directory_warns` | `008377fb97ae` | 1 | 3 | Fewer than two declarations |
| clash | `test_find_skim_section_empty_input` | `0088bb9d0ae0` | 1 | 1 | Fewer than two declarations |
| clash | `has_watch_flag` | `00a30d22a516` | 1 | 6 | Task ID already selected |
| clash | `test_tokens_with_max_lines` | `00a42b114fcf` | 1 | 1 | Fewer than two declarations |
| clash | `test_c3_stdout_byte_identical_analytics_on_vs_off` | `00aab170b95e` | 1 | 1 | Fewer than two declarations |
| clash | `COROUTINES_KT` | `00c0f548ec48` | 1 | 4 | Fewer than two declarations |
| clash | `matches_function_node` | `00d8976eb6bd` | 1 | 2 | Fewer than two declarations |
| clash | `test_from_process_passes_session_id` | `00fb5dc1352d` | 1 | 1 | Fewer than two declarations |
| clash | `cli_ac8_near_duplicate_query_words` | `00fbb95f4943` | 1 | 1 | Fewer than two declarations |
| clash | `storage_types` | `00fe53002089` | 1 | 15 | Fewer than two declarations |
| clash | `test_skim_test_go_real_execution` | `00ff5699a9e1` | 1 | 1 | Fewer than two declarations |
| clash | `is_skimmable_file` | `01087b10897b` | 1 | 11 | Task ID already selected |
| clash | `SegmentClassification` | `0108cdd09b04` | 1 | 16 | Fewer than two declarations |
| clash | `test_traceback_header_only_input` | `0108f4c1bd95` | 1 | 1 | Fewer than two declarations |
| clash | `test_merge_ranges_three_way_overlap` | `010ddcdcdb3c` | 1 | 1 | Fewer than two declarations |
| clash | `json_includes_per_repo_data` | `01127b2a537c` | 1 | 1 | Fewer than two declarations |
| clash | `test_validate_bounded_arg_valid_value_passes` | `0114e83430b6` | 1 | 1 | Fewer than two declarations |
| clash | `test_all_detection_fixtures` | `0117674ca2ba` | 1 | 1 | Fewer than two declarations |
| clash | `test_hop_by_hop_const_completeness` | `01228ec901c4` | 1 | 1 | Fewer than two declarations |
| clash | `top_risks_usize_max_does_not_overflow` | `0127d5a1ef27` | 1 | 1 | Fewer than two declarations |
| clash | `test_resolve_config_consumed_fields_go_to_window` | `0133a0d4330e` | 1 | 1 | Fewer than two declarations |
| clash | `test_init_updates_stale_hook_version` | `013f9f12a215` | 1 | 1 | Fewer than two declarations |
| clash | `validate_ast_pattern_known_named_ok` | `01448fa206e9` | 1 | 1 | Fewer than two declarations |
| clash | `push_array_field` | `0152005a4f49` | 1 | 3 | Fewer than two declarations |
| clash | `test_parse_flags_short_j_combined_with_query` | `01524ea9eaeb` | 1 | 1 | Fewer than two declarations |
| clash | `test_source_matches_diff_no_newline_marker_skipped` | `0153b471618f` | 1 | 1 | Fewer than two declarations |
| clash | `emit_result` | `01545d3fde08` | 3 | 24 | Pass |
| Comment or doc | `decoding` | `0002306ba22f` | 0 | 5 | Pass |
| Comment or doc | `metacharacters` | `000a37c7fb0e` | 0 | 8 | Pass |
| One-letter variant | `tesa_has_compound_operators_pipe_ampersand_combo` | `001fdef0678f` | 0 | 0 | Pass |
| One-letter variant | `test_find_subcommand_index_no_global_ffags` | `004caa4c07c2` | 0 | 0 | Pass |
| Other corpus | `GlobSetMatchStrategy` | `0013ffd8d127` | 0 | 0 | Pass |

**Drawn names and source checks**

- lookup, held out: `test_find_subcommand_index_no_global_flags` `000284b00a038160ac243598df915b3c56f7e7af1704a4aae74bb1ced3323c12`.
  - `crates/rskim/src/cmd/infra/mod.rs:411`: ` fn test_find_subcommand_index_no_global_flags() { `
- lookup, held out: `test_has_compound_operators_pipe_ampersand_combo` `00059c4125d5eca055f1753e47afbee0cb629d7b5447678a2170993ed265f34c`.
  - `crates/rskim/src/cmd/rewrite/tests.rs:349`: ` fn test_has_compound_operators_pipe_ampersand_combo() { `
- lookup, held out: `cross_surface` `001acdd29c3b924b7ca81701b4287fc7782276906bc2304124545147223907ff`.
  - `crates/rskim/tests/cli_cross_surface_conformance.rs:51`: ` mod cross_surface { `
- multi-location, held out: `has_watch_flag` `00a30d22a5169afcd31ee5f30bbc7bfdc3ebaeb45abf67556e681d22cde51feb`.
  - `crates/rskim/src/cmd/rewrite/indefinite.rs:133`: ` fn has_watch_flag(rest: &[&str]) -> bool { `
  - Call line: `crates/rskim/src/cmd/rewrite/indefinite.rs:85`: ` "tsc" => has_watch_flag(rest), `
- multi-location, held out: `is_skimmable_file` `01087b10897b5fe334584ac16fb811284858dcc61ec192bb746d7977927a5228`.
  - `crates/rskim/src/cmd/discover.rs:296`: ` fn is_skimmable_file(path: &str) -> bool { `
  - Call line: `crates/rskim/src/cmd/discover.rs:199`: ` let could_skim = is_skimmable_file(file_path); `
- clash, held out: `emit_result` `01545d3fde0849342119c7b9170b4655c2ac54ac012b2cbd4576611b44aa716c`.
  - `crates/rskim/src/cmd/log.rs:323`: ` fn emit_result( `
  - `crates/rskim/src/cmd/rewrite/mod.rs:686`: ` fn emit_result( `
  - `crates/rskim/src/cmd/test/pytest.rs:496`: ` fn emit_result( `
  - Call line: `crates/rskim/src/cmd/log.rs:120`: ` let (s, status) = emit_result(&result, &flags)?; `
- No-answer, held out, Comment or doc: `decoding` `0002306ba22f657deae92f262d54d58b37a825dcc4e666f687e8141766f93f19`.
  - `crates/rskim-core/src/transform/mod.rs:203`: ` /// correct and avoids unnecessary UTF-8 decoding overhead. `
  - `crates/rskim-research/src/clone.rs:591`: ` // after URL decoding — reject any embedded slash or backslash. `
  - `crates/rskim-search/src/ast_index/query/mod.rs:10`: `` //!   instead of `file_meta`, decoding only `lang_id` + `node_count` (5 bytes) ``
  - `crates/rskim-search/src/compound/reparse.rs:329`: `` /// uses `let Some(...) else { return false }`. UTF-8 decoding is left to each ``
  - `crates/rskim/src/cmd/stream_pump.rs:38`: ` //! feed, so decoding would only reintroduce defect 3. `
- No-answer, seen, Comment or doc: `metacharacters` `000a37c7fb0eafc558d1e8b16f9323de08702aaf3baed8b8fe94b32b2fc77107`.
  - `CHANGELOG.md:1544`: `` - `is_safe_session_id()` — centralized session ID validation (128-char max, rejects metacharacters) ``
  - `crates/rskim/src/analytics/mod.rs:900`: `` /// including shell metacharacters (`;`, `|`, `$`, spaces, backticks, etc.) ``
  - `crates/rskim/src/analytics/mod.rs:1802`: ` /// F1: shell metacharacters are rejected. `
  - `crates/rskim/src/main.rs:1713`: ` /// F7: unsafe value with shell metacharacters returns None. `
  - `crates/rskim/src/main.rs:2200`: ` /// SKIM_SESSION_ID with shell metacharacters yields None. `
  - `crates/rskim/src/multi.rs:28`: ` /// Glob metacharacters recognised by skim. `
  - `crates/rskim/src/multi.rs:96`: `` /// glob metacharacters ([`GLOB_METACHARACTERS`]), and join them as the root. ``
  - `crates/rskim/src/multi.rs:129`: ` // All segments are static (no glob metacharacters). Treat the `
- No-answer, seen, One-letter variant: `tesa_has_compound_operators_pipe_ampersand_combo` `001fdef0678f4c84a6a956db5e5d6a12ec71f1505baabec0235844063c5449b9`.
  - Source name: `skim:test_has_compound_operators_pipe_ampersand_combo`.
  - `crates/rskim/src/cmd/rewrite/tests.rs:349`: ` fn test_has_compound_operators_pipe_ampersand_combo() { `
- No-answer, seen, One-letter variant: `test_find_subcommand_index_no_global_ffags` `004caa4c07c2724d1d51308046da8c8dd1073e8b41eeb55ed9c28d2fdf29282f`.
  - Source name: `skim:test_find_subcommand_index_no_global_flags`.
  - `crates/rskim/src/cmd/infra/mod.rs:411`: ` fn test_find_subcommand_index_no_global_flags() { `
- No-answer, seen, Other corpus: `GlobSetMatchStrategy` `0013ffd8d127f21f1cb6d42887fe694dd50f048a02ea9e6066e0cb4f3a90b5f6`.
  - Source name: `ripgrep:GlobSetMatchStrategy`.
  - `crates/globset/src/lib.rs:654`: ` enum GlobSetMatchStrategy { `

### ripgrep

Pin: `4519153e5e461527f4bca45b042fff45c4ec6fb9`.

| Class | Candidate | Key prefix | Definition lines | Whole-word lines | Result |
|---|---|---|---:|---:|---|
| lookup | `context_sherlock_invert1` | `00095e7365a9` | 1 | 1 | Pass |
| lookup | `human_readable_usize` | `000c2209163a` | 1 | 3 | Pass |
| lookup | `write_colored_line` | `0069396ad39b` | 1 | 4 | Pass |
| lookup | `regression_after_context_with_match` | `0075ed4f547b` | 1 | 1 | Not a non-function replacement |
| lookup | `context_break_multiple_heading` | `0093844e5888` | 1 | 1 | Not a non-function replacement |
| lookup | `WalkEvent` | `0136221dc33e` | 1 | 10 | Pass; replaces `write_colored_line` (all first three are functions) |
| multi-location | `context_sherlock_invert1` | `00095e7365a9` | 1 | 1 | Task ID already selected |
| multi-location | `human_readable_usize` | `000c2209163a` | 1 | 3 | Task ID already selected |
| multi-location | `write_colored_line` | `0069396ad39b` | 1 | 4 | Outside 5 to 25 lines |
| multi-location | `regression_after_context_with_match` | `0075ed4f547b` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `context_break_multiple_heading` | `0093844e5888` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `WalkEvent` | `0136221dc33e` | 1 | 10 | Task ID already selected |
| multi-location | `IGNORE_MESSAGES` | `0177385fab03` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `roundtrip_err` | `01978b2db165` | 1 | 10 | Pass |
| multi-location | `line_ranges` | `01dc7f89b371` | 1 | 6 | Pass |
| clash | `context_sherlock_invert1` | `00095e7365a9` | 1 | 1 | Task ID already selected |
| clash | `human_readable_usize` | `000c2209163a` | 1 | 3 | Task ID already selected |
| clash | `write_colored_line` | `0069396ad39b` | 1 | 4 | Fewer than two declarations |
| clash | `regression_after_context_with_match` | `0075ed4f547b` | 1 | 1 | Fewer than two declarations |
| clash | `context_break_multiple_heading` | `0093844e5888` | 1 | 1 | Fewer than two declarations |
| clash | `WalkEvent` | `0136221dc33e` | 1 | 10 | Task ID already selected |
| clash | `IGNORE_MESSAGES` | `0177385fab03` | 1 | 3 | Fewer than two declarations |
| clash | `roundtrip_err` | `01978b2db165` | 1 | 10 | Task ID already selected |
| clash | `line_ranges` | `01dc7f89b371` | 1 | 6 | Task ID already selected |
| clash | `suggest_multiline` | `0203b2bb2e90` | 1 | 2 | Fewer than two declarations |
| clash | `called` | `0248b481db08` | 1 | 76 | Fewer than two declarations |
| clash | `suffix_g` | `026c2ccd1851` | 1 | 1 | Fewer than two declarations |
| clash | `quiet_with_stats` | `027422c1d055` | 1 | 1 | Fewer than two declarations |
| clash | `test_type_clear` | `02b805d42fe0` | 1 | 1 | Fewer than two declarations |
| clash | `line_number1` | `02d89cb8f3d3` | 1 | 1 | Fewer than two declarations |
| clash | `DirEntryRaw` | `0322e0de5b32` | 1 | 22 | Fewer than two declarations |
| clash | `roundtrip_crlf` | `037732296de8` | 1 | 4 | Fewer than two declarations |
| clash | `file_type` | `03cd55c1e3ff` | 3 | 22 | Pass |
| Comment or doc | `address` | `0004c556c8b8` | 0 | 1 | Pass |
| Comment or doc | `bigger` | `00068afa0fae` | 0 | 8 | Has a hit outside comments or docs |
| Comment or doc | `contained` | `002537dff4ad` | 0 | 11 | Has a hit outside comments or docs |
| Comment or doc | `simply` | `00737b9d36b1` | 0 | 29 | Has a hit outside comments or docs |
| Comment or doc | `status` | `0074ed246d23` | 0 | 65 | Has a hit outside comments or docs |
| Comment or doc | `Prints` | `00cd960fbed0` | 0 | 3 | Has a hit outside comments or docs |
| Comment or doc | `popular` | `00fe41323904` | 0 | 4 | Pass |
| One-letter variant | `context_sherlock_inveat1` | `00188779bd5d` | 0 | 0 | Pass |
| One-letter variant | `human_rradable_usize` | `004292e645a6` | 0 | 0 | Pass |
| Other corpus | `test_install_regex_parse` | `0014e93f8b8f` | 0 | 0 | Pass |

**Drawn names and source checks**

- lookup, held out: `context_sherlock_invert1` `00095e7365a949acd0c4ff1b35d7c48112d24d9c519664015346bfbca84f4d31`.
  - `crates/searcher/src/searcher/glue.rs:877`: ` fn context_sherlock_invert1() { `
- lookup, held out: `human_readable_usize` `000c2209163a933071f7688cafd0fd845ebe86b171ad546bb79c2e533e6db102`.
  - `crates/core/flags/defs.rs:7606`: ` pub(super) fn human_readable_usize(v: &OsStr) -> anyhow::Result<usize> { `
- lookup, held out: `WalkEvent` `0136221dc33eb94f7ae7edabcb25d51355a2fd6435856eb3e9c196be2ab3a582`.
  - `crates/ignore/src/walk.rs:1180`: ` enum WalkEvent { `
- multi-location, held out: `roundtrip_err` `01978b2db16537a7bd1be6ef8e308c5be5302dd0c6f13eab9bdeb6ac4d200f68`.
  - `crates/regex/src/strip.rs:136`: ` fn roundtrip_err(pattern: &str, byte: u8) -> Result<String, Error> { `
  - Call line: `crates/regex/src/strip.rs:160`: ` assert!(roundtrip_err(r"\n", b'\n').is_err()); `
- multi-location, held out: `line_ranges` `01dc7f89b3715045367312f3ededc62bd31a93ce35ce5b526494d030ee4269cc`.
  - `crates/searcher/src/lines.rs:225`: ` fn line_ranges(text: &str) -> Vec<std::ops::Range<usize>> { `
  - Call line: `crates/searcher/src/lines.rs:253`: ` let lines = line_ranges(t); `
- clash, held out: `file_type` `03cd55c1e3ff4d8888e1a648f8d79b621462f7a1a3fbb339a1c418f229a160b1`.
  - `crates/ignore/src/walk.rs:67`: ` pub fn file_type(&self) -> Option<FileType> { `
  - `crates/ignore/src/walk.rs:188`: ` fn file_type(&self) -> Option<FileType> { `
  - `crates/ignore/src/walk.rs:305`: ` fn file_type(&self) -> FileType { `
  - Call line: `crates/cli/src/lib.rs:204`: ` let ft = md.file_type(); `
- No-answer, held out, Comment or doc: `address` `0004c556c8b84391bedecca9ffa3d48064a10200cda298704864267789a5d2dc`.
  - `README.md:531`: ` The contact page has my email address and PGP public key if you wish to send an `
- No-answer, seen, Comment or doc: `popular` `00fe41323904558458b26689f3f2eee23fbdc38691c0617858cefc13514bf97d`.
  - `CHANGELOG.md:1073`: ` This is a new minor version release of ripgrep that satisfies several popular `
  - `GUIDE.md:639`: ` the most popular encodings likely consist of ASCII, latin1 or UTF-8. As `
  - `README.md:9`: ` other popular search tools like The Silver Searcher, ack and grep. `
  - `crates/ignore/src/default_types.rs:3`: ` /// limited to reasonably popular open formats. For other cases, you can add `
- No-answer, seen, One-letter variant: `context_sherlock_inveat1` `00188779bd5d6c27ee4c36544db70578be3b236200decda4345d05fe45cb2dad`.
  - Source name: `ripgrep:context_sherlock_invert1`.
  - `crates/searcher/src/searcher/glue.rs:877`: ` fn context_sherlock_invert1() { `
- No-answer, seen, One-letter variant: `human_rradable_usize` `004292e645a6c53938e75b472396eb5bf75f4424af58fc5e1ee2712fd03df751`.
  - Source name: `ripgrep:human_readable_usize`.
  - `crates/core/flags/defs.rs:7606`: ` pub(super) fn human_readable_usize(v: &OsStr) -> anyhow::Result<usize> { `
- No-answer, seen, Other corpus: `test_install_regex_parse` `0014e93f8b8f5baa7ee90d4ceedf58c836ffc5450c9600d3f5be52e4b48d9f59`.
  - Source name: `skim:test_install_regex_parse`.
  - `crates/rskim/src/cmd/pkg/npm/install.rs:180`: ` fn test_install_regex_parse() { `
  - `crates/rskim/src/cmd/pkg/pip.rs:351`: ` fn test_install_regex_parse() { `
  - `crates/rskim/src/cmd/pkg/pnpm.rs:344`: ` fn test_install_regex_parse() { `

### flask

Pin: `7374c85ddefc3f4b177a698ab9f0cbb6a5c0b392`.

| Class | Candidate | Key prefix | Definition lines | Whole-word lines | Result |
|---|---|---|---:|---:|---|
| lookup | `ProxyMixin` | `000985355ae2` | 1 | 6 | Pass |
| lookup | `redirect` | `00b32c808ebe` | 3 | 95 | Not one declaration |
| lookup | `from_bad_wsgi` | `0127e3d99b6f` | 1 | 1 | Pass |
| lookup | `test_subdomain_matching_with_ports` | `0149e19d0a5c` | 1 | 1 | Pass |
| multi-location | `ProxyMixin` | `000985355ae2` | 1 | 6 | Task ID already selected |
| multi-location | `redirect` | `00b32c808ebe` | 3 | 95 | Outside 5 to 25 lines |
| multi-location | `from_bad_wsgi` | `0127e3d99b6f` | 1 | 1 | Task ID already selected |
| multi-location | `test_subdomain_matching_with_ports` | `0149e19d0a5c` | 1 | 1 | Task ID already selected |
| multi-location | `test_custom_tag` | `016d39a4c04a` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `boolean_4` | `01c9ab7a398f` | 2 | 4 | Outside 5 to 25 lines |
| multi-location | `test_exists_required` | `02136b95a68d` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `leak_detector` | `022d0d0b867e` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_url_mapping` | `024ebb41bb38` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_register_validate_input` | `0286b8c540a3` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `test_appcontext_tearing_down_signal` | `02a034024c47` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `_dump_loader_info` | `035cd33ee224` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `get_cookie_path` | `038654847c77` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `test_trapping_of_all_http_exceptions` | `038c81464954` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `MyException` | `03cac7f00c0e` | 1 | 4 | Outside 5 to 25 lines |
| multi-location | `child_no` | `0428c254a1a8` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `from_list` | `045d2291902d` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `app_exception_handler` | `04630ee0503a` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_environ_base_modified` | `04f41f818f06` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_basic_url_generation` | `04f4661b6c49` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `My900Error` | `04f9eda2feed` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `test_jsonify_no_prettyprint` | `0514de27d3f9` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_blueprint_specific_error_handling` | `05155b038933` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_template_loader_debugging` | `06dd97077508` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `hello_bytes` | `06de246fe405` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_jsonify_dicts` | `07c95dbd2823` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `vary_cookie_header_set` | `07ee7a9c4e3f` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_route_decorator_custom_endpoint_with_dots` | `081030fafbea` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `request_teardown` | `081f172e3422` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `my_reverse_2` | `08809470bf97` | 2 | 8 | No call line |
| multi-location | `_reset_os_environ` | `08da9063a2ef` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `post_json` | `0915d5992e5b` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `make_setup_state` | `0917a2874394` | 1 | 4 | Outside 5 to 25 lines |
| multi-location | `new_function` | `09bdfec266fb` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `before_request` | `09e36e2399aa` | 3 | 43 | Outside 5 to 25 lines |
| multi-location | `do_set` | `0a5bf6063f86` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `get_session` | `0aae554547ab` | 2 | 2 | Outside 5 to 25 lines |
| multi-location | `object_hook` | `0b5414f81a25` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `MyView` | `0bad41bb953e` | 1 | 5 | No call line |
| multi-location | `custom_exception_handler` | `0bc3ee2e33bf` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `finish2` | `0bef458912e1` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_max_cookie_size` | `0c0d4321dbee` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_template_rendered` | `0c3ccacb516b` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_app_request_processing` | `0cf28fee8122` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `load_user` | `0d1dd49a27a5` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `internal_server_error` | `0d34d2d09bd3` | 3 | 8 | No call line |
| multi-location | `app_template_global` | `0d61e778dfa0` | 3 | 8 | Pass |
| multi-location | `test_appgroup_app_context` | `0e952d10cb17` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_json_decimal` | `0f685ae4eb1c` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `from_text_status` | `0f7746197cf2` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `_get_source_explained` | `10471f3c014d` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `test_blueprint_prefix_slash` | `105c36ba8de9` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_static_url_path_with_ending_slash` | `1189566a6ea7` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_jsonify_arrays` | `11c31edf05c1` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `return_kwargs` | `11f2793f772d` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `GetView` | `12e5333fac0a` | 2 | 4 | Outside 5 to 25 lines |
| multi-location | `TagDateTime` | `137082b5c585` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `do_abort` | `13a599965768` | 2 | 2 | Outside 5 to 25 lines |
| multi-location | `auto_find_instance_path` | `1476b6ba50cf` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `test_server_name_matching` | `14913daba96e` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `app_before1` | `149ee5195a08` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_nosubdomain` | `14aa0a9d37f5` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `dotenv_not_available` | `14b52cf828e4` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `test_method_route_no_methods` | `15ccc8ded908` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `handle_my_exception` | `1668203837d1` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `from_blueprint` | `178c83056d0d` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `tuple_status` | `17fe5a9b57ed` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `return_array` | `188dfa5beb34` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_unique_blueprint_names` | `18b83a2b4201` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `streamed_response` | `197054c60f76` | 2 | 3 | Outside 5 to 25 lines |
| multi-location | `test_custom_jinja_env` | `19d3371a98b2` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `after_app_request` | `1a21e59a9a24` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `test_template_test_with_template` | `1a900712e1c1` | 2 | 2 | Outside 5 to 25 lines |
| multi-location | `teardown_async` | `1a93fe8da20a` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `test_config_from_object` | `1ab7e70e46db` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `make_shell_context` | `1b3326c3d253` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `send_file` | `1c2c0aa41623` | 1 | 42 | Outside 5 to 25 lines |
| multi-location | `test_inject_blueprint_url_defaults` | `1c30db873db2` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `action` | `1c6ccdca2184` | 1 | 20 | No call line |
| multi-location | `test_routing_redirect_debugging` | `1c82834c6178` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `__repr__` | `1c854e2203bc` | 4 | 9 | Pass |
| clash | `ProxyMixin` | `000985355ae2` | 1 | 6 | Task ID already selected |
| clash | `redirect` | `00b32c808ebe` | 3 | 95 | Pass |
| Comment or doc | `captures` | `000177f51410` | 0 | 3 | Pass |
| Comment or doc | `wtforms` | `003123bcf7ee` | 0 | 6 | Has a hit outside comments or docs |
| Comment or doc | `quickly` | `005bf68e66d4` | 0 | 5 | Pass |
| One-letter variant | `test_subdomain_matthing_with_ports` | `00032d64fce9` | 0 | 0 | Pass |
| One-letter variant | `ProxyQixin` | `000d7ba1f84d` | 0 | 0 | Pass |
| Other corpus | `keyValidator` | `00021df12dc9` | 0 | 0 | Pass |

**Drawn names and source checks**

- lookup, held out: `ProxyMixin` `000985355ae2102badabd3b995451a2e492ce43055f2fb8ed69b48efabee5999`.
  - `src/flask/globals.py:17`: ` class ProxyMixin(t.Protocol[T]): `
- lookup, held out: `from_bad_wsgi` `0127e3d99b6fe14c4ca670e90e396fd6d58e2cf973a1ddb3fe9d3155c77c5af0`.
  - `tests/test_basic.py:1256`: ` def from_bad_wsgi(): `
- lookup, held out: `test_subdomain_matching_with_ports` `0149e19d0a5c71f76ae99c33882cbef2fd3d51b8d1f3e1e97da55880f104f293`.
  - `tests/test_basic.py:1813`: ` def test_subdomain_matching_with_ports(): `
- multi-location, held out: `app_template_global` `0d61e778dfa0f890c59ad767bc565a5a22540b2cfa56777b9d6bca938f2bf6fc`.
  - `src/flask/sansio/blueprints.py:556`: ` def app_template_global(self, name: T_template_global) -> T_template_global: ... `
  - `src/flask/sansio/blueprints.py:558`: ` def app_template_global( `
  - `src/flask/sansio/blueprints.py:562`: ` def app_template_global( `
  - Call line: `tests/test_blueprints.py:717`: ` @bp.app_template_global() `
- multi-location, held out: `__repr__` `1c854e2203bc34611d2fee3a5574e61c324f4ac30ef42999d186f4609d7c3f3c`.
  - `src/flask/config.py:366`: ` def __repr__(self) -> str: `
  - `src/flask/ctx.py:111`: ` def __repr__(self) -> str: `
  - `src/flask/ctx.py:518`: ` def __repr__(self) -> str: `
  - `src/flask/sansio/scaffold.py:217`: ` def __repr__(self) -> str: `
  - Call line: `src/flask/config.py:367`: ` return f"<{type(self).__name__} {dict.__repr__(self)}>" `
- clash, held out: `redirect` `00b32c808ebebe13c69790747fe75cd3247e4d82cd51ac2608afe3f6644dfb17`.
  - `src/flask/helpers.py:254`: ` def redirect( `
  - `src/flask/sansio/app.py:939`: ` def redirect(self, location: str, code: int = 303) -> BaseResponse: `
  - `tests/test_helpers.py:171`: ` def redirect(location, code=302): `
  - Call line: `examples/tutorial/flaskr/auth.py:25`: ` return redirect(url_for("auth.login")) `
- No-answer, held out, Comment or doc: `captures` `000177f514102ec925ff6cd30c3997794806aa99cf22192df812f603e35decb5`.
  - `docs/errorhandling.rst:40`: ` aggregates duplicate errors, captures the full stack trace and local `
  - `docs/testing.rst:250`: `` isolation and captures the output in a :class:`~click.testing.Result` ``
  - `src/flask/helpers.py:143`: ` # Execute the generator to the sentinel value. This captures the current `
- No-answer, seen, Comment or doc: `quickly` `005bf68e66d4ddb4e5fab0ac96766a6560339e7760cd7d74e69cc84bb0f276bf`.
  - `docs/blueprints.rst:185`: ` To quickly open sources from this folder you can use the `
  - `docs/config.rst:747`: ` development and deployment much easier because you can quickly and `
  - `docs/patterns/sqlalchemy.rst:18`: ` if you want to get started quickly. `
  - `docs/patterns/wtforms.rst:5`: ` quickly becomes very hard to read.  There are libraries out there designed `
  - `docs/quickstart.rst:767`: ` generator. Use the following command to quickly generate a value for `
- No-answer, seen, One-letter variant: `test_subdomain_matthing_with_ports` `00032d64fce9f79403e2f6abb175834bf736abab2ceacb4bc197a3e7215f76c3`.
  - Source name: `flask:test_subdomain_matching_with_ports`.
  - `tests/test_basic.py:1813`: ` def test_subdomain_matching_with_ports(): `
- No-answer, seen, One-letter variant: `ProxyQixin` `000d7ba1f84d51270b77ce16970f49e5daaf81cb4f343819ff2da155f0964006`.
  - Source name: `flask:ProxyMixin`.
  - `src/flask/globals.py:17`: ` class ProxyMixin(t.Protocol[T]): `
- No-answer, seen, Other corpus: `keyValidator` `00021df12dc98eb08fd3dc9adb46d1a4f872da42bd6982704cce9a661b5808e2`.
  - Source name: `zod:keyValidator`.
  - `packages/zod/src/v3/types.ts:2500`: ` const keyValidator = shape[key]!; `

### zod

Pin: `bbc68f990c7e6a5e3f506c56fb04bd0279b9c9b5`.

| Class | Candidate | Key prefix | Prefix lines | Whole-word lines | Result |
|---|---|---|---:|---:|---|
| lookup | `invalidFormatEndsWith` | `0074a6cb7482` | 1 | 3 | Only a block-local variable |
| lookup | `ZodMiniGUID` | `00d62bc5bca7` | 2 | 6 | Not one declaration |
| lookup | `merged` | `012036b131a1` | 4 | 35 | Only block-local variables |
| lookup | `ZodMiniIPv4` | `01517de32e82` | 2 | 6 | Not one declaration |
| lookup | `validatedFunction` | `0196c24c19f5` | 4 | 8 | Only block-local variables |
| lookup | `finalized` | `019c85c9c7d3` | 1 | 3 | Only a block-local variable |
| lookup | `fruitEnum` | `01c75bae015a` | 12 | 45 | Not one declaration |
| lookup | `InnerTypeOfFunction` | `01d4c740c618` | 1 | 4 | Pass |
| lookup | `FirstSchema` | `022edb118982` | 1 | 2 | Only a block-local variable |
| lookup | `starsMap` | `0241d7fe399b` | 1 | 3 | Only a block-local variable |
| lookup | `dashMac` | `0242bea8f5e5` | 1 | 5 | Only a block-local variable |
| lookup | `SafeExtendShape` | `025cf79a273f` | 2 | 4 | Not one declaration |
| lookup | `BaseError` | `02a4d5cb1bda` | 1 | 12 | Only a block-local variable |
| lookup | `ConversionContext` | `02a840a43f48` | 1 | 5 | Pass |
| lookup | `NullSchema` | `02c62016ff8d` | 1 | 2 | Pass |
| multi-location | `invalidFormatEndsWith` | `0074a6cb7482` | 1 | 3 | Only a block-local variable |
| multi-location | `ZodMiniGUID` | `00d62bc5bca7` | 2 | 6 | No call line |
| multi-location | `merged` | `012036b131a1` | 4 | 35 | Only block-local variables |
| multi-location | `ZodMiniIPv4` | `01517de32e82` | 2 | 6 | No call line |
| multi-location | `validatedFunction` | `0196c24c19f5` | 4 | 8 | Only block-local variables |
| multi-location | `finalized` | `019c85c9c7d3` | 1 | 3 | Only a block-local variable |
| multi-location | `fruitEnum` | `01c75bae015a` | 12 | 45 | Outside 5 to 25 lines |
| multi-location | `InnerTypeOfFunction` | `01d4c740c618` | 1 | 4 | Task ID already selected |
| multi-location | `FirstSchema` | `022edb118982` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `starsMap` | `0241d7fe399b` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `dashMac` | `0242bea8f5e5` | 1 | 5 | No call line |
| multi-location | `SafeExtendShape` | `025cf79a273f` | 2 | 4 | Outside 5 to 25 lines |
| multi-location | `BaseError` | `02a4d5cb1bda` | 1 | 12 | No call line |
| multi-location | `ConversionContext` | `02a840a43f48` | 1 | 5 | Task ID already selected |
| multi-location | `NullSchema` | `02c62016ff8d` | 1 | 2 | Task ID already selected |
| multi-location | `invalidFuncInstance` | `02dd697b9fb1` | 2 | 4 | Only block-local variables |
| multi-location | `invalidFormatStartsWith` | `03153209d875` | 2 | 6 | No call line |
| multi-location | `error2` | `03b3c28abcc6` | 1 | 7 | No call line |
| multi-location | `invalidHttpResult` | `043de95361c7` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `Category` | `043ef9ee88d4` | 17 | 91 | Outside 5 to 25 lines |
| multi-location | `returnResult` | `043f43760edb` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `getTabValue` | `048822744ee6` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `preserveUrl` | `04f9baa01adf` | 1 | 4 | Outside 5 to 25 lines |
| multi-location | `Strings` | `05101ed7749e` | 5 | 21 | No call line |
| multi-location | `myType` | `052555818058` | 6 | 10 | No call line |
| multi-location | `cleanEnum` | `05496aa67fd5` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `MySchema` | `056b0b419d95` | 3 | 10 | No call line |
| multi-location | `NodeBase` | `05adcfc1cb60` | 1 | 9 | No call line |
| multi-location | `browserEmail` | `05bed38371bc` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `handleExclusiveUnionResults` | `05c36a15e20f` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `zodToXConverters` | `05c96adc6f44` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `valDecCount` | `05df46c64b8c` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `validCidrs` | `062e2435f7ef` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `unionType` | `06351acef5e4` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `parseStr` | `06476b9e827c` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `numberSuite` | `0651435f545e` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `ZodNativeEnumDef` | `067933d92687` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `stringSchemaOptional` | `06aa33b19fa9` | 2 | 4 | Outside 5 to 25 lines |
| multi-location | `neverType` | `06aa3cbe98f2` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `element` | `06c1dd650d4d` | 1 | 97 | Outside 5 to 25 lines |
| multi-location | `_isoDuration` | `06d435ed6344` | 1 | 4 | Outside 5 to 25 lines |
| multi-location | `IsProp` | `06d6b0071e23` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `_nonpositive` | `06f9ccc02837` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `Author` | `071469402a77` | 2 | 4 | Outside 5 to 25 lines |
| multi-location | `probeArgs` | `071d6850f07f` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `wrapper` | `073d37a003a7` | 2 | 16 | No call line |
| multi-location | `foodsError` | `07409406ab13` | 2 | 5 | No call line |
| multi-location | `makeReturnsIssue` | `07589a2c4f62` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `ZodMiniString` | `078cefa457ea` | 2 | 19 | No call line |
| multi-location | `partialed` | `07aa3e85f70c` | 2 | 3 | Outside 5 to 25 lines |
| multi-location | `_super` | `07de302a8641` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `values` | `07e183372952` | 6 | 404 | Outside 5 to 25 lines |
| multi-location | `nextLen` | `07f9e9c1b009` | 2 | 4 | Outside 5 to 25 lines |
| multi-location | `ValidationErrors` | `081dbe171414` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `lazyProcessor` | `0851e2512862` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `outerSchema` | `08ae51884a97` | 2 | 4 | Outside 5 to 25 lines |
| multi-location | `ZodUnion` | `08fbc930dc6a` | 3 | 55 | Outside 5 to 25 lines |
| multi-location | `fullIssue` | `090b3790c4cc` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `jwtWithAlg` | `0940a23df517` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `ZodCIDRv6` | `0940b9dee999` | 2 | 20 | No call line |
| multi-location | `OmitIndexSignature` | `094f3b3679ef` | 1 | 4 | Outside 5 to 25 lines |
| multi-location | `transform` | `096249a0ac10` | 2 | 409 | Outside 5 to 25 lines |
| multi-location | `_union` | `09a0e3a8e56a` | 1 | 1 | Outside 5 to 25 lines |
| multi-location | `pickKeys` | `09a3fb70b158` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `Whatever` | `0a40e711cf22` | 1 | 4 | Outside 5 to 25 lines |
| multi-location | `literalTrue` | `0a4c59a93f84` | 2 | 6 | No call line |
| multi-location | `stepPointOne` | `0a9e514bf6cd` | 1 | 6 | No call line |
| multi-location | `aOrder` | `0aac68208dd8` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `NodeTwo` | `0ab59e253ab5` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `invalidFormatUrl` | `0ae78a9bb647` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `jwtRegex` | `0b1377618474` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `ZodPromiseDef` | `0b1ef19d585b` | 1 | 5 | No call line |
| multi-location | `objectOutputType` | `0b3b42d56e87` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `searchParams` | `0b3b98d69238` | 1 | 10 | No call line |
| multi-location | `CopyMarkdownButtonProps` | `0b4734eab8c0` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `validEmails` | `0b625b98cd23` | 2 | 4 | Outside 5 to 25 lines |
| multi-location | `urlCodec` | `0b65e16a1f19` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `validEncode` | `0b751e985583` | 2 | 4 | Outside 5 to 25 lines |
| multi-location | `literalType` | `0bb090c7fde4` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `multipleInSame` | `0bd3a482cee6` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `ZodNonOptional` | `0be969de5039` | 2 | 43 | Outside 5 to 25 lines |
| multi-location | `zodMiniTab` | `0bee8d28bf0b` | 1 | 7 | No call line |
| multi-location | `FeatureData` | `0c2b25373430` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `ZodMiniBase64URL` | `0c2b7e4a8f8f` | 2 | 6 | No call line |
| multi-location | `option` | `0c2e8155d432` | 1 | 70 | Outside 5 to 25 lines |
| multi-location | `handleCodecTxResult` | `0c38d7271181` | 1 | 5 | Pass |
| multi-location | `ArmenianSizable` | `0c48f2939f9c` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `zodUtilities` | `0cbd77856674` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `readonlyArray` | `0d03ffa4a31b` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `invalidIPs` | `0d5585cc5f79` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `result4` | `0d6185eb3b4d` | 6 | 18 | Only block-local variables |
| multi-location | `cloned` | `0de74331f8b2` | 1 | 5 | Only a block-local variable |
| multi-location | `randomString` | `0e0342b316cb` | 2 | 44 | Outside 5 to 25 lines |
| multi-location | `readonlyProcessor` | `0e0e6133dbd0` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `UnknownKeysParam` | `0e4007f88598` | 1 | 8 | No call line |
| multi-location | `processError` | `0e61d5be31c2` | 3 | 15 | Only block-local variables |
| multi-location | `sizing` | `0e777cecbeae` | 100 | 316 | Outside 5 to 25 lines |
| multi-location | `maxCheck` | `0e7b566c8487` | 3 | 15 | No call line |
| multi-location | `sizeZeroResult` | `0e913b5698a0` | 3 | 6 | Only block-local variables |
| multi-location | `decodedHttp` | `0e99c2270af4` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `jsrJson` | `0ee56a5aabaf` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `result3` | `0f1217791370` | 6 | 14 | Only block-local variables |
| multi-location | `coerce` | `0f52c31256ba` | 1 | 165 | Outside 5 to 25 lines |
| multi-location | `ZodMiniObject` | `0f53775c066c` | 2 | 34 | Outside 5 to 25 lines |
| multi-location | `payloadBase64` | `0fc46763a969` | 2 | 4 | Outside 5 to 25 lines |
| multi-location | `coreMetadataKeys` | `0fe9e3d4a752` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `_parse` | `107e7ecca7d5` | 1 | 67 | Outside 5 to 25 lines |
| multi-location | `_issue` | `10b98a9e187f` | 52 | 350 | Outside 5 to 25 lines |
| multi-location | `ZodArrayDef` | `10c0945f9e33` | 1 | 5 | No call line |
| multi-location | `caseInsensitive` | `10d508dd295e` | 2 | 4 | Outside 5 to 25 lines |
| multi-location | `JSONSchemaGeneratorConstructorParams` | `10dc37447d1c` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `SchemaPart` | `10ee9492c61e` | 1 | 2 | Outside 5 to 25 lines |
| multi-location | `commentEnd` | `112096e2ae89` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `AgeInput1` | `1121392c6fe9` | 1 | 3 | Outside 5 to 25 lines |
| multi-location | `JSONType` | `1127c265feb2` | 1 | 9 | No call line |
| multi-location | `shallow` | `112a5d20e84a` | 6 | 32 | Outside 5 to 25 lines |
| multi-location | `uint32` | `113af8d24880` | 2 | 11 | Pass |
| clash | `invalidFormatEndsWith` | `0074a6cb7482` | 1 | 3 | Only a block-local variable |
| clash | `ZodMiniGUID` | `00d62bc5bca7` | 2 | 6 | No call line |
| clash | `merged` | `012036b131a1` | 4 | 35 | Only block-local variables |
| clash | `ZodMiniIPv4` | `01517de32e82` | 2 | 6 | No call line |
| clash | `validatedFunction` | `0196c24c19f5` | 4 | 8 | Only block-local variables |
| clash | `finalized` | `019c85c9c7d3` | 1 | 3 | Only a block-local variable |
| clash | `fruitEnum` | `01c75bae015a` | 12 | 45 | No call line |
| clash | `InnerTypeOfFunction` | `01d4c740c618` | 1 | 4 | Task ID already selected |
| clash | `FirstSchema` | `022edb118982` | 1 | 2 | Fewer than two declarations |
| clash | `starsMap` | `0241d7fe399b` | 1 | 3 | Fewer than two declarations |
| clash | `dashMac` | `0242bea8f5e5` | 1 | 5 | Fewer than two declarations |
| clash | `SafeExtendShape` | `025cf79a273f` | 2 | 4 | No call line |
| clash | `BaseError` | `02a4d5cb1bda` | 1 | 12 | Fewer than two declarations |
| clash | `ConversionContext` | `02a840a43f48` | 1 | 5 | Task ID already selected |
| clash | `NullSchema` | `02c62016ff8d` | 1 | 2 | Task ID already selected |
| clash | `invalidFuncInstance` | `02dd697b9fb1` | 2 | 4 | Only block-local variables |
| clash | `invalidFormatStartsWith` | `03153209d875` | 2 | 6 | Only block-local variables |
| clash | `error2` | `03b3c28abcc6` | 1 | 7 | Fewer than two declarations |
| clash | `invalidHttpResult` | `043de95361c7` | 1 | 2 | Fewer than two declarations |
| clash | `Category` | `043ef9ee88d4` | 17 | 91 | No call line |
| clash | `returnResult` | `043f43760edb` | 1 | 2 | Fewer than two declarations |
| clash | `getTabValue` | `048822744ee6` | 1 | 2 | Fewer than two declarations |
| clash | `preserveUrl` | `04f9baa01adf` | 1 | 4 | Fewer than two declarations |
| clash | `Strings` | `05101ed7749e` | 5 | 21 | Only block-local variables |
| clash | `myType` | `052555818058` | 6 | 10 | No call line |
| clash | `cleanEnum` | `05496aa67fd5` | 1 | 1 | Fewer than two declarations |
| clash | `MySchema` | `056b0b419d95` | 3 | 10 | No call line |
| clash | `NodeBase` | `05adcfc1cb60` | 1 | 9 | Fewer than two declarations |
| clash | `browserEmail` | `05bed38371bc` | 1 | 1 | Fewer than two declarations |
| clash | `handleExclusiveUnionResults` | `05c36a15e20f` | 1 | 3 | Fewer than two declarations |
| clash | `zodToXConverters` | `05c96adc6f44` | 1 | 3 | Fewer than two declarations |
| clash | `valDecCount` | `05df46c64b8c` | 1 | 2 | Fewer than two declarations |
| clash | `validCidrs` | `062e2435f7ef` | 1 | 2 | Fewer than two declarations |
| clash | `unionType` | `06351acef5e4` | 1 | 2 | Fewer than two declarations |
| clash | `parseStr` | `06476b9e827c` | 1 | 2 | Fewer than two declarations |
| clash | `numberSuite` | `0651435f545e` | 1 | 3 | Fewer than two declarations |
| clash | `ZodNativeEnumDef` | `067933d92687` | 1 | 2 | Fewer than two declarations |
| clash | `stringSchemaOptional` | `06aa33b19fa9` | 2 | 4 | No call line |
| clash | `neverType` | `06aa3cbe98f2` | 1 | 2 | Fewer than two declarations |
| clash | `element` | `06c1dd650d4d` | 1 | 97 | Fewer than two declarations |
| clash | `_isoDuration` | `06d435ed6344` | 1 | 4 | Fewer than two declarations |
| clash | `IsProp` | `06d6b0071e23` | 1 | 1 | Fewer than two declarations |
| clash | `_nonpositive` | `06f9ccc02837` | 1 | 3 | Fewer than two declarations |
| clash | `Author` | `071469402a77` | 2 | 4 | Only block-local variables |
| clash | `probeArgs` | `071d6850f07f` | 1 | 2 | Fewer than two declarations |
| clash | `wrapper` | `073d37a003a7` | 2 | 16 | Only block-local variables |
| clash | `foodsError` | `07409406ab13` | 2 | 5 | Only block-local variables |
| clash | `makeReturnsIssue` | `07589a2c4f62` | 1 | 3 | Fewer than two declarations |
| clash | `ZodMiniString` | `078cefa457ea` | 2 | 19 | No call line |
| clash | `partialed` | `07aa3e85f70c` | 2 | 3 | Fewer than two eligible declarations |
| clash | `_super` | `07de302a8641` | 1 | 2 | Fewer than two declarations |
| clash | `values` | `07e183372952` | 6 | 404 | Only block-local variables |
| clash | `nextLen` | `07f9e9c1b009` | 2 | 4 | Only block-local variables |
| clash | `ValidationErrors` | `081dbe171414` | 1 | 2 | Fewer than two declarations |
| clash | `lazyProcessor` | `0851e2512862` | 1 | 3 | Fewer than two declarations |
| clash | `outerSchema` | `08ae51884a97` | 2 | 4 | No call line |
| clash | `ZodUnion` | `08fbc930dc6a` | 3 | 55 | Pass |
| Comment or doc | `override` | `000426eff532` | 0 | 78 | Has a hit outside comments or docs |
| Comment or doc | `visibility` | `000c4f2bdf94` | 0 | 3 | Has a hit outside comments or docs |
| Comment or doc | `particularly` | `00117fe2e1a7` | 0 | 9 | Has a hit outside comments or docs |
| Comment or doc | `relative` | `001485826608` | 0 | 11 | Has a hit outside comments or docs |
| Comment or doc | `Nested` | `0014d7962ddc` | 0 | 2 | Pass |
| Comment or doc | `primitive` | `00373c5951a3` | 0 | 109 | Has a hit outside comments or docs |
| Comment or doc | `AugmentFactory` | `005f118a7562` | 0 | 1 | Pass |
| One-letter variant | `ConversionContexm` | `0054bc6c5061` | 0 | 0 | Pass |
| One-letter variant | `InnerTypeOfKunction` | `0074ee676e94` | 0 | 0 | Pass |
| Other corpus | `parse_blast_radius_missing_value_error` | `00025d33a56a` | 0 | 0 | Pass |

**Changes from the original draw**

The prefix-line column counts the regex hits before the scope check. A block-local variable cannot supply a truth declaration.

| Class | Dropped name and key prefix | Reason | New name and key prefix |
|---|---|---|---|
| lookup | `invalidFormatEndsWith` (`0074a6cb7482`) | Its only declaration is a `const` inside a test callback. | `ConversionContext` (`02a840a43f48`) |
| lookup | `finalized` (`019c85c9c7d3`) | Its only declaration is a `const` inside a method. | `NullSchema` (`02c62016ff8d`) |
| multi-location | `validatedFunction` (`0196c24c19f5`) | All four declaration lines have a `const` inside a test callback. | `uint32` (`113af8d24880`) |
| clash | `invalidFuncInstance` (`02dd697b9fb1`) | Both declaration lines have a `const` inside a test callback. | `ZodUnion` (`08fbc930dc6a`) |
| One-letter variant | `inhalidFormatEndsWith` (`0010fdcf2f35`) | Its source name is not a selected lookup. Redraw by key from all selected lookups. | `ConversionContexm` (`0054bc6c5061`) |
| One-letter variant | `invalxdFormatEndsWith` (`0029ef486db4`) | Its source name is not a selected lookup. Redraw by key from all selected lookups. | `InnerTypeOfKunction` (`0074ee676e94`) |

The three lookup declarations are not functions. No non-function replacement is necessary.
The multi-location and clash draws skip names with a selected task ID.
The other-corpus name still has the lowest no-answer key.

**Drawn names and source checks**

- lookup, held out: `InnerTypeOfFunction` `01d4c740c61835aa82332859edc9fd40445cc183fe94fd7058953f8e721dd78e`.
  - `packages/zod/src/v3/types.ts:3812`: `export type InnerTypeOfFunction<`
- lookup, held out: `ConversionContext` `02a840a43f484acdba7c5f20e545feb66834c9539ef5eb94fc507d667dd22d8c`.
  - `packages/zod/src/v4/classic/from-json-schema.ts:22`: `interface ConversionContext {`
- lookup, held out: `NullSchema` `02c62016ff8d1305578f19fd3232424ef869e7637c82792b2e35a4907f8b9625`.
  - `packages/zod/src/v4/core/json-schema.ts:145`: `export interface NullSchema extends JSONSchema {`
- multi-location, held out: `handleCodecTxResult` `0c38d727118122c653552fd901befa7282d8a18c88752191ba0ad37788233fcc`.
  - `packages/zod/src/v4/core/schemas.ts:4122`: `function handleCodecTxResult(left: ParsePayload, value: any, nextSchema: SomeType, ctx: ParseContextInternal) {`
  - Call line: `packages/zod/src/v4/core/schemas.ts:4110`: `return transformed.then((value) => handleCodecTxResult(result, value, def.out, ctx));`
- multi-location, held out: `uint32` `113af8d248804b65bf7be19f4c984c35372817273a204d884dc3857cb1d31aa6`.
  - `packages/zod/src/v4/classic/schemas.ts:1170`: `export function uint32(params?: string | core.$ZodCheckNumberFormatParams): ZodUInt32 {`
  - `packages/zod/src/v4/mini/schemas.ts:602`: `export function uint32(params?: string | core.$ZodCheckNumberFormatParams): ZodMiniNumberFormat {`
  - Call line: `packages/zod/src/v4/mini/tests/number.test.ts:60`: `const a = z.uint32();`
- clash, held out: `ZodUnion` `08fbc930dc6af195d5b318db03ea0e8531b10c97a5dad48427cd06d5ccd9c8f8`.
  - `packages/zod/src/v3/types.ts:2942`: `export class ZodUnion<T extends ZodUnionOptions> extends ZodType<`
  - `packages/zod/src/v4/classic/schemas.ts:1613`: `export interface ZodUnion<T extends readonly core.SomeType[] = readonly core.$ZodType[]>`
  - `packages/zod/src/v4/classic/schemas.ts:1619`: `export const ZodUnion: core.$constructor<ZodUnion> = /*@__PURE__*/ core.$constructor("ZodUnion", (inst, def) => {`
  - Call line: `packages/zod/src/v3/types.ts:3051`: `return new ZodUnion({`
- No-answer, seen, Comment or doc: `Nested` `0014d7962ddc3a3433dcc753d496ec4e6ef4167a44030f9c463831439ee556e0`.
  - `packages/zod/src/v4/classic/tests/codec.test.ts:186`: ` // Nested schema: object containing a codec as one of its properties, with refinements at all levels `
  - `packages/zod/src/v4/mini/tests/codec.test.ts:189`: ` // Nested schema: object containing a codec as one of its properties, with refinements at all levels `
- No-answer, seen, Comment or doc: `AugmentFactory` `005f118a75625588dfaeae95436a70b4d68d3ce7fcacacd71ef4cf8fbe49fbdf`.
  - `packages/zod/src/v3/types.ts:2616`: ` // const AugmentFactory = `
- No-answer, seen, One-letter variant: `ConversionContexm` `0054bc6c5061b8dfd1daa366cc25444d1c1a501692af1b46c64e7cc8596ccca3`.
  - Source name: `zod:ConversionContext`.
  - `packages/zod/src/v4/classic/from-json-schema.ts:22`: `interface ConversionContext {`
- No-answer, seen, One-letter variant: `InnerTypeOfKunction` `0074ee676e94d2a03b038bfcce5f72743ccff5f9c4a0893158b9ec7f2fe1a24f`.
  - Source name: `zod:InnerTypeOfFunction`.
  - `packages/zod/src/v3/types.ts:3812`: `export type InnerTypeOfFunction<`
- No-answer, held out, Other corpus: `parse_blast_radius_missing_value_error` `00025d33a56a132d7645aa94b1e16f7506e9d5b16ede34ced99bed555717958c`.
  - Source name: `skim:parse_blast_radius_missing_value_error`.
  - `crates/rskim/src/cmd/search/temporal_tests.rs:1960`: ` fn parse_blast_radius_missing_value_error() { `

## Freeze

Selection and initial pins commit: `2d9d81202ed40be9d1fad741b3ef9b1936006ee0`.
Seen-task and pins-transcript update: `2846db8f0d18f440f9f2e4ee272a8a7ff90631bc`.
The first commit of each corpus subsection is its freeze commit.

### skim

Use `PIN=b8a0a79463382347820f1c2572bde37b68e87c76` and the skim corpus as `<clone>`.
Both the pin and `HEAD` resolve to that SHA.
These are the commands for the tables below. Use the environment in **Git commands**.

```sh
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -cwF -e "$NAME" "$PIN" --
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -nwF -e "$NAME" "$PIN" --
/usr/bin/git -C '<clone>' show "$PIN:$PATH_IN_CORPUS"
```

For each name, the sum from `-cwF` equals the line count from `-nwF`.
Zero hits means grep exit 1. All other entries have grep exit 0.
Use the path in each note for `show`. Each span includes both end lines.
For a Rust declaration, start at the item, not at its preceding attribute or doc line.

#### New tasks

| `NAME` | Class and split | Hits | Hand read |
|---|---|---:|---|
| `test_find_subcommand_index_no_global_flags` | Lookup, held out | 1 | `crates/rskim/src/cmd/infra/mod.rs:411–414`: one test function. The name is at 411, below `#[test]`. |
| `test_has_compound_operators_pipe_ampersand_combo` | Lookup, held out | 1 | `crates/rskim/src/cmd/rewrite/tests.rs:349–355`: one test function. The name is at 349, below `#[test]`. |
| `cross_surface` | Lookup, held out | 1 | `crates/rskim/tests/cli_cross_surface_conformance.rs:51–1007`: one inline module. The name is at 51, below `#[cfg(unix)]`. The final brace closes the module. |
| `has_watch_flag` | Multi-location, held out | 6 | `crates/rskim/src/cmd/rewrite/indefinite.rs`: definition at 133; calls at 85, 93, 159 and 172; line comment at 288. |
| `is_skimmable_file` | Multi-location, held out | 11 | `crates/rskim/src/cmd/discover.rs`: definition at 296 and call at 199. The nine references at 642–650 are inside `assert!` token trees, not Rust callee nodes. |
| `emit_result` | Clash, held out | 24 | Three definitions and ten calls. See the file checks below. The eleven other hits are comments, docs or strings. |
| `decoding` | No-answer, held out | 5 | Comment or doc. All five lines in **Drawn names and source checks** are Rust comments. |
| `metacharacters` | No-answer, seen | 8 | Comment or doc. The eight lines in **Drawn names and source checks** are seven Rust comments and one changelog line. |
| `tesa_has_compound_operators_pipe_ampersand_combo` | No-answer, seen | 0 | One-letter variant. Replace the final `t` in `test` with `a`. The source declaration is `crates/rskim/src/cmd/rewrite/tests.rs:349`. |
| `test_find_subcommand_index_no_global_ffags` | No-answer, seen | 0 | One-letter variant. Replace `l` in `flags` with `f`. The source declaration is `crates/rskim/src/cmd/infra/mod.rs:411`. |
| `GlobSetMatchStrategy` | No-answer, seen | 0 | Other corpus. Use the same commands with the ripgrep clone and pin `4519153e5e461527f4bca45b042fff45c4ec6fb9`. That pin has 12 hits and one enum declaration at `crates/globset/src/lib.rs:654`. |

The full `cross_surface` item has 957 lines and 40,735 bytes.
The rivals lookup truth has the full span, not a slice of the declaration.
Of the five no-answer keys in Selection, `decoding` has the lowest key.

| `emit_result` path | Hits | Hand read |
|---|---:|---|
| `crates/rskim/src/cmd/log.rs` | 5 | Definition at 323. Calls at 120 and 136 name that local function. Lines 113 and 287 are comments. |
| `crates/rskim/src/cmd/rewrite/mod.rs` | 8 | Definition at 686. Calls at 540, 546, 639, 668 and 716 name that local function. Lines 608 and 705 are docs. |
| `crates/rskim/src/cmd/test/pytest.rs` | 11 | Definition at 496. Call 83 names that local function. Calls 1003 and 1027 use the parent module's function. Lines 982, 985 and 1012 are comments or docs. Lines 1004, 1008, 1028 and 1032 are strings. |

Each call names the one definition in its file. Use `split = "exact"`.

#### Holders

Set `NAME` to the query in the table below and use both grep commands above.
For each holder row, use its path as `PATH_IN_CORPUS` for `show`.
Use the seen call sites from the golden file, not every grep hit.
Each line lists its innermost named declaration and inclusive range.

| Task | `NAME` | Whole-word hits | Holder rows |
|---|---|---:|---:|
| `skim-R01` | `is_passthrough_mode` | 23 | 11 |
| `skim-R02` | `strip_ansi` | 41 | 20 |
| `skim-R03` | `cache_root_from` | 16 | 2 |
| `skim-D01` | `run_parsed_command` | 61 | 10 |
| `has_watch_flag` | `has_watch_flag` | 6 | 4 |
| `is_skimmable_file` | `is_skimmable_file` | 11 | 1 |
| `emit_result` | `emit_result` | 24 | 10 |

| Task | `PATH_IN_CORPUS` | Hand read: call line → holder name and range |
|---|---|---|
| `skim-R01` | `crates/rskim/src/cmd/dispatch.rs` | 1194 → `dispatch_inner` 1038–1314; 1237 → `dispatch_inner` 1038–1314 |
| `skim-R01` | `crates/rskim/src/cmd/execution.rs` | 1032 → `run_parsed_command_with_exit` 992–1310 |
| `skim-R01` | `crates/rskim/src/cmd/file/mod.rs` | 232 → `run_passthrough_tool` 222–241 |
| `skim-R01` | `crates/rskim/src/cmd/log.rs` | 83 → `run` 70–161 |
| `skim-R01` | `crates/rskim/src/cmd/proxy.rs` | 215 → `run` 147–231 |
| `skim-R01` | `crates/rskim/src/cmd/rewrite/hook.rs` | 321 → `run_hook_mode` 316–534 |
| `skim-R01` | `crates/rskim/src/cmd/test/go.rs` | 36 → `run` 30–137 |
| `skim-R01` | `crates/rskim/src/cmd/test/pytest.rs` | 51 → `run` 45–124 |
| `skim-R01` | `crates/rskim/src/cmd/test/shared.rs` | 134 → `run_test_runner` 121–253 |
| `skim-R01` | `crates/rskim/src/main.rs` | 1241 → `process_single_arg` 1219–1324 |
| `skim-R02` | `crates/rskim/src/cmd/build/mod.rs` | 179 → `run_parsed_command` 150–281; 180 → `run_parsed_command` 150–281 |
| `skim-R02` | `crates/rskim/src/cmd/git/commit.rs` | 93 → `parse_commit` 92–132 |
| `skim-R02` | `crates/rskim/src/cmd/git/push.rs` | 110 → `parse_push` 109–139 |
| `skim-R02` | `crates/rskim/src/cmd/git/status.rs` | 158 → `run_status` 94–181; the closure is not a declaration |
| `skim-R02` | `crates/rskim/src/cmd/infra/gh/pr_checks.rs` | 193 → `try_parse_checks_text` 178–226; 213 → `try_parse_checks_text` 178–226 |
| `skim-R02` | `crates/rskim/src/cmd/infra/gh/streaming.rs` | 363 → `run_streamed_stdin` 350–405; 493 → `run_streamed_spawned` 438–571, in the stdout loop; 526 → `run_streamed_spawned` 438–571 |
| `skim-R02` | `crates/rskim/src/cmd/test/pytest.rs` | 80 → `run` 45–124 |
| `skim-R02` | `crates/rskim/src/cmd/test/shared.rs` | 329 → `spawn_runner` 306–330 |
| `skim-R02` | `crates/rskim/src/cmd/test/vitest.rs` | 293 → `try_parse_regex` 289–344 |
| `skim-R02` | `crates/rskim/src/output/mod.rs` | 1479 → `test_strip_ansi_preserves_tabs_when_esc_present` 1476–1486; 1491 → `test_strip_ansi_removes_color_codes` 1489–1493; 1498 → `test_strip_ansi_preserves_plain_text` 1496–1500; 1506 → `test_strip_ansi_handles_only_escape_codes` 1503–1508; 1713 → `test_clean_unicode_with_ansi` 1711–1714; 1720 → `test_clean_8bit_color_codes` 1717–1721 |
| `skim-R02` | `crates/rskim/tests/cli_stdout_destination.rs` | 129 → `classify` 128–138 |
| `skim-R03` | `crates/rskim/src/cache.rs` | 73 → `cache_root` 72–74 |
| `skim-R03` | `crates/rskim/src/cmd/hook_log.rs` | 48 → `resolve_cache_dir` 47–49, a method in the `impl` block |
| `skim-D01` | `crates/rskim/src/cmd/build/cargo.rs` | 101 → `run_fmt` 93–110; 141 → `run_with_json_format` 128–150 |
| `skim-D01` | `crates/rskim/src/cmd/build/gradle.rs` | 36 → `run` 30–45 |
| `skim-D01` | `crates/rskim/src/cmd/build/make.rs` | 45 → `run` 40–54 |
| `skim-D01` | `crates/rskim/src/cmd/build/maven.rs` | 35 → `run` 29–44 |
| `skim-D01` | `crates/rskim/src/cmd/build/tsc.rs` | 36 → `run` 31–45 |
| `skim-D01` | `crates/rskim/src/cmd/git/commit.rs` | 65 → `run_commit` 47–78 |
| `skim-D01` | `crates/rskim/src/cmd/git/fetch.rs` | 40 → `run_fetch` 22–52 |
| `skim-D01` | `crates/rskim/src/cmd/git/push.rs` | 83 → `run_push` 54–95 |
| `skim-D01` | `crates/rskim/src/cmd/git/status.rs` | 163 → `run_status` 94–181 |
| `has_watch_flag` | `crates/rskim/src/cmd/rewrite/indefinite.rs` | 85 → `is_indefinite_command` 48–110; 93 → `is_indefinite_command` 48–110; 159 → `webpack_is_indefinite` 158–160; 172 → `vite_is_indefinite` 163–176 |
| `is_skimmable_file` | `crates/rskim/src/cmd/discover.rs` | 199 → `analyze_invocations` 169–251 |
| `emit_result` | `crates/rskim/src/cmd/log.rs` | 120 → `run` 70–161; 136 → `run` 70–161 |
| `emit_result` | `crates/rskim/src/cmd/rewrite/mod.rs` | 540 → `run` 467–550; 546 → `run` 467–550; 639 → `run_classify_and_emit` 631–679; 668 → `run_classify_and_emit` 631–679; 716 → `emit_rewrite_result` 706–717 |
| `emit_result` | `crates/rskim/src/cmd/test/pytest.rs` | 83 → `run` 45–124; 1003 → `test_emit_result_passthrough_returns_written` 993–1010; 1027 → `test_emit_result_full_returns_written` 1015–1034 |

No call in the table has a `module` holder. All other tasks have no frozen call sites.

### ripgrep

Use `PIN=4519153e5e461527f4bca45b042fff45c4ec6fb9` and the ripgrep corpus as `<clone>`.
Both the pin and `HEAD` resolve to that SHA.
Use the environment in **Git commands**.

```sh
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -cwF -e "$NAME" "$PIN" --
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -nwF -e "$NAME" "$PIN" --
/usr/bin/git -C '<clone>' show "${PIN}:$PATH_IN_CORPUS"
```

For each name, the sum from `-cwF` equals the line count from `-nwF`.
Zero hits means grep exit 1. All other entries have grep exit 0.
Use each path in the tables for `show`. Each span includes both end lines.
Start each Rust span at the declaration, not at a preceding attribute or doc line.

#### New tasks

| `NAME` | Class and split | Hits | Hand read |
|---|---|---:|---|
| `context_sherlock_invert1` | Lookup, held out | 1 | `crates/searcher/src/searcher/glue.rs:877–929`: one test function. Line 876 is its attribute. |
| `human_readable_usize` | Lookup, held out | 3 | `crates/core/flags/defs.rs:7606–7612`: one function. Lines 1539 and 5800 call it. |
| `WalkEvent` | Lookup, held out | 10 | `crates/ignore/src/walk.rs:1180–1184`: one enum. The other sites are variant uses, type uses and a comment at 1140. |
| `roundtrip_err` | Multi-location, held out | 10 | `crates/regex/src/strip.rs:136–138`: one function. All nine `NAME(` matches at 160–168 are in `assert!` token trees. Keep them as `ref` sites, with no call holders. |
| `line_ranges` | Multi-location, held out | 6 | `crates/searcher/src/lines.rs`: definition at 225–232. Five tests call it on the lines in the holder table. |
| `file_type` | Clash, held out | 22 | Three definitions, 17 calls, one macro argument and one doc line. See the file checks below. |
| `address` | No-answer, held out | 1 | Comment or doc. `README.md:531` is prose. This name has the lowest no-answer key. |
| `popular` | No-answer, seen | 4 | Comment or doc. `CHANGELOG.md:1073`, `GUIDE.md:639` and `README.md:9` are prose. `crates/ignore/src/default_types.rs:3` is a Rust doc comment. |
| `context_sherlock_inveat1` | No-answer, seen | 0 | One-letter variant. Replace `r` in `invert` with `a`. The source declaration is `crates/searcher/src/searcher/glue.rs:877`. |
| `human_rradable_usize` | No-answer, seen | 0 | One-letter variant. Replace the first `e` in `readable` with `r`. The source declaration is `crates/core/flags/defs.rs:7606`. |
| `test_install_regex_parse` | No-answer, seen | 0 | Other corpus. Use the same commands with the skim clone and pin `b8a0a79463382347820f1c2572bde37b68e87c76`. That pin has three test declarations: `crates/rskim/src/cmd/pkg/npm/install.rs:180`, `crates/rskim/src/cmd/pkg/pip.rs:351` and `crates/rskim/src/cmd/pkg/pnpm.rs:344`. |

| `file_type` path | Hits | Hand read |
|---|---:|---|
| `crates/cli/src/lib.rs` | 1 | Line 204 calls the standard-library metadata method. |
| `crates/core/haystack.rs` | 3 | Lines 144 and 158 call the `ignore::DirEntry` method. Line 74 is inside `log::debug!` and is not a callee node. |
| `crates/grep/examples/simplegrep.rs` | 1 | Line 55 calls the `walkdir::DirEntry` method. |
| `crates/ignore/src/dir.rs` | 1 | Line 262 calls the standard-library metadata method inside a closure. |
| `crates/ignore/src/walk.rs` | 16 | Definitions: `DirEntry` at 67, `DirEntryInner` at 188 and `DirEntryRaw` at 305. Line 2000 is a doc comment. The 12 call lines are in the holder table. |

Some calls resolve to methods outside the three frozen definitions.
Use `split = "none"` and mark all calls `unassigned`.

#### Holders

Set `NAME` to the query in the table below and use both grep commands above.
For each holder row, use its path as `PATH_IN_CORPUS` for `show`.
Use the seen call sites from the golden file, not every grep hit.

| Task | `NAME` | Whole-word hits | Holder rows |
|---|---|---:|---:|
| `ripgrep-R01` | `has_exceeded_match_limit` | 8 | 7 |
| `ripgrep-R02` | `find_iter_at_in_context` | 10 | 3 |
| `ripgrep-R03` | `cmd_exists` | 13 | 11 |
| `ripgrep-D01` | `trim_ascii_prefix` | 9 | 6 |
| `roundtrip_err` | `roundtrip_err` | 10 | 0 |
| `line_ranges` | `line_ranges` | 6 | 5 |
| `file_type` | `file_type` | 22 | 17 |

| Task | `PATH_IN_CORPUS` | Hand read: call line → holder name and range |
|---|---|---|
| `ripgrep-R01` | `crates/searcher/src/searcher/core.rs` | 128 → `find` 124–139; 145 → `shortest_match` 141–153; 284 → `after_context_by_line` 276–309; 340 → `match_by_line_slow` 330–383; 422 → `match_by_line_fast` 385–427; 468 → `match_by_line_fast_invert` 430–473; 485 → `find_by_line_fast` 476–519 |
| `ripgrep-R02` | `crates/printer/src/json.rs` | 661 → `record_matches` 647–680 |
| `ripgrep-R02` | `crates/printer/src/standard.rs` | 716 → `record_matches` 698–735 |
| `ripgrep-R02` | `crates/printer/src/summary.rs` | 649 → `matched` 633–677 |
| `ripgrep-R03` | `tests/misc.rs` | 848, 863, 881, 896, 911, 926, 941, 956, 971, 986 and 1001 → `module`. Each golden call is in a top-level `rgtest!` invocation. `tests/macros.rs:2–15` defines `rgtest!`; its expansion does not supply a source declaration at the call site. |
| `ripgrep-D01` | `crates/printer/src/standard.rs` | 1053 → `sink_slow_multi_line` 1029–1062; 1075 → `sink_slow_multi_line_only_matching` 1064–1113; 1137 → `sink_slow_multi_per_match` 1115–1170; 1198 → `write_line` 1192–1217; 1231 → `write_colored_line` 1219–1239; 1587 → `trim_ascii_prefix` 1582–1588 |
| `line_ranges` | `crates/searcher/src/lines.rs` | 253 → `line_locate` 251–288; 348 → `preceding_lines_sherlock` 346–380; 385 → `preceding_lines_short` 383–425; 430 → `preceding_lines_empty1` 428–445; 450 → `preceding_lines_empty2` 448–465 |
| `file_type` | `crates/cli/src/lib.rs` | 204 → `imp` 174–216. This Unix helper is inside `is_readable_stdin`. |
| `file_type` | `crates/core/haystack.rs` | 144 → `is_dir` 143–154; 158 → `is_file` 157–159 |
| `file_type` | `crates/grep/examples/simplegrep.rs` | 55 → `search` 32–69 |
| `file_type` | `crates/ignore/src/dir.rs` | 262 → `add_child_path` 258–350. The closure is not a declaration. |
| `file_type` | `crates/ignore/src/walk.rs` | 68 → `file_type` 67–69; 192 and 193 → `file_type` 188–195; 228 → `is_dir` 227–229; 326 → `from_entry` 322–331; 393 → `from_path` 384–398; 412 → `from_path` 401–417; 1474 → `is_symlink` 1473–1475; 1752 → `generate_work` 1731–1801; 2007, 2010 and 2013 → `walkdir_is_dir` 2006–2014 |

The 49 holder rows include 11 `module` holders. All other tasks have no frozen call sites.

### flask

Use `PIN=7374c85ddefc3f4b177a698ab9f0cbb6a5c0b392` and the Flask corpus as `<clone>`.
Both the pin and `HEAD` resolve to that SHA.
Use the environment in **Git commands**.

```sh
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -cwF -e "$NAME" "$PIN" --
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -nwF -e "$NAME" "$PIN" --
/usr/bin/git -C '<clone>' show "${PIN}:$PATH_IN_CORPUS"
```

For each name, the sum from `-cwF` equals the line count from `-nwF`.
Zero hits means grep exit 1. All other entries have grep exit 0.
Use each path in the tables for `show`. Each span includes both end lines.
Start each Python span at `def` or `class`, not a decorator.
The golden `jinja_loader` span starts at line 272, after `@cached_property` at line 271.

#### New tasks

| `NAME` | Class and split | Hits | Hand read |
|---|---|---:|---|
| `ProxyMixin` | Lookup, held out | 6 | `src/flask/globals.py:17–18`: one protocol class inside `TYPE_CHECKING`. Lines 22, 24, 26, 28 and 30 use it as a base class. |
| `from_bad_wsgi` | Lookup, held out | 1 | `tests/test_basic.py:1256–1257`: one nested route function. Its decorator is at 1255. |
| `test_subdomain_matching_with_ports` | Lookup, held out | 1 | `tests/test_basic.py:1813–1823`: one test function, which includes a nested route. |
| `app_template_global` | Multi-location, held out | 8 | `src/flask/sansio/blueprints.py`: two overloads at 556 and 558, one implementation at 562 and a docstring at 595. In `tests/test_blueprints.py`, lines 717, 725 and 729 call it. Line 721 has no explicit call. |
| `__repr__` | Multi-location, held out | 9 | Four methods: `src/flask/config.py:366`, `src/flask/ctx.py:111,518` and `src/flask/sansio/scaffold.py:217`. Lines 367 in `config.py` and 115 in `ctx.py` call built-in methods. The first call is inside an f-string expression. `docs/patterns/sqlalchemy.rst:85,156` are code examples. `tests/test_appctx.py:158` is a comment. |
| `redirect` | Clash, held out | 95 | Three definitions and 13 calls. See the file checks below. |
| `captures` | No-answer, held out | 3 | Comment or doc. `docs/errorhandling.rst:40` and `docs/testing.rst:250` are prose. `src/flask/helpers.py:143` is a comment. This name has the lowest no-answer key. |
| `quickly` | No-answer, seen | 5 | Comment or doc. The prose is at `docs/blueprints.rst:185`, `docs/config.rst:747`, `docs/patterns/sqlalchemy.rst:18`, `docs/patterns/wtforms.rst:5` and `docs/quickstart.rst:767`. |
| `test_subdomain_matthing_with_ports` | No-answer, seen | 0 | One-letter variant. Replace `c` in `matching` with `t`. The source declaration is `tests/test_basic.py:1813`. |
| `ProxyQixin` | No-answer, seen | 0 | One-letter variant. Replace `M` with `Q`. The source declaration is `src/flask/globals.py:17`. |
| `keyValidator` | No-answer, seen | 0 | Other corpus. Use the same commands with the Zod clone and pin `bbc68f990c7e6a5e3f506c56fb04bd0279b9c9b5`. Zod has two hits in `packages/zod/src/v3/types.ts`: one declaration at 2500 and one use at 2504. |

| `redirect` path | Hits | Hand read |
|---|---:|---|
| `CHANGES.rst` and the `.rst` files under `docs/` | 51 | Prose, references and code examples. No Python source calls. |
| `examples/tutorial/flaskr/auth.py` | 5 | One import at 6 and four calls. |
| `examples/tutorial/flaskr/blog.py` | 4 | One import at 4 and three calls. |
| `src/flask/__init__.py` | 1 | Re-export at 18. |
| `src/flask/app.py` | 1 | Docstring at 565. |
| `src/flask/debughelpers.py` | 3 | Docstring at 51 and string fragments at 62 and 68. |
| `src/flask/helpers.py` | 10 | Import at 14, function at 254–278 and call at 276. The other seven lines are in the docstring. |
| `src/flask/sansio/app.py` | 7 | Import at 18 and method at 939–958. The other five lines are in the docstring. |
| `src/flask/views.py` | 1 | Line 158 is a code example in a docstring, not a call. |
| `tests/test_basic.py` | 1 | Comment at 1726. |
| `tests/test_helpers.py` | 4 | Calls at 165 and 177, nested function at 171–172 and assignment at 174. |
| `tests/test_regression.py` | 1 | Call at 14. |
| `tests/test_signals.py` | 1 | Call at 143. |
| `tests/test_testing.py` | 5 | Call at 144. The other lines contain route or session strings. |

The call at `src/flask/helpers.py:276` uses the current app's method.
The test at `tests/test_helpers.py:174` replaces that method with a local function.
One source call can reach more than one definition. Use `split = "none"` and mark all calls `unassigned`.

#### Holders

Set `NAME` to the query in the table below and use both grep commands above.
For each holder row, use its path as `PATH_IN_CORPUS` for `show`.
Use the seen call sites from the golden file, not every grep hit.

| Task | `NAME` | Whole-word hits | Holder rows |
|---|---|---:|---:|
| `flask-R01` | `get_debug_flag` | 10 | 5 |
| `flask-R02` | `find_best_app` | 15 | 9 |
| `flask-R03` | `has_level_handler` | 7 | 5 |
| `flask-D01` | `send_static_file` | 11 | 6 |
| `app_template_global` | `app_template_global` | 8 | 3 |
| `__repr__` | `__repr__` | 9 | 2 |
| `redirect` | `redirect` | 95 | 13 |

| Task | `PATH_IN_CORPUS` | Hand read: call line → holder name and range |
|---|---|---|
| `flask-R01` | `src/flask/app.py` | 714 → `run` 632–753 |
| `flask-R01` | `src/flask/cli.py` | 369 → `load_app` 333–372; 973 → `run_command` 935–993 |
| `flask-R01` | `src/flask/sansio/app.py` | 492 → `make_config` 479–493 |
| `flask-R01` | `tests/test_helpers.py` | 340 → `test_get_debug_flag` 338–340 |
| `flask-R02` | `src/flask/cli.py` | 262 → `locate_app` 241–264. This is the implementation, not an overload. |
| `flask-R02` | `tests/test_cli.py` | 52, 57, 62, 69, 78, 87, 98 and 107 → `test_find_best_app` 48–132 |
| `flask-R03` | `src/flask/logging.py` | 76 → `create_logger` 58–79 |
| `flask-R03` | `tests/test_logging.py` | 72, 76, 79 and 83 → `test_has_level_handler` 70–83 |
| `flask-D01` | `src/flask/app.py` | 362 → `__init__` 310–363. The lambda is not a declaration. |
| `flask-D01` | `tests/test_blueprints.py` | 233 → `test_default_static_max_age` 223–235 |
| `flask-D01` | `tests/test_helpers.py` | 48, 58, 66 and 77 → `test_static_file` 44–82. The call at 77 is outside the nested class. |
| `app_template_global` | `tests/test_blueprints.py` | 717, 725 and 729 → `test_template_global` 714–765. Each decorator is outside the span of the function it decorates. |
| `__repr__` | `src/flask/config.py` | 367 → `__repr__` 366–367 |
| `__repr__` | `src/flask/ctx.py` | 115 → `__repr__` 111–115 |
| `redirect` | `examples/tutorial/flaskr/auth.py` | 25 → `wrapped_view` 23–27; 77 → `register` 47–81; 105 → `login` 85–109; 116 → `logout` 113–116 |
| `redirect` | `examples/tutorial/flaskr/blog.py` | 81 → `create` 62–83; 108 → `update` 88–110; 125 → `delete` 115–125 |
| `redirect` | `src/flask/helpers.py` | 276 → `redirect` 254–278 |
| `redirect` | `tests/test_helpers.py` | 165 → `test_redirect_no_app` 164–167; 177 → `test_redirect_with_app` 170–177 |
| `redirect` | `tests/test_regression.py` | 14 → `index` 13–14 |
| `redirect` | `tests/test_signals.py` | 143 → `index` 141–143 |
| `redirect` | `tests/test_testing.py` | 144 → `index` 142–144 |

All 43 call sites have a span holder. All other tasks have no frozen call sites.

### zod

Use `PIN=bbc68f990c7e6a5e3f506c56fb04bd0279b9c9b5` and the Zod corpus as `<clone>`.
Both the pin and `HEAD` resolve to that SHA.
Use the environment in **Git commands**.

```sh
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -cwF -e "$NAME" "$PIN" --
/usr/bin/git -C '<clone>' grep --full-name --no-color -I -nwF -e "$NAME" "$PIN" --
/usr/bin/git -C '<clone>' show "${PIN}:$PATH_IN_CORPUS"
```

The sum from `-cwF` equals the line count from `-nwF` for each name.
Zero hits gives exit 1. All other entries give exit 0.
Use the path in each row for `show`. All ranges include both end lines.
A declaration span starts at its signature or `export const` and ends with its body or initializer.
The golden `nullProcessor` span includes the whole `export const` statement at lines 114–122 of `packages/zod/src/v4/core/json-schema-processors.ts`.

#### New tasks

| `NAME` | Class and split | Hits | Hand read |
|---|---|---:|---|
| `InnerTypeOfFunction` | Lookup, held out | 4 | `packages/zod/src/v3/types.ts:3812–3815` is the type alias. Lines 3820, 3928 and 3937 use it as a type. |
| `ConversionContext` | Lookup, held out | 5 | `packages/zod/src/v4/classic/from-json-schema.ts:22–29` is the interface. Lines 121, 146, 533 and 649 use its type. |
| `NullSchema` | Lookup, held out | 2 | `packages/zod/src/v4/core/json-schema.ts:145–147` is the interface. Line 8 uses it in a union type. |
| `handleCodecTxResult` | Multi-location, held out | 5 | `packages/zod/src/v4/core/schemas.ts:4122` is the definition. Lines 4110, 4112, 4116 and 4118 call it. |
| `uint32` | Multi-location, held out | 11 | Two functions, one source call and eight other lines. See the file checks below. |
| `ZodUnion` | Clash, held out | 55 | Three definitions and two calls. See the file checks below. |
| `Nested` | No-answer, seen | 2 | Comment or doc. Both hits are comments: `packages/zod/src/v4/classic/tests/codec.test.ts:186` and `packages/zod/src/v4/mini/tests/codec.test.ts:189`. |
| `AugmentFactory` | No-answer, seen | 1 | Comment or doc. `packages/zod/src/v3/types.ts:2616` is a comment, not a `const` declaration. |
| `ConversionContexm` | No-answer, seen | 0 | One-letter variant. Replace the final `t` of `ConversionContext` with `m`. Show `packages/zod/src/v4/classic/from-json-schema.ts:22`. |
| `InnerTypeOfKunction` | No-answer, seen | 0 | One-letter variant. Replace `F` in `InnerTypeOfFunction` with `K`. Show `packages/zod/src/v3/types.ts:3812`. |
| `parse_blast_radius_missing_value_error` | No-answer, held out | 0 | Other corpus. Use the same commands with the skim clone and pin `b8a0a79463382347820f1c2572bde37b68e87c76`. It has one hit, a declaration in `crates/rskim/src/cmd/search/temporal_tests.rs:1960`. This name has the lowest no-answer key. |

| `uint32` path | Hits | Hand read |
|---|---:|---|
| `packages/docs/content/v4/index.mdx` | 1 | Line 727 is a code example in the docs. |
| `packages/zod/src/v4/classic/schemas.ts` | 2 | Comment at 1168 and function at 1170. |
| `packages/zod/src/v4/core/api.ts` | 1 | String literal at 666. |
| `packages/zod/src/v4/core/checks.ts` | 1 | String literal type at 244. |
| `packages/zod/src/v4/core/util.ts` | 1 | Object key at 591. |
| `packages/zod/src/v4/core/zsf.ts` | 1 | String literal type at 21. |
| `packages/zod/src/v4/mini/schemas.ts` | 2 | Comment at 599 and function at 602. |
| `packages/zod/src/v4/mini/tests/number.test.ts` | 2 | Test name string at 59 and call at 60. |

| `ZodUnion` path | Hits | Hand read |
|---|---:|---|
| `packages/docs-v3/CHANGELOG.md`, `packages/docs-v3/MIGRATION.md`, `packages/docs-v3/blog/clerk-fellowship.md`, `packages/docs/content/blog/clerk-fellowship.mdx`, `packages/docs/content/packages/core.mdx` | 7 | Prose and examples. |
| `packages/zod/src/v3/tests/firstparty.test.ts` | 1 | Enum reference at 40. |
| `packages/zod/src/v3/types.ts` | 11 | Class at 2942 and constructor call at 3051. Line 461 calls `create`, not `ZodUnion`. Line 4974 is an enum member. |
| `packages/zod/src/v4/classic/schemas.ts` | 13 | Interface at 1613, constructor value at 1619 and constructor call at 1630. Lines 1620, 1645 and 1679 call `init`, not `ZodUnion`. |
| `packages/zod/src/v4/classic/tests/assignability.test.ts`, `packages/zod/src/v4/classic/tests/recursive-types.test.ts` | 7 | Comments and type references. |
| `packages/zod/src/v4/core/api.ts`, `packages/zod/src/v4/core/json-schema-processors.ts`, `packages/zod/src/v4/core/schemas.ts` | 13 | Comments, types and calls to `init`. Whole-word hits include `$ZodUnion`. The leading `$` makes it a different identifier. |
| `packages/zod/src/v4/mini/schemas.ts`, `packages/zod/src/v4/mini/tests/assignability.test.ts` | 3 | A call to `init`, a comment and a type reference. |

The v3 call constructs the v3 class. The v4 call uses the v4 `const` value, not the interface.
Use `split = "exact"` and assign the two calls to those value declarations.

#### Holders

Set `NAME` to each query below. Use both grep commands above and use each row's path for `show`.
For seen tasks, use the golden call sites, not every grep hit.
The first line of each span below is its name line.

| Task | `NAME` | Whole-word hits | Holder rows |
|---|---|---:|---:|
| `zod-R01` | `mergeDefs` | 10 | 9 |
| `zod-R02` | `shallowClone` | 9 | 7 |
| `zod-R03` | `escapeRegex` | 9 | 7 |
| `zod-D01` | `mergeValues` | 8 | 6 |
| `handleCodecTxResult` | `handleCodecTxResult` | 5 | 4 |
| `uint32` | `uint32` | 11 | 1 |
| `ZodUnion` | `ZodUnion` | 55 | 2 |

| Task | `PATH_IN_CORPUS` | Hand read: call line → holder name and range |
|---|---|---|
| `zod-R01` | `packages/zod/src/v4/classic/schemas.ts` | 258 → `check` 255–268. This is an object method. |
| `zod-R01` | `packages/zod/src/v4/core/util.ts` | 313 → `cloneDef` 312–314; 610 → `pick` 601–628; 639 → `omit` 630–657; 677 → `extend` 659–685; 691 → `safeExtend` 687–699; 705 → `merge` 701–718; 732 → `partial` 720–770; 777 → `required` 772–810. |
| `zod-R02` | `packages/zod/src/v4/classic/schemas.ts` | 2228 → `defaultValue` 2227–2229; 2258 → `defaultValue` 2257–2259. Use the getters, not the outer functions. |
| `zod-R02` | `packages/zod/src/v4/classic/tests/index.test.ts` | 864 and 880 → `module`. The test callback has no name. The local variables are not definitions. |
| `zod-R02` | `packages/zod/src/v4/core/api.ts` | 1478 → `defaultValue` 1477–1479. |
| `zod-R02` | `packages/zod/src/v4/mini/schemas.ts` | 1483 → `defaultValue` 1482–1484; 1509 → `defaultValue` 1508–1510. |
| `zod-R03` | `packages/zod/src/v4/core/checks.ts` | 969 → `$ZodCheckIncludes` 964–991; 1014 → `$ZodCheckStartsWith` 1009–1035; 1058 → `$ZodCheckEndsWith` 1053–1079. The constructor callbacks have no names. |
| `zod-R03` | `packages/zod/src/v4/core/regexes.ts` | 70 → `mac` 69–72. The top-level `const` names the arrow function. |
| `zod-R03` | `packages/zod/src/v4/core/schemas.ts` | 3230 → `$ZodEnum` 3220–3248; 3287 → `$ZodLiteral` 3274–3306; 4309 → `$ZodTemplateLiteral` 4288–4344. Use the named constructor values, not the callbacks. |
| `zod-D01` | `packages/zod/src/v3/types.ts` | 3253 and 3270 → `mergeValues` 3241–3285; 3302 → `_parse` 3292–3345. The local `handleParsed` arrow function is not a definition. |
| `zod-D01` | `packages/zod/src/v4/core/schemas.ts` | 2514 and 2535 → `mergeValues` 2495–2551; 2589 → `handleIntersectionResults` 2553–2597. |
| `handleCodecTxResult` | `packages/zod/src/v4/core/schemas.ts` | 4110, 4112, 4116 and 4118 → `handleCodecAResult` 4098–4120. The two `then` callbacks have no names. |
| `uint32` | `packages/zod/src/v4/mini/tests/number.test.ts` | 60 → `module`. Neither the callback nor the local `const` is a definition. |
| `ZodUnion` | `packages/zod/src/v3/types.ts` | 3051 → `ZodUnion` 2942–3057. `static create` is a class field, not a method declaration. |
| `ZodUnion` | `packages/zod/src/v4/classic/schemas.ts` | 1630 → `union` 1626–1635. |

All 36 frozen call sites have holders: 33 spans and three `module` values. All other Zod tasks have no frozen call sites.

### Commit record

| Order | Commit | Change |
|---:|---|---|
| 1 | `cfe649f0` | `docs(rivals): freeze the task draw` |
| 2 | `54da03ac` | `chore(rivals): pin the comparison tools` |
| 3 | `8d3dfcad` | `feat(rivals): parse pinned arm results` |
| 4 | `5b9d04e6` | Freeze skim tasks and holders. |
| 5 | `371cc81f` | Freeze ripgrep tasks and holders. |
| 6 | `0cb75083` | Freeze Flask tasks and holders. |
| 7 | `d131dbcc` | Amend the declaration rule and redraw Zod names. |
| 8 | `95beb5ee` | Accept dollar signs in holder names. |
| 9 | `f6bcb074` | Freeze Zod tasks and holders. |

The first three entries come from the PR 1 branch history. Its squash commits on main are `2d9d8120` and `2846db8f`.
No arm ran on a held-out task before the last freeze commit, and the squash merge removes this order from main.

Zod redraw: `invalidFormatEndsWith` → `ConversionContext`; `finalized` → `NullSchema`; `validatedFunction` → `uint32`; `invalidFuncInstance` → `ZodUnion`; `inhalidFormatEndsWith` → `ConversionContexm`; `invalxdFormatEndsWith` → `InnerTypeOfKunction`.
