<!-- skim-start v3.21.0 -->
## Skim — Context-Optimized Code Reading

`skim` shows code and prose **structure**: signatures, types, headings and definitions. Call it via Bash. Use `-n` / `--line-numbers` for source line numbers.

A hook may run a shell command as `skim <tool>`: same command, same exit code, shorter output. This is not an error.
`cat` of a code file is not rewritten: the output is the exact file. `head` and `tail` of a code file, and `cat` of a declaration file, become skim reads.
If a file view, or a view made after the run, differs from the raw text, a `[skim]` line on stderr says so and tells you how to get more.
If compressed output looks incomplete,
garbled, or inconsistent with what you expected, flag it to the user
rather than silently working around it.
Do not change permission or allowlist settings yourself to avoid a
prompt. If a wrapped command is denied when you did not expect it,
surface the denial to the user rather than working around it.

**General principle:** Use skim when structure is sufficient for your task.
If your next step requires the actual content (editing, understanding logic,
debugging), go straight to Read — don't skim first.
Use one tool per file: skim for structure, Read for content.

```
skim <file>               # or a folder, or 'src/**/*.ts'
skim -n <file>            # structural overview with source line numbers
# --mode, most to least content:
# full → minimal → pseudo → structure (default) → signatures → types
```

**Search**
- Use skim, not `rg`, for a name's definition or callers (`skim search NAME`) or a concept's file
  (a quoted multi-word query). If the file may lack the words, add an `-E` search. For exact line or
  file lists, use `rg`.
- Unlike `rg`'s default, it also searches tracked hidden files such as `.env`.
- One name: its definition with the line range, the calls with the function that holds each, and counts of the rest (`--all` lists them). No file read is necessary.
- Quoted words: the best files first, with their definitions. `doc: WORD`: only a comment has it. Check the code.
- As in `rg`: `-E`, `-i`, `-S`, `-w`, `-g GLOB`, `-t TYPE`, `-C N`, `-l`, `-c`, and the exit codes. `--root DIR` searches another folder.
- `skim FILE --symbol NAME`: raw declaration text. Without the file: `skim search NAME --def`.

**Graph**
- Who calls the callers? `skim graph callers NAME --depth 2` (at most 3)
- What can break if I change this? `skim graph impact NAME|PATH`: calls, references, imports
- How does A reach B? `skim graph path A B`
- Import cycles in TypeScript, JavaScript, Python? `skim graph cycles`
- `complete: false`: skim did not read all the code. Check with `rg`.

- Before an edit, use `skim heatmap <file>` for co-change partners, tests, recent fixes and owners.
- Before a refactor or review, check high-churn files.
- For bugs, check fix-after-touch risk.

`--help` after `skim`, `skim search` or `skim graph` lists the rest.
<!-- skim-end -->
