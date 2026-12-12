//! Shared helper functions and constants for `skim init`.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::Context as _;

use super::guidance_block::{GuidanceFormat, GuidanceHooks};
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
/// Canonicalize failure (e.g., binary deleted while running) falls back to the
/// raw path from `current_exe()` rather than failing.
pub(crate) fn resolve_skim_binary() -> anyhow::Result<PathBuf> {
    let p = std::env::current_exe().map_err(|e| {
        anyhow::anyhow!(
            "cannot determine the skim binary path: {e}\n\
             hint: re-run `skim init` from the skim binary directly"
        )
    })?;
    Ok(std::fs::canonicalize(&p).unwrap_or(p))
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

/// The lines that say when to use `skim graph` and not `skim search`. Every
/// render carries them, as the last bullet of the "Search and read" section,
/// so that the search bullets (views, flags, exit codes) do not read as graph
/// facts.
///
/// `skim search NAME` lists the direct callers of a name, so this text names
/// only what one search does not give: callers more than one hop away, the uses
/// of a name or of the declarations of a file, and a call chain between two
/// names. Flags and limits stay in `skim graph --help`.
///
/// No agent trial measured `skim graph`, so the text says what each operation
/// lists and makes no claim of a win over `rg` or `skim search`. The claims
/// that [`SEARCH_WHEN`] forbids apply here too.
pub(super) const GRAPH_WHEN: &str = "\
- For callers 2 or 3 hops away, use `skim graph callers NAME --depth 2|3`. For the uses of a name or of a file's
  declarations, use `skim graph impact NAME|PATH`. For a call chain, use `skim graph path A B`.";

/// The opening lines of a render for an agent with a skim hook.
const HOOK_INTRO: &str = "\
`skim` is installed and a rewrite hook is active that automatically optimizes
shell commands. For explicit use, call `skim` via Bash.";

/// The opening line of a render for an agent with no skim hook.
const NO_HOOK_INTRO: &str = "`skim` is installed. Call `skim` via Bash.";

/// What a hook render says about the rewrite hook, the after-run view and the
/// allowlist. It ends with a blank line.
const HOOK_NOTES: &str = "\
### Command wrapping

The rewrite hook may also wrap supported shell commands (`ls`, `wc`,
`git diff`, `gh`, test runners, ...) as `skim <tool>`: the same command
runs with the same arguments and exit code, and skim compresses its
output. Seeing `skim ls` run in place of `ls` is expected behavior, not
an error. Search commands (`grep`, `rg`) are also wrapped but pass through
output byte-for-byte identical to the raw tool, with no compression.
File reads (`cat`, `head`, `tail` on code files) are rewritten
into direct skim reads (example: `cat file.ts` becomes
`skim file.ts --mode=pseudo`), so the output is a structured view, not
raw file contents; seeing `skim` run in place of the original command
is expected.
Hook file rewrites select modes or line limits, so the default character bound does not apply.

Compression changes how results are presented, and rewritten file reads
show a structured view rather than exact file contents; skim prints a
one-line stderr notice whenever the view it served differs from the raw
file. If compressed output ever looks incomplete,
garbled, or inconsistent with what you expected, flag it to the user
rather than silently working around it.

At install time the user may have approved a small allowlist of
these skim-wrapped commands, so some run without asking again while
others still prompt for approval — both are intended.
Do not change permission or allowlist settings yourself to avoid a
prompt. If a wrapped command is denied when you did not expect it,
surface the denial to the user rather than working around it.

In Claude Code auto mode, skim can also compress the output of some Bash
commands after they run. A `[skim]` line on stderr names such a view and
tells you how to get the raw output.

";

/// What a no-hook render says in place of [`HOOK_NOTES`]: no claim about a
/// hook, but the two rules that hold for any agent. It ends with a blank line.
const NO_HOOK_NOTES: &str = "\
Compression changes how results are presented: skim shows a structured view,
not exact file contents. If compressed output ever looks incomplete,
garbled, or inconsistent with what you expected, flag it to the user
rather than silently working around it.

The user may have approved a small allowlist of skim commands.
Do not change permission or allowlist settings yourself to avoid a
prompt. If a skim command is denied when you did not expect it,
surface the denial to the user rather than working around it.

";

/// Generate the skim guidance section content with version markers.
///
/// Principle-based guidance that helps agents decide when skim adds value
/// vs when to Read directly. `hooks` says whether the text may speak of the
/// skim rewrite hook.
pub(super) fn guidance_content(version: &str, hooks: GuidanceHooks) -> String {
    let (intro, notes) = match hooks {
        GuidanceHooks::Hook => (HOOK_INTRO, HOOK_NOTES),
        GuidanceHooks::NoHook => (NO_HOOK_INTRO, NO_HOOK_NOTES),
    };
    format!(
        r#"<!-- skim-start v{version} -->
## Skim — Context-Optimized Code Reading

{intro}

### What skim does

Skim shows code and prose **structure**: signatures, types, headings and definitions. Use `-n` / `--line-numbers` for source line numbers.

{notes}### When to use skim

**General principle:** Use skim when structure is sufficient for your task.
If your next step requires the actual content (editing, understanding logic,
debugging), go straight to Read — don't skim first.

Use skim to find definitions, survey directories or find spec sections.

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
skim file1.ts file2.ts           # multi-file scan (explicit files)
skim src/                        # all files in directory recursively
skim <file> --max-lines 50       # cap output with AST-aware truncation
skim <file> --tokens 500         # one budget covers the whole output of a run

# Modes (most to least content; also the --tokens escalation order):
# full → minimal → pseudo → structure (default) → signatures → types
skim <file> --mode=types         # type definitions only
skim <file> --mode=signatures    # function/method signatures only
skim <file> --mode=pseudo        # logic without syntactic noise
```

`--tokens N` counts headers and markers, not stderr. For tiny multi-file budgets, the omitted-files line can exceed N; no file content prints.

### Default output limit

Default `skim FILE` and `skim -` keep stdout plus its view notice below 29,000 characters (Unicode scalar values, not bytes). Source line numbers count.
Default directory, glob and file list reads have one character limit for the whole run. The same limit counts headers and the view notice.
The bound applies to terminals, pipes and file redirects. Skim tries structure, signatures, then types and skips empty views. Of signatures and types, more declarations win.
JSON/YAML/TOML skip step-down. If none fits, skim cuts whole lines with a hidden-line count. A run can also omit trailing files.
The notice names the served view and any cut.

Typed `--mode`, `--max-lines`, `--last-lines`, `--tokens` or `--symbol` replace the default bound. Line limits apply per file.
Use `--symbol NAME` (file only) or `--max-lines N` for more. Use `SKIM_PASSTHROUGH=1` for raw output.
Other agents' limits are not known.

### Search and read

No index; each query reads files.

{search_when}
- One identifier: definition range, then calls with their function. Other roles: counts (`--all` lists them).
- Quoted words: all-word files first; no `-C`/`--all`/`--full`. Rank: file kind, file-name word, count.
  Name tests ignore case and match whole tokens. Fewer-word files follow if fewer than 3 hold all words.
  It lists, by name, callable definitions that listed source files call whose names hold a query word.
- `-E 'regex'`, `-i`, `-S`, `-w`, `-g GLOB`, `-t TYPE`, `-C N`, `-l`, `-c`: as in `rg`. Default: literal, case sensitive.
- Roles use syntax, not types. With several definitions, calls that fit the one definition in their file show `(def N)`.
  N is the definition's name line. Plain calls: free function, no import of that name; `self`/`this`/`Self`: method.
  Rust, TypeScript, JavaScript, Python and Go only. If assigned, the note counts assigned and other call lines.
- `skim FILE --symbol NAME`: raw source lines of one declaration.
- Exit codes: 0 a line matched, 1 no match, 2 an error.
- Tracked hidden and secret-bearing files (`.env`, key files) are searched and listed. `-g '!NAME'` omits one.
{graph_when}

### Heatmap — Git History Risk Analysis

Use `skim heatmap` for git-history risk.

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
<!-- skim-end -->"#,
        search_when = SEARCH_WHEN,
        graph_when = GRAPH_WHEN,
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

/// The lines of the "Search and read" section of a render: from its heading up
/// to, and not including, the next `### ` heading.
#[cfg(test)]
pub(super) fn search_section(content: &str) -> Vec<&str> {
    content
        .lines()
        .skip_while(|l| *l != "### Search and read")
        .enumerate()
        .take_while(|(i, l)| *i == 0 || !l.starts_with("### "))
        .map(|(_, l)| l)
        .collect()
}

/// The section stays short, because the whole guidance is loaded into every
/// session.
#[cfg(test)]
pub(super) const MAX_SEARCH_SECTION_LINES: usize = 25;

/// What the "Search and read" section of every render must mention.
#[cfg(test)]
pub(super) const SEARCH_SECTION_NEEDLES: [&str; 8] = [
    "skim search",
    "definition",
    "calls",
    "-E",
    "--symbol",
    "Exit codes: 0",
    "Tracked hidden and secret-bearing files (`.env`, key files) are searched and listed.",
    "-g '!NAME'",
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
        .with_default(true)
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
    print!("Proceed? [Y/n] ");
    std::io::stdout().flush()?;
    let mut input = String::new();
    std::io::BufReader::new(std::io::stdin().lock().take(256)).read_line(&mut input)?;
    let trimmed = input.trim().to_lowercase();
    let confirmed = trimmed.is_empty() || trimmed == "y" || trimmed == "yes";
    if confirmed {
        println!();
    }
    Ok(confirmed)
}

/// Gate agent-permission seeding on explicit human consent at a TTY.
///
/// # Security contract
///
/// TTY-gating is the **primary defense** against prompt-injected agent
/// self-grant: if stdin is not an interactive terminal (CI, piped input,
/// sub-agent invocation), this function refuses immediately and returns
/// `false` — no I/O, no prompt, no grant.
///
/// Residual pty risk: a malicious agent that already controls the pty can
/// simulate keystrokes. This attack requires prior execution compromise, which
/// is outside the install-time threat model. Defense-in-depth controls (sidecar
/// manifests, per-tool scope) limit blast radius.
///
/// # Bypass prohibition
///
/// The `--yes` flag is for hook uninstall confirmation only. It does NOT bypass
/// this function — callers invoke `confirm_grant` unconditionally
/// whenever permissions are requested. Do NOT add a flag parameter that skips
/// the TTY check.
///
/// # Return value
///
/// Returns `true` only when stdin is an interactive TTY **and** the user
/// explicitly types `y` or `yes` (case-insensitive). Returns `false` for:
/// - Non-TTY stdin (CI, pipes, agent invocations).
/// - Empty input (default is deny).
/// - Anything other than `y` / `yes`.
/// - EOF before a response.
/// - Any I/O error.
///
/// # Arguments
///
/// - `agent_label` — human-readable agent name for the prompt (e.g. "Claude Code").
/// - `config_file` — exact path of the file that will be modified.
/// - `entries` — each entry that will be added, printed in full with each
///   control character shown as an escape.
/// - `removed` — entries that skim no longer seeds and that are removed with
///   or without consent; printed the same way, so the user knows the answer
///   does not keep them. Empty for most runs.
#[allow(clippy::disallowed_methods)] // TTY interaction: flush after print! before blocking read; bounded init output
pub(crate) fn confirm_grant(
    agent_label: &str,
    config_file: &Path,
    entries: &[String],
    removed: &[String],
) -> bool {
    use std::io::{BufRead, IsTerminal, Read, Write};

    // Non-TTY: refuse immediately without printing anything.
    // This is the non-negotiable first gate — no prompt on pipes or sub-agents.
    if !std::io::stdin().is_terminal() {
        return false;
    }

    // Print the consent prompt.
    println!();
    println!(
        "skim wants to add allow-list entries to: {}",
        config_file.display()
    );
    println!("  Agent:  {agent_label}");
    println!("  Entries to add ({} total):", entries.len());
    for entry in entries {
        println!("    {}", entry.escape_debug());
    }
    if !removed.is_empty() {
        println!(
            "  Entries that skim no longer seeds, removed with or without consent ({} total):",
            removed.len()
        );
        for entry in removed {
            println!("    {}", entry.escape_debug());
        }
    }
    println!();
    println!("These entries grant skim read-only tool permissions at install time.");
    println!("skim never modifies permissions at runtime — only `skim init` does.");
    println!();

    print!("Grant these permissions? [y/N] ");
    if std::io::stdout().flush().is_err() {
        return false;
    }

    let mut input = String::new();
    // Read at most 64 bytes — a valid answer is always short.
    let n = match std::io::BufReader::new(std::io::stdin().lock().take(64)).read_line(&mut input) {
        Ok(n) => n,
        Err(_) => return false,
    };

    // EOF on a TTY (n == 0) → deny.
    if n == 0 {
        return false;
    }

    let trimmed = input.trim().to_ascii_lowercase();
    trimmed == "y" || trimmed == "yes"
}

/// Colored status mark re-exported for the `init` module namespace.
pub(super) use crate::cmd::ux::check_mark;

// ============================================================================
// Help text
// ============================================================================

pub(super) fn print_help() {
    println!("skim init");
    println!();
    println!("  Install skim as an agent hook for automatic command rewriting");
    println!();
    println!("Usage: skim init [OPTIONS]");
    println!();
    println!("Options:");
    println!("  --global            Install to user-level config directory (default)");
    println!("  --project           Install to project-level config directory");
    println!("  --agent <name>      Target agent (default: claude-code)");
    println!("                      Supported: claude-code, cursor, gemini, copilot, codex, crush");
    println!(
        "  --yes, -y           Skip confirmation (uninstall only; install is always non-interactive)"
    );
    println!("  --dry-run           Print actions without writing");
    println!("  --uninstall         Remove hook and clean up");
    println!("  --no-guidance       Skip injecting guidance into agent instruction file");
    println!("  --force             Force uninstall even if hook script was modified");
    println!("  --dev               Install a dev-pinned hook (see Dev Installs below)");
    println!("  --wrappers          Install PATH wrappers in ~/.skim/bin/ (skip prompt)");
    println!("  --no-wrappers       Skip PATH wrapper installation (skip prompt)");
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
    println!("  skim init                          Install for Claude Code (recommended);");
    println!("                                     also reverts a dev-pinned hook to strict");
    println!("  skim init --agent cursor           Install for Cursor");
    println!("  skim init --agent gemini           Install for Gemini CLI");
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

    /// The hook render: the only one that may speak of the rewrite hook.
    #[test]
    fn test_guidance_content_has_version_markers() {
        let content = guidance_content("2.1.0", GuidanceHooks::Hook);
        assert!(content.starts_with("<!-- skim-start v2.1.0 -->"));
        assert!(content.ends_with("<!-- skim-end -->"));
        // Version appears in the skim-start marker
        assert!(content.contains("v2.1.0"));
        // Principle-based guidance
        assert!(content.contains("When to use skim"));
        assert!(content.contains("General principle"));
        assert!(content.contains("Anti-pattern: skim then Read"));
        // Quick reference covers new features
        assert!(content.contains("--tokens"));
        assert!(content.contains("--max-lines"));
        assert!(content.contains("--mode=types"));
        // No prescriptive decision table
        assert!(!content.contains("Choose ONE tool per file"));
        // The default view limit needs an explicit raw-output remedy.
        assert!(content.contains("`SKIM_PASSTHROUGH=1` for raw output"));
        // The after-run view of auto mode points at its stderr line for raw output.
        assert!(
            content.contains("In Claude Code auto mode")
                && content.contains("tells you how to get the raw output"),
            "Guidance must say that auto mode can compress output after the run"
        );
        // Command wrapping section explains that the rewrite hook may wrap
        // supported tools and that agents should flag garbled output to the user.
        assert!(
            content.contains("### Command wrapping"),
            "Guidance must contain '### Command wrapping' section"
        );
        assert!(
            content.contains("wrap supported shell commands"),
            "Guidance must explain which commands the hook may wrap"
        );
        assert!(
            content.contains("flag it to the user"),
            "Guidance must instruct agents to flag garbled compressed output"
        );
        // Permissions-awareness: agents must not change permission/allowlist settings
        assert!(
            content.contains("Do not change permission or allowlist settings"),
            "Guidance must instruct agents not to change permission or allowlist settings"
        );
        // No rskim mention in guidance body
        assert!(!content.contains("rskim"));
        // cat/head/tail file reads are described as rewritten into direct skim reads
        assert!(
            content.contains("`cat`, `head`, `tail`"),
            "Guidance must mention cat/head/tail file reads"
        );
        // Wording must convey that output is not raw file contents
        assert!(
            content.contains("not") && content.contains("raw"),
            "Guidance must explain that rewritten file reads are not raw file contents"
        );
        // stderr notice described
        assert!(
            content.contains("stderr notice"),
            "Guidance must mention the stderr notice emitted when view differs"
        );
        // Old incorrect wording must be gone
        assert!(
            !content.contains("does not change what the command did"),
            "Old incorrect claim must be replaced with corrected wording"
        );
        // Heatmap section present with key content
        assert!(content.contains("Heatmap"));
        assert!(content.contains("skim heatmap"));
        assert!(content.contains("risk"));
        // The heatmap reference names the short view's flags and does not
        // call the insights JSON "agent-friendly".
        assert!(content.contains("skim heatmap --detail"));
        assert!(!content.contains("agent-friendly"));
        // Keep the established row-cap and JSON examples. The map line names its exception.
        assert!(
            content
                .contains("skim heatmap --top 3             # --top sets the rows of every view\n")
        );
        assert!(
            content.contains(
                "skim heatmap --json              # JSON version 2: compact and capped\n"
            )
        );
        assert!(!content.contains("uncapped"));
    }

    #[test]
    fn test_every_render_names_the_token_bounded_heatmap_map() {
        let map_line = "skim heatmap --map               # HEAD symbol map: --tokens; no --top";
        for (name, content) in all_renders() {
            assert_eq!(
                content.lines().filter(|line| *line == map_line).count(),
                1,
                "the {name} render must have one map line"
            );
        }
    }

    #[test]
    fn test_guidance_explains_the_whole_run_token_budget_in_every_render() {
        for (name, content) in all_renders() {
            for fact in [
                "one budget covers the whole output of a run",
                "`--tokens N` counts headers and markers",
                "the omitted-files line can exceed N; no file content prints",
            ] {
                assert!(
                    content.contains(fact),
                    "the {name} render must say {fact:?}"
                );
            }
        }
    }

    #[test]
    fn test_guidance_explains_the_default_character_bound_in_every_render() {
        for (name, content) in all_renders() {
            for fact in [
                "structural overview, kept under about 29,000 characters",
                "`skim FILE` and `skim -` keep stdout plus its view notice below 29,000",
                "characters (Unicode scalar values, not bytes)",
                "Source line numbers count",
                "terminals, pipes and file redirects",
                "structure, signatures, then types",
                "skips empty views",
                "Of signatures and types, more declarations win",
                "JSON/YAML/TOML skip step-down",
                "skim cuts whole lines with a hidden-line count",
                "notice names the served view and any cut",
                "`--symbol NAME`",
                "`--max-lines N`",
                "Typed `--mode`",
                "`SKIM_PASSTHROUGH=1` for raw output",
                "`--max-lines`, `--last-lines`, `--tokens` or `--symbol` replace the default bound",
                "Default directory, glob and file list reads have one character limit for the whole run.",
                "Line limits apply per file.",
                "Other agents' limits are not known",
            ] {
                assert!(
                    content.contains(fact),
                    "the {name} render must say {fact:?}"
                );
            }
        }
        assert!(
            guidance_content("3.0.0", GuidanceHooks::Hook)
                .contains("Hook file rewrites select modes or line limits")
        );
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
                .skip_while(|l| !l.starts_with("# Modes ("))
                .nth(1)
                .expect("the guidance must carry a mode-ordering line under its header");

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
        for (name, content) in all_renders() {
            let section = search_section(&content);
            assert!(
                !section.is_empty(),
                "the {name} render needs a Search and read section"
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
            assert!(
                text.trim_end().ends_with(GRAPH_WHEN),
                "the section of the {name} render must end with the lines on when to use graph"
            );
        }
    }

    /// The graph lines stay short (D-543: one or two lines), name the three
    /// operations, and make no claim that the trial of [`SEARCH_WHEN`] forbids.
    #[test]
    fn test_graph_when_is_short_and_names_the_three_operations() {
        let lines = GRAPH_WHEN.lines().count();
        assert!(
            (1..=2).contains(&lines),
            "the graph lines must be 1 or 2 lines, not {lines}"
        );
        let chars = GRAPH_WHEN.chars().count();
        assert!(
            chars <= 250,
            "the graph lines have {chars} characters; the bound is 250"
        );
        for operation in [
            "`skim graph callers NAME --depth 2|3`",
            "`skim graph impact NAME|PATH`",
            "`skim graph path A B`",
        ] {
            assert!(GRAPH_WHEN.contains(operation), "no {operation}");
        }
        for claim in ["instead of", "refactor"] {
            assert!(!GRAPH_WHEN.contains(claim), "the graph lines say {claim:?}");
        }
    }

    #[test]
    fn test_guidance_search_describes_name_links_rank_and_call_assignments() {
        for (name, content) in all_renders() {
            let text = search_section(&content).join("\n");
            let missing: Vec<_> = [
                "file kind, file-name word, count",
                "Name tests ignore case and match whole tokens",
                "lists, by name, callable definitions",
                "(def N)",
                "N is the definition's name line",
                "Plain calls: free function, no import of that name",
                "`self`/`this`/`Self`: method",
                "Rust, TypeScript, JavaScript, Python and Go only",
                "If assigned, the note counts assigned and other call lines",
                "Quoted words: all-word files first; no `-C`/`--all`/`--full`.",
            ]
            .into_iter()
            .filter(|needle| !text.contains(needle))
            .collect();
            assert!(
                missing.is_empty(),
                "the search section of the {name} render must mention {missing:?}"
            );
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

    /// An agent with no skim hook gets no claim about a hook. The hook render
    /// keeps every one of them.
    #[test]
    fn test_no_hook_render_has_no_hook_claim_and_the_hook_render_keeps_them() {
        let hook = guidance_content("3.0.0", GuidanceHooks::Hook);
        let no_hook = guidance_content("3.0.0", GuidanceHooks::NoHook);
        for claim in [
            "### Command wrapping",
            "rewrite hook",
            "wrap supported shell commands",
            "In Claude Code auto mode",
            "stderr notice",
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

    /// The heatmap noise paragraph and the `head`/`tail` detail cost bytes in
    /// every session and tell an agent nothing it acts on.
    #[test]
    fn test_the_heatmap_noise_paragraph_and_the_head_tail_detail_are_cut() {
        for (name, content) in all_renders() {
            for cut in ["Noise rules hide", "`head -20 file.ts` becomes"] {
                assert!(
                    !content.contains(cut),
                    "the {name} render must not hold {cut:?}"
                );
            }
        }
    }

    /// Bounds on each render, in bytes and lines, with rule-file frontmatter.
    /// Keep the guidance within these bounds for version "3.0.0". Cut text
    /// rather than raise a bound.
    ///
    /// The founder approved one raise (D-543, 2026-12-12), for the graph lines
    /// ([`GRAPH_WHEN`]) only: from 7,168 and 5,888 bytes to the exact size of
    /// each render with those lines. No byte is free.
    const MAX_HOOK_BYTES: usize = 7_373;
    const MAX_HOOK_LINES: usize = 150;
    const MAX_NO_HOOK_BYTES: usize = 6_037;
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

    // ---- confirm_grant — non-TTY refusal ----

    /// The test harness stdin is never a TTY, so confirm_grant must return false
    /// immediately without blocking on a read.
    #[test]
    fn test_confirm_grant_refuses_non_tty() {
        // In a test harness stdin is not a TTY. confirm_grant must return false
        // without blocking. We pass nonsense entries — they must not be written
        // to anything because the function exits before any output or read.
        let dir = tempfile::TempDir::new().unwrap();
        let config_file = dir.path().join("settings.json");
        let entries = vec!["Bash(skim df:*)".to_string()];
        let result = confirm_grant("Claude Code", &config_file, &entries, &[]);
        assert!(
            !result,
            "confirm_grant must return false in a non-TTY context"
        );
    }

    /// Multiple calls must all refuse consistently — confirm_grant must not
    /// change state or block on repeated invocations in a non-TTY context.
    #[test]
    fn test_confirm_grant_non_tty_is_idempotent() {
        let dir = tempfile::TempDir::new().unwrap();
        let config_file = dir.path().join("settings.json");
        let entries = vec![
            "Bash(skim grep:*)".to_string(),
            "Bash(skim ls:*)".to_string(),
        ];
        for _ in 0..3 {
            assert!(
                !confirm_grant("Claude Code", &config_file, &entries, &[]),
                "confirm_grant must consistently return false in non-TTY context"
            );
        }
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
