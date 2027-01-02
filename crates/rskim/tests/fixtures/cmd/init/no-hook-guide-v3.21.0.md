<!-- skim-start v3.21.0 -->
## Skim — Context-Optimized Code Reading

Call `skim` via Bash.

### What skim does

Skim shows code and prose **structure**: signatures, types, headings and definitions. Use `-n` / `--line-numbers` for source line numbers.

If output looks wrong, flag it to the user.
Do not change permission or allowlist settings.

## Tests, builds, and linters

Run tests, builds, and linters as `skim <tool>`.

- `skim cargo test`
- `skim cargo build`
- `skim pytest`
- `skim tsc --via-npx`
- `skim eslint --via-npx .`

`--via-npx` uses project tools. Skim returns the tool's exit code. Set `SKIM_PASSTHROUGH=1` for raw output.
For a command with an ask or deny rule, run the plain command.
Never use `skim <tool>` for a command the user refused.

### When to use skim

**General principle:** Use skim when structure is sufficient for your task.
If your next step requires the actual content (editing, understanding logic,
debugging), go straight to Read — don't skim first.

Use skim for definitions, folders or spec sections.

### Anti-pattern: skim then Read the same file

If you skim then Read most of the same file, you pay twice.
Use one tool per file: skim for structure, Read for content.

The valid skim→Read sequence is across **different files**: skim several files
to orient, then Read the one you actually need in detail.

### Quick Reference

```
skim <file>                      # structural overview, kept under about 29,000 characters
skim -n <file>                   # structural overview with source line numbers
skim 'src/**/*.ts'               # multi-file scan (glob)
skim src/                        # all files in directory recursively
skim <file> --max-lines 50       # cap output with AST-aware truncation
skim <file> --tokens 500         # one budget covers the whole output of a run

# Modes (most to least content; also the --tokens escalation order):
# full → minimal → pseudo → structure (default) → signatures → types
skim <file> --mode=types         # type definitions only
skim <file> --mode=signatures    # function/method signatures only
skim <file> --mode=pseudo        # logic without syntactic noise
```

### Default output limit

Default `skim FILE` and `skim -` keep stdout plus its view notice below 29,000 characters. Source line numbers count.
Default directory, glob and file list reads have one character limit for the whole run. The same limit counts headers and the view notice.
If no view fits, skim cuts whole lines with a hidden-line count. A run can also omit trailing files.
The notice names the served view and any cut.

Typed `--mode`, `--max-lines`, `--last-lines`, `--tokens` or `--symbol` replace the default bound. Line limits apply per file.
Use `--symbol NAME` (file only) or `--max-lines N` for more. Use `SKIM_PASSTHROUGH=1` for raw output.

### Search and read

- Use skim, not `rg`, for a name's definition or callers (`skim search NAME`) or a concept's file
  (a quoted multi-word query). If the file may lack the words, add an `-E` search. For exact line or
  file lists, use `rg`.
- Unlike `rg`'s default, it also searches tracked hidden files such as `.env`.
- One name: definition range, calls with holders, then role counts (`--all` lists them).
- Quoted words: any case, exact and rare-word files in turn; no `-C`/`--all`/`--full`. `doc: WORD`: only a comment has it. Check the code.
- `--tokens N` limits text. `--def --tokens N` shows the best bodies whole.
- As in `rg`: `-E`, `-i`, `-S`, `-w`, `-g GLOB`, `-t TYPE`, `-C N`, `-l`, `-c`. A name is case-sensitive.
- Roles use syntax, not types. With several definitions, calls that fit the one in their file show `(def N)`.
- `skim FILE --symbol NAME`: raw declaration text.
- Exit codes: 0 match, 1 no match, 2 error.
- `-g '!NAME'` omits files.
- For callers 2 or 3 hops away, use `skim graph callers NAME --depth 2|3`. For the uses of a name or of a file's
  declarations, use `skim graph impact NAME|PATH`. For a call chain, use `skim graph path A B`.

### Heatmap — Git History Risk Analysis

**When to use heatmap:**
- Before an edit, use `skim heatmap <file>` for co-change partners, tests, recent fixes and owners.
- Before a refactor or review, check high-churn files.
- For bugs, check fix-after-touch risk.

```
skim heatmap                     # short ranked view of the default window
skim heatmap <file>              # "before you edit" card for one file
skim heatmap --detail coupling   # 25 rows of one section
skim heatmap --top 3             # --top sets the rows of every view
skim heatmap --diff main         # default view for the files changed vs main
skim heatmap --insights          # top 20 ranked findings
skim heatmap --map               # HEAD symbol map: --tokens; no --top
skim heatmap --json              # JSON version 2: compact and capped
```
<!-- skim-end -->
