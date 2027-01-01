//! Shared helper functions and constants for `skim init`.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::Context as _;

use super::guidance_block::{GUIDANCE_END, GUIDANCE_START, GuidanceFormat, GuidanceHooks};
use crate::cmd::hooks::protocol_for_agent;
use crate::cmd::safe_fs::{self, OpenFailure};
use crate::cmd::session::AgentKind;

// ============================================================================
// Shared constants
// ============================================================================

pub(super) const HOOK_SCRIPT_NAME: &str = "skim-rewrite.sh";
pub(super) const SETTINGS_BACKUP: &str = "settings.json.bak";

/// Resolve the running skim binary to its canonical absolute path.
///
/// Uses `std::env::current_exe()` and then `std::fs::canonicalize()` to follow
/// any symlinks. This is the single source of truth for the binary path used
/// in hook scripts (`SKIM_HOOK_BINARY`) and wrapper installation so that all
/// three sites agree — avoiding the two-clone mismatch where both clones share
/// the same version string but `hook_is_current()` cannot detect they are
/// different binaries.
///
/// `skim init` can give the program of an npm install a second path. The path in
/// the platform package is the one that stays the native program after an npm
/// update (see [`super::npm_launcher::platform_binary`]).
///
/// Canonicalize failure (e.g., binary deleted while running) falls back to the
/// raw path from `current_exe()` rather than failing.
pub(crate) fn resolve_skim_binary() -> anyhow::Result<PathBuf> {
    let p = std::env::current_exe().map_err(|e| {
        anyhow::anyhow!(
            "cannot determine the skim binary path: {e}\n\
             hint: re-run `skim init` from the skim binary directly"
        )
    })?;
    let p = std::fs::canonicalize(&p).unwrap_or(p);
    Ok(super::npm_launcher::platform_binary(&p).unwrap_or(p))
}

/// Resolve a symlink to its absolute target path.
///
/// `read_link()` can return relative paths. This helper joins the relative
/// target with the symlink's parent directory, then canonicalizes to get an
/// absolute path.
pub(super) fn resolve_symlink(link: &Path) -> anyhow::Result<PathBuf> {
    let target = std::fs::read_link(link)?;
    if target.is_absolute() {
        Ok(target)
    } else {
        let parent = link.parent().ok_or_else(|| {
            anyhow::anyhow!("symlink has no parent directory: {}", link.display())
        })?;
        let resolved = parent.join(&target);
        std::fs::canonicalize(&resolved).map_err(|e| {
            anyhow::anyhow!(
                "failed to resolve symlink {} -> {}: {}",
                link.display(),
                resolved.display(),
                e
            )
        })
    }
}

// ============================================================================
// Settings I/O helpers (shared by install and uninstall)
// ============================================================================

/// Resolve symlinks on the settings path, returning the original path if not a symlink.
///
/// `pub(crate)` so that the permissions writers follow a symlinked config the
/// same way the hook install does.
pub(crate) fn resolve_real_settings_path(path: &Path) -> anyhow::Result<PathBuf> {
    if path.is_symlink() {
        resolve_symlink(path)
    } else {
        Ok(path.to_path_buf())
    }
}

/// Read and parse a settings.json file, creating an empty object for missing or empty files.
///
/// Rejects files larger than [`super::state::MAX_SETTINGS_SIZE`] to prevent OOM.
///
/// `pub(crate)` so that the permissions writers (cmd/permissions/claude.rs) can
/// reuse this helper without duplicating the size-cap logic.
pub(crate) fn load_or_create_settings(path: &Path) -> anyhow::Result<serde_json::Value> {
    if !path.exists() {
        return Ok(serde_json::Value::Object(serde_json::Map::new()));
    }

    let file_size = std::fs::metadata(path)?.len();
    if file_size > super::state::MAX_SETTINGS_SIZE {
        anyhow::bail!(
            "settings.json is too large ({} bytes, max {} bytes): {}\n\
             hint: This does not look like a valid Claude Code settings file",
            file_size,
            super::state::MAX_SETTINGS_SIZE,
            path.display()
        );
    }

    let contents = std::fs::read_to_string(path)?;
    if contents.trim().is_empty() {
        return Ok(serde_json::Value::Object(serde_json::Map::new()));
    }

    serde_json::from_str(&contents).map_err(|e| {
        anyhow::anyhow!(
            "Failed to parse {}: {}\n\
             hint: Fix the JSON manually, then re-run `skim init`",
            path.display(),
            e
        )
    })
}

/// Atomically write settings JSON through the shared atomic writer.
///
/// A private, exclusively created temporary file receives the data and syncs
/// before rename. On Unix, mode 0600 replaces the mode of an existing settings
/// file too, regardless of the process umask.
///
/// `pub(crate)` so that the permissions writers (cmd/permissions/claude.rs) can
/// reuse this helper without duplicating the atomic-write logic.
pub(crate) fn atomic_write_settings(
    settings: &serde_json::Value,
    path: &Path,
) -> anyhow::Result<()> {
    let pretty = serde_json::to_string_pretty(settings)?;
    #[cfg(unix)]
    let permissions = Some(std::fs::Permissions::from_mode(0o600));
    #[cfg(not(unix))]
    let permissions = None;
    safe_fs::write_atomic(path, &format!("{pretty}\n"), permissions)?;
    Ok(())
}

// ============================================================================
// Guidance content
// ============================================================================

/// The lines that say when to use `skim search`. Every render of the guidance
/// carries them, in the "Search and read" section.
///
/// What an agent trial measured: 14 tasks, two arms (skim and `rg`), three runs
/// of each, against skim 2.11.0. The agents had the "Search and read" section
/// and no line on when to use it. The trial ran twice; the numbers below are
/// from both runs. Each case that the first sentence gives to skim is a
/// measured skim win, so it says "not `rg`" there (D-543).
///
/// - Questions about the callers of a name (3 tasks): skim answered with 1 call
///   (median) where `rg` needed 2 to 10, at a sixth to a third of the tokens,
///   and every skim run was right. On a fourth task `rg` missed the 4 sites of
///   one test file in 3 runs of 3, in both runs; skim was right in 1 of 3 and
///   then 3 of 3 (a skim 3.0.0 re-check: 1 of 3).
/// - The definition of a name (1 task): the same calls and the same right
///   answers, and skim used about 26% fewer tokens in both runs. This is one
///   task, so the text names it beside the callers and makes no larger claim.
/// - One concept, found with a quoted multi-word query: 1 call against 2 for
///   `rg`, at about half the tokens, and every run was right.
/// - A second concept had a file that holds none of the query words: skim was
///   right in 1 or 2 runs of 3, `rg` with several patterns in 3 of 3. This is
///   why the text names the `-E` search, in a sentence of its own and outside
///   the "not `rg`" claim. (A skim 3.0.0 re-check was right in 3 of 3; `rg`
///   was not run again.)
/// - An exact list of lines or files: the test files that call a function, the
///   definition and call lines of a refactor, and the calls of a name with two
///   definitions. `rg` was as right as skim, with the same or fewer calls and
///   12% to 37% fewer tokens. This is why the text gives these lists to `rg`.
/// - `rg` skips hidden files by default and skim searches tracked ones, so the
///   second bullet states that difference.
///
/// Do not write these claims, because the trial gave no support for them or
/// contradicted them: "use skim instead of `rg`" in general; skim to list the
/// test files that call a function; skim to find the sites of a refactor; skim
/// to find a concept whose words are not in the file.
///
/// The text is a constant so that a later change is one edit. The tests check
/// that every render holds it, and that it keeps each measured case.
pub(super) const SEARCH_WHEN: &str = "\
- Use skim, not `rg`, for a name's definition or callers (`skim search NAME`) or a concept's file
  (a quoted multi-word query). If the file may lack the words, add an `-E` search. For exact line or
  file lists, use `rg`.
- Unlike `rg`'s default, it also searches tracked hidden files such as `.env`.";

const GUIDANCE_TITLE: &str = "## Skim — Context-Optimized Code Reading";
const READ_PRINCIPLE: &str = "\
**General principle:** Use skim when structure is sufficient for your task.
If your next step requires the actual content (editing, understanding logic,
debugging), go straight to Read — don't skim first.";
const ONE_TOOL_PER_FILE: &str = "Use one tool per file: skim for structure, Read for content.";
const MODE_ORDER: &str = "# full → minimal → pseudo → structure (default) → signatures → types";
const HEATMAP_WHEN: &str = "\
- Before an edit, use `skim heatmap <file>` for co-change partners, tests, recent fixes and owners.
- Before a refactor or review, check high-churn files.
- For bugs, check fix-after-touch risk.";

/// Render the marked guidance for the readers of the instruction file.
pub(super) fn guidance_content(version: &str, hooks: GuidanceHooks) -> String {
    match hooks {
        GuidanceHooks::Hook => hook_guidance(version),
        GuidanceHooks::NoHook => no_hook_guidance(version),
    }
}

/// Explain rewritten commands and direct readers to the notice when a view differs.
fn hook_guidance(version: &str) -> String {
    format!(
        r#"{GUIDANCE_START} v{version} -->
{GUIDANCE_TITLE}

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

{READ_PRINCIPLE}
{ONE_TOOL_PER_FILE}

```
skim <file>               # or a folder, or 'src/**/*.ts'
skim -n <file>            # structural overview with source line numbers
# --mode, most to least content:
{MODE_ORDER}
```

**Search**
{SEARCH_WHEN}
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

{HEATMAP_WHEN}

`--help` after `skim`, `skim search` or `skim graph` lists the rest.
{GUIDANCE_END}"#
    )
}

/// Show agents without a rewrite hook how to call skim for supported tools.
fn no_hook_guidance(version: &str) -> String {
    format!(
        r#"{GUIDANCE_START} v{version} -->
{GUIDANCE_TITLE}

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

{READ_PRINCIPLE}

Use skim for definitions, folders or spec sections.

### Anti-pattern: skim then Read the same file

If you skim then Read most of the same file, you pay twice.
{ONE_TOOL_PER_FILE}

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
{MODE_ORDER}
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

{SEARCH_WHEN}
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
{HEATMAP_WHEN}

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
{GUIDANCE_END}"#
    )
}

/// The text skim writes to a whole guidance file in `format`: the frontmatter
/// of a file skim owns, then the block. It has no final newline.
pub(super) fn render_file(format: &GuidanceFormat, version: &str) -> String {
    format!(
        "{}{}",
        format.frontmatter.unwrap_or(""),
        guidance_content(version, format.hooks)
    )
}

/// The search section from its heading up to the next section.
#[cfg(test)]
pub(super) fn search_section(content: &str, hooks: GuidanceHooks) -> Vec<&str> {
    let (heading, next) = match hooks {
        GuidanceHooks::Hook => ("**Search**", "**Graph**"),
        GuidanceHooks::NoHook => (
            "### Search and read",
            "### Heatmap — Git History Risk Analysis",
        ),
    };
    content
        .lines()
        .skip_while(|line| *line != heading)
        .take_while(|line| *line != next)
        .collect()
}

/// The section stays short, because every session loads the whole guide.
#[cfg(test)]
pub(super) const MAX_SEARCH_SECTION_LINES: usize = 25;

/// Terms that each search section explains.
#[cfg(test)]
pub(super) const SEARCH_SECTION_NEEDLES: [&str; 6] = [
    "skim search",
    "definition",
    "calls",
    "-E",
    "--symbol",
    "tracked hidden files such as `.env`",
];

// ============================================================================
// Settings backup helper (pub(crate) so permissions writers can reuse it)
// ============================================================================

/// Back up a settings file before first modification.
///
/// Creates `{config_dir}/settings.json.bak` with an exact copy of `real_path`.
pub(crate) fn backup_settings_file(config_dir: &Path, real_path: &Path) -> anyhow::Result<()> {
    backup_config_file(real_path, &config_dir.join(SETTINGS_BACKUP))
}

/// The name of the backup that `skim init` writes next to the config file of
/// `agent`: the file name of that config file with `.bak` added. Cursor gets
/// `hooks.json.bak` and Crush `crush.json.bak`.
pub(super) fn config_backup_name(agent: AgentKind) -> String {
    format!("{}.bak", protocol_for_agent(agent).config_filename())
}

/// Copy `real_path` byte for byte to `backup_path` before a write: the one
/// writer of every config-file backup.
///
/// The backup open refuses a link at the final component of `real_path`.
/// A regular file at `backup_path` is replaced. A link, a folder or
/// any other file at `backup_path` stops the backup with an error, and nothing
/// at that name is changed. A random temporary file in the same folder is
/// created exclusively with mode 0600. The copy syncs before rename, so a failed
/// copy leaves any previous backup intact and never publishes a partial file.
/// Used for config files whose backup is not `settings.json.bak` (Cursor's
/// `hooks.json`, Crush's `crush.json`, Copilot CLI's `permissions-config.json`).
pub(crate) fn backup_config_file(real_path: &Path, backup_path: &Path) -> anyhow::Result<()> {
    let mut source = open_backup_source(real_path)?;
    copy_backup(&mut source, backup_path)
}

/// Publish a complete copy of an opened source. A read or write failure drops
/// the temporary file and leaves the previous backup at its original name.
fn copy_backup(source: &mut impl std::io::Read, backup_path: &Path) -> anyhow::Result<()> {
    check_backup_path(backup_path)?;
    let parent = backup_path.parent().with_context(|| {
        format!(
            "the backup path {} has no parent folder",
            backup_path.display()
        )
    })?;
    let mut backup = tempfile::NamedTempFile::new_in(parent)
        .with_context(|| format!("could not create the backup {}", backup_path.display()))?;
    std::io::copy(source, &mut backup)
        .with_context(|| format!("could not write the backup {}", backup_path.display()))?;
    backup
        .as_file()
        .sync_all()
        .with_context(|| format!("could not sync the backup {}", backup_path.display()))?;
    check_backup_path(backup_path)?;
    backup
        .persist(backup_path)
        .map_err(|e| e.error)
        .with_context(|| format!("could not replace the backup {}", backup_path.display()))?;
    Ok(())
}

/// Open the file to back up. Refuses a link at the last component and anything
/// that is not a regular file.
fn open_backup_source(real_path: &Path) -> anyhow::Result<std::fs::File> {
    let file = match safe_fs::open_no_follow(real_path) {
        Ok(file) => file,
        Err(OpenFailure::Symlink) => anyhow::bail!(
            "settings path became a symlink after resolution: {}\n\
             hint: this may indicate a symlink race; please verify the path manually",
            real_path.display()
        ),
        Err(OpenFailure::Missing) => {
            anyhow::bail!("cannot back up {}: it does not exist", real_path.display())
        }
        Err(OpenFailure::Other(error)) => {
            return Err(error).with_context(|| format!("could not open {}", real_path.display()));
        }
    };
    let is_file = file
        .metadata()
        .with_context(|| format!("could not check {}", real_path.display()))?
        .is_file();
    anyhow::ensure!(
        is_file,
        "cannot back up {}: it is not a regular file",
        real_path.display()
    );
    Ok(file)
}

/// Check without removal: a missing path or regular file can receive a backup.
/// Stop on anything else that exists there, a link included.
fn check_backup_path(backup_path: &Path) -> anyhow::Result<()> {
    match std::fs::symlink_metadata(backup_path) {
        Ok(meta) if meta.file_type().is_file() => Ok(()),
        Ok(_) => anyhow::bail!(
            "the backup path {} is a link or not a regular file, so skim stops.\n\
             hint: remove it, then run the command again",
            backup_path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error)
            .with_context(|| format!("could not check the backup {}", backup_path.display())),
    }
}

/// Allow-list entries as one line of display text, separated by `, `.
///
/// Each control character is shown as an escape (`\u{1b}`, `\n`), so the line
/// shows each entry exactly as the file stores it. Unlike
/// [`crate::cmd::sanitize_for_display`] the whole entry is kept, because these
/// lines tell the user what changes in the allow list.
pub(super) fn display_entries(entries: &[String]) -> String {
    entries
        .iter()
        .map(|entry| entry.escape_debug().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

// ============================================================================
// Interactive prompt helpers
// ============================================================================

/// Prompt the user with "Proceed?" and return `true` if confirmed.
///
/// Uses `inquire::Confirm` when stdin is a terminal (D3) for a polished
/// interactive prompt. Falls back to raw `read_line()` in non-TTY environments
/// (CI, piped input) so automation is never broken.
///
/// Ctrl+C during the `inquire` prompt is treated as `Ok(false)` rather than
/// an error (D4).
pub(super) fn confirm_proceed() -> anyhow::Result<bool> {
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        return confirm_proceed_raw();
    }
    match inquire::Confirm::new("Proceed?")
        .with_default(false)
        .prompt()
    {
        Ok(yes) => Ok(yes),
        Err(inquire::InquireError::OperationCanceled)
        | Err(inquire::InquireError::OperationInterrupted) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Raw (non-TTY) fallback for [`confirm_proceed`].
#[allow(clippy::disallowed_methods)] // TTY interaction: flush after print! before blocking read; bounded init output
fn confirm_proceed_raw() -> anyhow::Result<bool> {
    use std::io::{BufRead, Read, Write};
    print!("Proceed? [y/N] ");
    std::io::stdout().flush()?;
    let mut input = String::new();
    std::io::BufReader::new(std::io::stdin().lock().take(256)).read_line(&mut input)?;
    let trimmed = input.trim().to_lowercase();
    let confirmed = trimmed == "y" || trimmed == "yes";
    if confirmed {
        println!();
    }
    Ok(confirmed)
}

/// Colored status mark re-exported for the `init` module namespace.
pub(super) use crate::cmd::ux::check_mark;

// ============================================================================
// Help text
// ============================================================================

pub(super) fn print_help() {
    println!("skim init");
    println!();
    println!("  Set up skim for your coding agents");
    println!();
    println!("  Claude Code: the hook, which changes commands, and the instructions.");
    println!("  Gemini: instructions and a hook that does not change commands.");
    println!(
        "  Codex: instructions in AGENTS.md. Cursor: a rule file; for the app, use --project."
    );
    println!("  Other agents: instructions. Use skim <tool> where skim has no rewrite hook.");
    println!();
    println!("Usage: skim init [OPTIONS]");
    println!();
    println!("Options:");
    println!("  --global            Install to user-level config directory (default)");
    println!(
        "  --project           Install to project-level config directory (most agents: not in the home folder)"
    );
    println!("  --agent <name>      Set up one agent only (default: each agent that skim finds)");
    println!("                      Supported: claude-code, cursor, gemini, copilot, codex, crush");
    println!(
        "                      If the folder is absent, skim checks PATH for the agent program."
    );
    println!("  --yes, -y           Skip the one uninstall question. Install asks no questions.");
    println!("  --dry-run           Print actions without writing");
    println!("  --uninstall         Remove skim from each agent that it finds. Ask once.");
    println!("  --no-guidance       Skip injecting guidance into agent instruction file");
    println!("  --force             Force uninstall even if hook script was modified");
    println!("  --dev               Install a dev-pinned hook (see Dev Installs below)");
    println!("  --wrappers          Install PATH wrappers in ~/.skim/bin/");
    println!("  --no-wrappers       Do not install PATH wrappers (default)");
    println!("  --permissions       Add allow entries. Type this flag at a terminal.");
    println!("  --no-permissions    Do not add allow entries (default)");
    println!("  --permissions-tier <tier>  Select seed (default), mirror, or blanket");
    println!("  --help, -h          Print help information");
    println!();
    println!("Dev Installs:");
    println!("  --dev marks the installed hook as dev-pinned. The real commit is still");
    println!("  recorded; only the commit-staleness check is waived, so rebuilding in");
    println!("  place no longer forces a full reinstall and `skim doctor` no longer exits");
    println!("  1 for being behind HEAD. Version and binary-path checks are unchanged.");
    println!("  Dev mode is a property of the command, not stored state: running");
    println!("  `skim init` WITHOUT --dev reverts the hook to a strict install and says");
    println!("  so, which is why there is no --undev. `skim doctor` shows a dev-pinned");
    println!("  hook as `dev-pinned` with a ⚠ and never a ✓, printing both the installed");
    println!("  and the running commit.");
    println!();
    println!("Shell Wrappers:");
    println!("  PATH wrappers in ~/.skim/bin/ intercept tool calls from sub-agents that");
    println!("  bypass PreToolUse hooks. Each symlink (e.g. ~/.skim/bin/git) points to");
    println!("  the skim binary; skim detects the tool name from argv[0] and compresses");
    println!("  the output. Add to ~/.zshrc or ~/.bashrc to enable:");
    println!("    export PATH=\"$HOME/.skim/bin:$PATH\"");
    println!("    export SKIM_SESSION_ID=\"<your-session-id>\"  # optional, for analytics");
    println!();
    println!("Examples:");
    // One entry, not two: a bare `skim init` is a single command whose effect on
    // an already-dev-pinned hook is the revert (ADR-019 — dev-ness is a property
    // of the invocation, so the absence of `--dev` IS the revert request). Listing
    // it twice with two descriptions read as two different commands.
    println!("  skim init                          Install for each agent that skim finds;");
    println!("                                     also reverts a dev-pinned hook to strict");
    println!("  skim init --agent claude-code      Install for Claude Code only");
    println!("  skim init --agent cursor --project Set up the instructions for Cursor");
    println!("  skim init --agent gemini           Set up the instructions for Gemini CLI");
    println!("  skim init --project                Install project-level hook");
    println!("  skim init --dev                    Install a dev-pinned hook");
    println!("  skim init --dev --force            Re-stamp a dev-pinned hook");
    println!("  skim init --wrappers               Install with PATH wrappers");
    println!("  skim init --no-wrappers            Install without PATH wrappers");
    println!("  skim init --uninstall              Remove skim hook and wrappers");
    println!("  skim init --uninstall --yes        Uninstall without confirmation");
    println!("  skim init --dry-run                Preview actions without writing");
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    /// Every render skim writes: the hook and no-hook text, plain and with the
    /// frontmatter of a rule file.
    fn all_renders() -> Vec<(&'static str, String)> {
        let mut renders = Vec::new();
        for (name, hooks) in [
            ("hook", GuidanceHooks::Hook),
            ("no-hook", GuidanceHooks::NoHook),
        ] {
            renders.push((name, render_file(&GuidanceFormat::markdown(hooks), "3.0.0")));
            renders.push((
                "rule file",
                render_file(&GuidanceFormat::cursor_rule(hooks), "3.0.0"),
            ));
        }
        renders
    }

    #[test]
    fn hook_guidance_leaves_raw_output_and_token_options_to_the_cli() {
        let content = guidance_content("3.21.0", GuidanceHooks::Hook);
        for option in ["SKIM_PASSTHROUGH", "--tokens"] {
            assert!(!content.contains(option), "the hook guide names {option}");
        }
    }

    #[test]
    fn hook_guidance_matches_the_tested_text() {
        let expected = include_str!("../../../tests/fixtures/cmd/init/hook-guide.md");
        let content = guidance_content("3.21.0", GuidanceHooks::Hook);
        assert_eq!(format!("{content}\n"), expected);
    }

    #[test]
    fn no_hook_guidance_matches_v3_21_0() {
        let expected = include_str!("../../../tests/fixtures/cmd/init/no-hook-guide-v3.21.0.md");
        let content = guidance_content("3.21.0", GuidanceHooks::NoHook);
        assert_eq!(format!("{content}\n"), expected);
    }

    #[test]
    fn no_hook_guidance_keeps_ask_and_deny_rules() {
        let content = guidance_content("3.21.0", GuidanceHooks::NoHook);
        for rule in [
            "For a command with an ask or deny rule, run the plain command.",
            "Never use `skim <tool>` for a command the user refused.",
        ] {
            assert!(content.contains(rule), "missing safety rule: {rule}");
        }
    }

    #[test]
    fn hook_guidance_keeps_the_approved_unchanged_words() {
        let content = guidance_content("3.21.0", GuidanceHooks::Hook);
        for (row, words) in [
            (
                1,
                "<!-- skim-start v3.21.0 -->\n## Skim — Context-Optimized Code Reading",
            ),
            (
                6,
                "`cat` of a code file is not rewritten: the output is the exact file.",
            ),
            (
                11,
                "If compressed output looks incomplete,\ngarbled, or inconsistent with what you expected, flag it to the user\nrather than silently working around it.",
            ),
            (
                13,
                "Do not change permission or allowlist settings yourself to avoid a\nprompt. If a wrapped command is denied when you did not expect it,\nsurface the denial to the user rather than working around it.",
            ),
            (
                15,
                "**General principle:** Use skim when structure is sufficient for your task.\nIf your next step requires the actual content (editing, understanding logic,\ndebugging), go straight to Read — don't skim first.",
            ),
            (
                18,
                "Use one tool per file: skim for structure, Read for content.",
            ),
            (
                27,
                "- Use skim, not `rg`, for a name's definition or callers (`skim search NAME`) or a concept's file\n  (a quoted multi-word query). If the file may lack the words, add an `-E` search. For exact line or\n  file lists, use `rg`.",
            ),
            (
                28,
                "- Unlike `rg`'s default, it also searches tracked hidden files such as `.env`.",
            ),
            (31, "`doc: WORD`: only a comment has it. Check the code."),
            (
                38,
                "- Before an edit, use `skim heatmap <file>` for co-change partners, tests, recent fixes and owners.",
            ),
        ] {
            assert!(content.contains(words), "missing words of plan row {row}");
        }
    }

    /// The hook render: the only one that may speak of the rewrite hook.
    #[test]
    fn test_guidance_content_has_version_markers() {
        let content = guidance_content("2.1.0", GuidanceHooks::Hook);
        assert!(content.starts_with("<!-- skim-start v2.1.0 -->"));
        assert!(content.ends_with("<!-- skim-end -->"));
        assert!(!content.contains("rskim"));
        assert!(!content.contains("Choose ONE tool per file"));
    }

    #[test]
    fn test_hook_guidance_explains_reads_and_the_view_notice() {
        let content = guidance_content("2.1.0", GuidanceHooks::Hook);
        for fact in [
            "A hook may run a shell command as `skim <tool>`: same command, same exit code, shorter output.",
            "`head` and `tail` of a code file, and `cat` of a declaration file, become skim reads.",
            "If a file view, or a view made after the run, differs from the raw text, a `[skim]` line on stderr says so and tells you how to get more.",
        ] {
            assert!(content.contains(fact), "Guidance must say {fact:?}");
        }
    }

    #[test]
    fn test_no_hook_guidance_explains_heatmap_options() {
        let content = guidance_content("3.0.0", GuidanceHooks::NoHook);
        for example in [
            "skim heatmap --detail coupling   # 25 rows of one section",
            "skim heatmap --top 3             # --top sets the rows of every view",
            "skim heatmap --map               # HEAD symbol map: --tokens; no --top",
            "skim heatmap --json              # JSON version 2: compact and capped",
        ] {
            assert_eq!(content.lines().filter(|line| *line == example).count(), 1);
        }
        assert!(!content.contains("agent-friendly"));
        assert!(!content.contains("uncapped"));
    }

    #[test]
    fn test_no_hook_guidance_explains_the_whole_run_token_budget() {
        let content = guidance_content("3.0.0", GuidanceHooks::NoHook);
        assert!(content.contains("one budget covers the whole output of a run"));
    }

    #[test]
    fn test_no_hook_guidance_explains_the_default_character_bound() {
        let content = guidance_content("3.0.0", GuidanceHooks::NoHook);
        for fact in [
            "structural overview, kept under about 29,000 characters",
            "`skim FILE` and `skim -` keep stdout plus its view notice below 29,000 characters.",
            "Source line numbers count",
            "If no view fits, skim cuts whole lines with a hidden-line count",
            "notice names the served view and any cut",
            "`--symbol NAME`",
            "`--max-lines N`",
            "Typed `--mode`",
            "`SKIM_PASSTHROUGH=1` for raw output",
            "`--max-lines`, `--last-lines`, `--tokens` or `--symbol` replace the default bound",
            "Default directory, glob and file list reads have one character limit for the whole run.",
            "Line limits apply per file.",
        ] {
            assert!(
                content.contains(fact),
                "the no-hook render must say {fact:?}"
            );
        }
    }

    /// documentation-14: the guidance's mode ordering is the one output claim in
    /// this template an agent ACTS on — it picks `--mode` from it — so it is
    /// pinned against the code's own total order rather than proofread.
    ///
    /// `Mode::Full.cascade_from_here()` is that order: the same sequence
    /// `Mode::aggressiveness` numbers 0..5, and the sequence the `--tokens`
    /// cascade walks. The RED this replaces shipped `minimal` as LESS content
    /// than `structure`, so an agent asking for a smaller view got a larger one —
    /// the worst failure available to a token-budget tool.
    #[test]
    fn test_guidance_mode_ordering_is_the_codes_own_order() {
        for (name, content) in all_renders() {
            let line = content
                .lines()
                .find(|line| line.starts_with("# full →"))
                .expect("the guidance must carry a mode-ordering line");

            let listed: Vec<&str> = line
                .trim_start_matches("# ")
                .split('→')
                // `structure (default)` — the parenthetical is an annotation, not a
                // mode name, so compare the first token of each cell.
                .filter_map(|cell| cell.split_whitespace().next())
                .collect();

            let expected: Vec<&str> = rskim_core::Mode::Full
                .cascade_from_here()
                .iter()
                .map(|m| m.name())
                .collect();

            assert_eq!(
                listed, expected,
                "guidance mode order must equal Mode::Full.cascade_from_here() in the {name} render: {line}"
            );
        }
    }

    /// The guidance tells an agent how to use `skim search` (#204). The section
    /// stays short, because the whole guidance is loaded into every session.
    #[test]
    fn test_guidance_search_and_read_section_is_present_and_bounded() {
        for hooks in [GuidanceHooks::Hook, GuidanceHooks::NoHook] {
            let name = format!("{hooks:?}");
            let content = guidance_content("3.0.0", hooks);
            let section = search_section(&content, hooks);
            assert!(
                !section.is_empty(),
                "the {name} render needs a search section"
            );
            assert!(
                section.len() <= MAX_SEARCH_SECTION_LINES,
                "the Search and read section of the {name} render has {} lines; the bound is {MAX_SEARCH_SECTION_LINES}",
                section.len()
            );
            let text = section.join("\n");
            for needle in SEARCH_SECTION_NEEDLES {
                assert!(
                    text.contains(needle),
                    "the section of the {name} render must mention {needle:?}"
                );
            }
            assert!(
                text.contains(SEARCH_WHEN),
                "the section of the {name} render must hold the lines on when to search"
            );
        }
    }

    #[test]
    fn test_hook_graph_section_names_the_four_operations_and_the_coverage_limit() {
        let content = guidance_content("3.0.0", GuidanceHooks::Hook);
        let section = content
            .split_once("\n**Graph**\n")
            .unwrap()
            .1
            .split_once("\n\n")
            .unwrap()
            .0;
        assert_eq!(section.lines().count(), 5);
        for fact in [
            "`skim graph callers NAME --depth 2` (at most 3)",
            "`skim graph impact NAME|PATH`",
            "`skim graph path A B`",
            "`skim graph cycles`",
            "`complete: false`: skim did not read all the code. Check with `rg`.",
        ] {
            assert!(section.contains(fact), "no {fact}");
        }
    }

    #[test]
    fn test_guidance_search_explains_doc_words_and_call_assignments() {
        let doc_words = "`doc: WORD`: only a comment has it. Check the code.";
        for (hooks, facts) in [
            (
                GuidanceHooks::Hook,
                &[
                    doc_words,
                    "the calls with the function that holds each",
                    "Quoted words: the best files first, with their definitions.",
                    "and the exit codes. `--root DIR` searches another folder.",
                ][..],
            ),
            (
                GuidanceHooks::NoHook,
                &[
                    doc_words,
                    "(def N)",
                    "Quoted words: any case, exact and rare-word files in turn; no `-C`/`--all`/`--full`.",
                    "A name is case-sensitive.",
                    "Exit codes: 0 match, 1 no match, 2 error.",
                    "`-g '!NAME'` omits files.",
                    "`--tokens N` limits text. `--def --tokens N` shows the best bodies whole.",
                ][..],
            ),
        ] {
            let content = guidance_content("3.0.0", hooks);
            let search = search_section(&content, hooks).join("\n");
            for fact in facts {
                assert!(search.contains(fact), "missing {fact:?} in {hooks:?}");
            }
        }
    }

    /// The when lines are short, name both tools and state the one difference
    /// from `rg` that the trial measured. They do not say to use skim instead of
    /// `rg`.
    #[test]
    fn test_search_when_is_short_and_names_the_tools_and_the_hidden_file_difference() {
        let lines = SEARCH_WHEN.lines().count();
        assert!(
            (2..=4).contains(&lines),
            "the when lines must be 2 to 4 lines, not {lines}"
        );
        assert!(SEARCH_WHEN.contains("`skim search NAME`"));
        assert!(SEARCH_WHEN.contains("`rg`"));
        assert!(SEARCH_WHEN.contains("tracked hidden files such as `.env`"));
        assert!(!SEARCH_WHEN.contains("instead of"));
    }

    /// D-543: the when lines give skim each case that the trial measured as a
    /// skim win, with "not `rg`", and give `rg` the exact lists, where `rg`
    /// tied or won. The `-E` advice is for a case that `rg` won, so it is not
    /// in the "not `rg`" sentence. The lines are no longer than the 304 bytes
    /// before D-543.
    #[test]
    fn test_search_when_names_each_measured_skim_win_and_the_rg_case() {
        for needle in [
            "Use skim, not `rg`,",
            "definition or callers",
            "a quoted multi-word query",
            "add an `-E` search",
            "For exact line or",
            "file lists, use `rg`.",
        ] {
            assert!(SEARCH_WHEN.contains(needle), "no {needle:?}");
        }
        let not_rg_sentence = SEARCH_WHEN.split(". ").next().unwrap_or_default();
        assert!(not_rg_sentence.contains("not `rg`"));
        assert!(
            !not_rg_sentence.contains("-E"),
            "the \"not `rg`\" sentence must not hold the `-E` advice: {not_rg_sentence:?}"
        );
        assert!(
            SEARCH_WHEN.len() <= 304,
            "the when lines have {} bytes; the bound is 304",
            SEARCH_WHEN.len()
        );
    }

    /// Only the hook guide describes how a hook changes commands.
    #[test]
    fn test_no_hook_render_has_no_hook_claim_and_the_hook_render_keeps_them() {
        let hook = guidance_content("3.0.0", GuidanceHooks::Hook);
        let no_hook = guidance_content("3.0.0", GuidanceHooks::NoHook);
        for claim in [
            "A hook may run a shell command as `skim <tool>`",
            "a view made after the run",
            "a `[skim]` line on stderr",
        ] {
            assert!(hook.contains(claim), "the hook render must say {claim:?}");
            assert!(
                !no_hook.contains(claim),
                "the no-hook render must not say {claim:?}"
            );
        }
        assert!(
            !no_hook.to_lowercase().contains("hook"),
            "the no-hook render must not speak of a hook"
        );
    }

    /// Both rules hold for any agent, so every render keeps them: Codex has
    /// seeded permissions even though it has no hook.
    #[test]
    fn test_every_render_keeps_the_permission_line_and_the_flag_it_line() {
        for (name, content) in all_renders() {
            for line in [
                "Do not change permission or allowlist settings",
                "flag it to the user",
            ] {
                assert!(
                    content.contains(line),
                    "the {name} render must keep {line:?}"
                );
            }
        }
    }

    /// Text that costs bytes in every session and tells an agent nothing it
    /// acts on at run time stays cut: the heatmap noise paragraph, the
    /// `head`/`tail` detail, and the 15 lines that the founder cut (D-547,
    /// 2026-12-12) to make room for the graph lines.
    #[test]
    fn test_text_an_agent_does_not_act_on_stays_cut() {
        for (name, content) in all_renders() {
            for cut in [
                "Noise rules hide",
                "`head -20 file.ts` becomes",
                "`--tokens N` counts headers and markers",
                "more declarations win",
                "N is the definition's name line",
                "Python and Go only",
                "Name tests ignore case",
                "callable definitions that listed source files call",
                "are searched and listed",
                "byte-for-byte identical to the raw tool",
                "(explicit files)",
                "terminals, pipes and file redirects",
                "for git-history risk",
                "limits are not known",
                "Unicode scalar values",
                "No index; each query reads files",
                "skip step-down",
            ] {
                assert!(
                    !content.contains(cut),
                    "the {name} render must not hold {cut:?}"
                );
            }
        }
    }

    /// Size limits for version "3.0.0", including rule-file frontmatter.
    const MAX_HOOK_BYTES: usize = 3_073;
    const MAX_HOOK_LINES: usize = 55;
    const MAX_NO_HOOK_BYTES: usize = 4_956;
    const MAX_NO_HOOK_LINES: usize = 120;

    #[test]
    fn test_every_render_is_within_its_bound() {
        for (name, hooks, max_bytes, max_lines) in [
            ("hook", GuidanceHooks::Hook, MAX_HOOK_BYTES, MAX_HOOK_LINES),
            (
                "no-hook",
                GuidanceHooks::NoHook,
                MAX_NO_HOOK_BYTES,
                MAX_NO_HOOK_LINES,
            ),
        ] {
            for format in [
                GuidanceFormat::markdown(hooks),
                GuidanceFormat::cursor_rule(hooks),
            ] {
                let text = render_file(&format, "3.0.0");
                let (bytes, lines) = (text.len(), text.lines().count());
                assert!(
                    bytes <= max_bytes,
                    "the {name} render (rule file: {}) has {bytes} bytes; the bound is {max_bytes}. Cut text before you raise the bound.",
                    format.owned
                );
                assert!(
                    lines <= max_lines,
                    "the {name} render (rule file: {}) has {lines} lines; the bound is {max_lines}. Cut text before you raise the bound.",
                    format.owned
                );
            }
        }
    }

    #[test]
    fn test_the_hook_bound_is_below_the_size_before_the_cuts() {
        const BYTES_BEFORE_THE_CUTS: usize = 7_733;
        const _: () = assert!(MAX_HOOK_BYTES < BYTES_BEFORE_THE_CUTS);
    }

    #[test]
    fn test_cursor_rule_render_has_exactly_one_frontmatter() {
        let content = render_file(&GuidanceFormat::cursor_rule(GuidanceHooks::Hook), "2.1.0");
        assert!(
            content.starts_with("---\n"),
            "Should start with YAML frontmatter"
        );
        assert_eq!(content.matches("alwaysApply: true").count(), 1);
        assert!(content.contains("description:"));
        assert!(content.contains("<!-- skim-start v2.1.0 -->"));
        assert!(content.ends_with("<!-- skim-end -->"));

        let plain = render_file(&GuidanceFormat::markdown(GuidanceHooks::Hook), "2.1.0");
        assert!(plain.starts_with("<!-- skim-start v2.1.0 -->"));
    }

    // ---- atomic_write_settings ----

    #[cfg(unix)]
    #[test]
    fn atomic_settings_write_leaves_a_fixed_temporary_file_untouched() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("settings.json");
        let fixed_tmp = path.with_extension("json.tmp");
        std::fs::write(&path, b"old settings").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::write(&fixed_tmp, b"keep this file").unwrap();
        let settings = serde_json::json!({"hooks": {}});

        atomic_write_settings(&settings, &path).unwrap();

        assert_eq!(
            std::fs::read(&fixed_tmp).unwrap_or_default(),
            b"keep this file"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"hooks\": {}\n}\n"
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_settings_write_leaves_a_fixed_temporary_link_and_its_target_untouched() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("settings.json");
        let fixed_tmp = path.with_extension("json.tmp");
        let target = dir.path().join("outside.txt");
        std::fs::write(&target, b"keep these bytes").unwrap();
        std::os::unix::fs::symlink(&target, &fixed_tmp).unwrap();
        let settings = serde_json::json!({"hooks": {}});

        atomic_write_settings(&settings, &path).unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), b"keep these bytes");
        assert!(
            std::fs::symlink_metadata(&fixed_tmp)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(
            std::fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_file()
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\n  \"hooks\": {}\n}\n"
        );
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    // ---- backup_settings_file ----

    #[test]
    fn test_backup_settings_file_creates_backup() {
        let dir = tempfile::TempDir::new().unwrap();
        let settings = dir.path().join("settings.json");
        std::fs::write(&settings, b"{\"key\":\"value\"}").unwrap();

        backup_settings_file(dir.path(), &settings).unwrap();

        let backup = dir.path().join(SETTINGS_BACKUP);
        assert!(backup.exists(), "backup file must be created");
        let backup_bytes = std::fs::read(&backup).unwrap();
        assert_eq!(
            backup_bytes, b"{\"key\":\"value\"}",
            "backup must be a byte-exact copy"
        );
    }

    // ---- backup_config_file ----

    /// Serve some bytes, then fail: a copy must not publish that partial prefix.
    struct FailedBackupRead {
        prefix: std::io::Cursor<&'static [u8]>,
    }

    impl std::io::Read for FailedBackupRead {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let count = std::io::Read::read(&mut self.prefix, buffer)?;
            if count == 0 {
                Err(std::io::Error::other("backup read failed"))
            } else {
                Ok(count)
            }
        }
    }

    #[test]
    fn failed_backup_copy_keeps_the_previous_backup_byte_for_byte() {
        let (dir, _source, backup) = backup_fixture();
        std::fs::write(&backup, b"previous complete backup").unwrap();
        let mut source = FailedBackupRead {
            prefix: std::io::Cursor::new(b"partial new backup"),
        };

        let result = copy_backup(&mut source, &backup);

        assert!(result.is_err());
        assert_eq!(std::fs::read(&backup).unwrap(), b"previous complete backup");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn failed_backup_copy_leaves_no_partial_backup_at_a_new_name() {
        let (dir, _source, backup) = backup_fixture();
        let mut source = FailedBackupRead {
            prefix: std::io::Cursor::new(b"partial new backup"),
        };

        let result = copy_backup(&mut source, &backup);

        assert!(result.is_err());
        assert!(
            !backup.exists(),
            "a partial copy must not reach the backup name"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// A source file and a backup path in a fresh folder.
    fn backup_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::TempDir::new().unwrap();
        let source = dir.path().join("hooks.json");
        std::fs::write(&source, b"{\"new\":true}").unwrap();
        let backup = dir.path().join("hooks.json.bak");
        (dir, source, backup)
    }

    #[test]
    fn a_regular_backup_that_exists_is_replaced_by_the_new_copy() {
        let (_dir, source, backup) = backup_fixture();
        std::fs::write(&backup, b"older backup that is longer than the new file").unwrap();

        backup_config_file(&source, &backup).unwrap();

        assert_eq!(std::fs::read(&backup).unwrap(), b"{\"new\":true}");
    }

    #[cfg(unix)]
    #[test]
    fn a_new_backup_is_private_to_its_owner_whatever_the_mode_of_the_source() {
        let (_dir, source, backup) = backup_fixture();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o644)).unwrap();

        backup_config_file(&source, &backup).unwrap();

        let mode = std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_at_the_backup_name_stops_the_backup_and_its_target_stays_unchanged() {
        let (dir, source, backup) = backup_fixture();
        let victim = dir.path().join("victim.txt");
        std::fs::write(&victim, b"not a backup").unwrap();
        std::os::unix::fs::symlink(&victim, &backup).unwrap();

        let error = backup_config_file(&source, &backup).unwrap_err();

        assert!(error.to_string().contains("hooks.json.bak"), "{error}");
        assert_eq!(std::fs::read(&victim).unwrap(), b"not a backup");
        assert!(
            std::fs::symlink_metadata(&backup)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link must stay where it was"
        );
    }

    #[test]
    fn a_folder_at_the_backup_name_stops_the_backup() {
        let (_dir, source, backup) = backup_fixture();
        std::fs::create_dir(&backup).unwrap();

        let error = backup_config_file(&source, &backup).unwrap_err();

        assert!(error.to_string().contains("hooks.json.bak"), "{error}");
        assert!(backup.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_as_the_source_stops_the_backup_and_no_backup_is_made() {
        let (dir, _source, backup) = backup_fixture();
        let target = dir.path().join("real.json");
        std::fs::write(&target, b"{}").unwrap();
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let error = backup_config_file(&link, &backup).unwrap_err();

        assert!(error.to_string().contains("became a symlink"), "{error}");
        assert!(!backup.exists());
    }

    #[test]
    fn the_backup_name_follows_the_config_file_of_each_agent() {
        let names: Vec<(AgentKind, String)> = AgentKind::all_supported()
            .iter()
            .map(|&agent| (agent, config_backup_name(agent)))
            .collect();

        for (agent, name) in names {
            let expected = match agent {
                AgentKind::Cursor => "hooks.json.bak",
                AgentKind::Crush => "crush.json.bak",
                AgentKind::ClaudeCode
                | AgentKind::GeminiCli
                | AgentKind::CodexCli
                | AgentKind::CopilotCli => "settings.json.bak",
            };
            assert_eq!(name, expected, "backup name of {agent:?}");
        }
    }

    #[test]
    fn test_load_or_create_settings_missing_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("does-not-exist.json");
        let result = load_or_create_settings(&path).unwrap();
        assert!(result.is_object());
        assert!(result.as_object().unwrap().is_empty());
    }

    #[test]
    fn test_load_or_create_settings_empty_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "  \n").unwrap();
        let result = load_or_create_settings(&path).unwrap();
        assert!(result.is_object());
        assert!(result.as_object().unwrap().is_empty());
    }
}
