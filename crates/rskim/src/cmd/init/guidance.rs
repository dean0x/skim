//! Guidance injection and removal for `skim init`.
//!
//! Handles reading, writing, and updating the skim guidance section in agent
//! instruction files (CLAUDE.md, .cursorrules, skim.mdc, etc.). The shape of a
//! file and the currency of its block are decided in `guidance_block.rs`.

use std::path::{Path, PathBuf};

use anyhow::Context as _;

use super::guidance_block::{
    BlockStatus, GuidanceFormat, GuidanceHooks, block_status, find_skim_section, skim_shaped,
    splice, strip_section, strip_skim_section,
};
use super::guidance_path::{
    GlobalPathRefusal, GuidanceScope, PathRefusal, ResolvedPath, guidance_file_key,
    require_absolute_global, resolve_guidance_path,
};
use super::helpers::{check_mark, guidance_content, render_file};
use super::old_entries::Cleanup;
use crate::cmd::display_path;
use crate::cmd::execution::write_line_to_stderr;
use crate::cmd::hooks::protocol_for_agent;
use crate::cmd::safe_fs::{self, ReadFailure};
use crate::cmd::session::{AgentKind, DetectionEnv};

/// Maximum byte size for an instruction file before we skip reading it.
/// Prevents unbounded allocations on corrupted or adversarially crafted files.
pub(super) const MAX_INSTRUCTION_FILE_SIZE: u64 = 1_048_576; // 1 MiB

// ============================================================================
// The guidance target
// ============================================================================

/// A guidance file that skim may read and write: where it is, how to show it,
/// and what skim writes to it.
///
/// [`guidance_target`] is the one place that builds it. The install gate, the
/// writer, the remover and the dry-run all use it, so they agree on the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GuidanceTarget {
    /// The file to open and write. Absolute. A link at the file name is
    /// already followed.
    pub(super) path: PathBuf,
    /// The path to show in messages.
    pub(super) shown: PathBuf,
    /// The layout and the text of the file, taken from the resolved `path`.
    pub(super) format: GuidanceFormat,
}

impl GuidanceTarget {
    /// The text skim writes to a new file for `version`: the frontmatter of a
    /// file skim owns, then the block.
    ///
    /// This is the one place that chooses the text. It looks at the resolved
    /// path of the file, so two agents that share a file get the same text.
    pub(super) fn render(&self, version: &str) -> String {
        render_file(&self.format, version)
    }

    /// The block skim writes to this file for `version`, without frontmatter.
    pub(super) fn block(&self, version: &str) -> String {
        guidance_content(version, self.format.hooks)
    }
}

/// Why [`guidance_target`] gives no target.
#[derive(Debug)]
pub(super) enum TargetRefusal {
    /// A global path or a config-folder variable is wrong. The command stops
    /// before it writes anything.
    Stop(GlobalPathRefusal),
    /// This one file is left alone. The command goes on without it.
    Skip(PathRefusal),
}

impl TargetRefusal {
    /// Report the refusal. A skip prints one `Note:` line that names the file
    /// and returns `Ok`. A stop returns the error.
    pub(super) fn report(self) -> anyhow::Result<()> {
        match self {
            Self::Skip(refusal) => {
                println!("  Note: {refusal}");
                Ok(())
            }
            Self::Stop(refusal) => Err(refusal.into()),
        }
    }
}

/// The guidance file of `agent` in `scope`, after the path policy.
///
/// Returns `Ok(None)` when the agent has no guidance file in that scope
/// (Cursor has no global one). Reads the file system for the checks and changes
/// nothing.
pub(super) fn guidance_target(
    agent: AgentKind,
    scope: &GuidanceScope,
    env: &DetectionEnv,
) -> Result<Option<GuidanceTarget>, TargetRefusal> {
    let Some(ResolvedPath { path, shown }) = resolved_path(agent, scope, env)? else {
        return Ok(None);
    };
    let format = GuidanceFormat::for_path(&path, hooks_for_file(&path, scope, env));
    Ok(Some(GuidanceTarget {
        path,
        shown,
        format,
    }))
}

/// The file of `agent` in `scope`, resolved by the path policy.
fn resolved_path(
    agent: AgentKind,
    scope: &GuidanceScope,
    env: &DetectionEnv,
) -> Result<Option<ResolvedPath>, TargetRefusal> {
    let global = matches!(scope, GuidanceScope::Global);
    let Some(path) = agent.instruction_file(global, env) else {
        return Ok(None);
    };
    if global {
        require_absolute_global(agent, &path, env).map_err(TargetRefusal::Stop)?;
    }
    resolve_guidance_path(&path, scope)
        .map(Some)
        .map_err(TargetRefusal::Skip)
}

/// Whether the text of the file at the resolved `path` may speak of a skim
/// hook.
///
/// It may not when the hook changes no commands in an agent that reads the file.
/// The test is on the resolved path, so agents that share one `AGENTS.md` never
/// rewrite each other's block, and a `CLAUDE.md` that is a link to `AGENTS.md`
/// gets the same text as `AGENTS.md`. It does not depend on which agents are
/// installed.
fn hooks_for_file(path: &Path, scope: &GuidanceScope, env: &DetectionEnv) -> GuidanceHooks {
    let hookless_reader = agents_reading_file(path, scope, env)
        .into_iter()
        .any(|reader| !protocol_for_agent(reader).changes_commands());
    if hookless_reader {
        GuidanceHooks::NoHook
    } else {
        GuidanceHooks::Hook
    }
}

/// The agents whose guidance file in `scope` resolves to `path`.
///
/// The test is on the resolved path, so a link and the file it names count as
/// one file. An agent whose path the policy refuses reads no file here.
pub(super) fn agents_reading_file(
    path: &Path,
    scope: &GuidanceScope,
    env: &DetectionEnv,
) -> Vec<AgentKind> {
    let key = guidance_file_key(path);
    AgentKind::all_supported()
        .iter()
        .copied()
        .filter(|&other| {
            matches!(
                resolved_path(other, scope, env),
                Ok(Some(resolved)) if guidance_file_key(&resolved.path) == key
            )
        })
        .collect()
}

/// The other agents that read the guidance file of `agent` in `scope`.
///
/// Empty when the file of `agent` cannot be resolved: the writer and the
/// remover then leave that file alone.
pub(super) fn agents_sharing_file(
    agent: AgentKind,
    scope: &GuidanceScope,
    env: &DetectionEnv,
) -> Vec<AgentKind> {
    let Ok(Some(own)) = resolved_path(agent, scope, env) else {
        return Vec::new();
    };
    agents_reading_file(&own.path, scope, env)
        .into_iter()
        .filter(|&other| other != agent)
        .collect()
}

/// The note that says the block of `shown` stays because other agents use it.
pub(super) fn kept_shared_note(shown: &Path, shared_with: &[AgentKind]) -> String {
    let names = shared_with
        .iter()
        .map(AgentKind::display_name)
        .collect::<Vec<_>>()
        .join(", ");
    let verb = if shared_with.len() == 1 {
        "uses"
    } else {
        "use"
    };
    format!(
        "  Note: kept guidance in {}; {names} still {verb} it",
        display_path(shown)
    )
}

/// Read the instruction file at `path` as strict UTF-8, within
/// [`MAX_INSTRUCTION_FILE_SIZE`].
///
/// The open follows no link at the file name and does not block on a FIFO, and
/// the opened handle must be a regular file. Returns `Ok(None)` when the file
/// is missing (no warning), and `Ok(None)` after a warning when it must be
/// skipped: too large, not a regular file, not UTF-8, or unreadable. A skip is
/// a soft warning, not a hard error, and the file is left as it is.
pub(super) fn read_existing_safely(path: &Path) -> anyhow::Result<Option<String>> {
    match read_instruction_text(path) {
        Ok(text) => Ok(Some(text)),
        Err(ReadFailure::Missing) => Ok(None),
        Err(failure) => {
            eprintln!(
                "  warning: {} {} (skipping guidance)",
                display_path(path),
                skip_reason(&failure)
            );
            Ok(None)
        }
    }
}

/// Read the instruction file at `path` as strict UTF-8, within
/// [`MAX_INSTRUCTION_FILE_SIZE`], and say nothing.
///
/// This is the one read of an instruction file. The open follows no link at the
/// file name and does not block on a FIFO, and the opened handle must be a
/// regular file. The caller decides what a failure means: the installer warns
/// and skips, `skim doctor` reports the file as not checked.
pub(super) fn read_instruction_text(path: &Path) -> Result<String, ReadFailure> {
    safe_fs::read_regular_bounded(path, MAX_INSTRUCTION_FILE_SIZE)
        .and_then(safe_fs::BoundedFile::into_text)
        .map(|(text, _permissions)| text)
}

/// The clause that says why a file is skipped.
fn skip_reason(failure: &ReadFailure) -> String {
    match failure {
        ReadFailure::TooLarge => {
            format!("is too large (over {MAX_INSTRUCTION_FILE_SIZE} bytes)")
        }
        ReadFailure::NotUtf8 => "is not valid UTF-8".to_string(),
        ReadFailure::Folder | ReadFailure::NotRegular => "is not a regular file".to_string(),
        ReadFailure::Symlink => "is a link".to_string(),
        ReadFailure::Missing => "is missing".to_string(),
        ReadFailure::Open(e) | ReadFailure::Inspect(e) | ReadFailure::Read(e) => {
            format!("could not be read: {e}")
        }
    }
}

/// Write `new_content` as a new instruction file at `path` (create mode).
pub(super) fn guidance_create(path: &Path, new_content: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    atomic_write_stripped(path, &format!("{new_content}\n"))
}

/// Append `new_content` to the end of `existing` (append mode).
pub(super) fn guidance_append(
    path: &Path,
    existing: &str,
    new_content: &str,
) -> anyhow::Result<()> {
    let mut content = existing.to_owned();
    if !content.ends_with('\n') {
        content.push('\n');
    }
    content.push('\n');
    content.push_str(new_content);
    content.push('\n');
    atomic_write_stripped(path, &content)
}

/// Why [`update_existing_guidance`] left a file as it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LeftReason {
    /// A start marker with no end marker after it.
    BrokenMarkers,
    /// A file that skim owns, with no skim markers: its text is not skim's.
    NoMarkers,
}

/// What [`update_existing_guidance`] did to a file that exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UpdateOutcome {
    /// The block is current. Nothing was written.
    AlreadyCurrent,
    /// The block was replaced. `changed` is `true` when the marker named this
    /// version and the text differed, `false` when the version differed.
    Replaced { changed: bool },
    /// The file is as it was.
    Left(LeftReason),
    /// The file had no block, so skim added one.
    Appended,
}

impl UpdateOutcome {
    /// A note for a file that needs the user's attention.
    pub(super) fn message(&self, shown: &Path) -> Option<String> {
        let shown = display_path(shown);
        match self {
            Self::Replaced { changed: true } => Some(format!(
                "  Note: Replaced changed guidance in {shown}; review the diff before a commit"
            )),
            Self::Left(LeftReason::BrokenMarkers) => Some(format!(
                "  warning: skim markers in {shown} appear corrupted (skipping guidance update)"
            )),
            Self::Left(LeftReason::NoMarkers) => Some(format!(
                "  Note: {shown} holds no skim markers, so skim leaves it unchanged. Move it aside to let skim write it."
            )),
            _ => None,
        }
    }

    fn print_note(&self, shown: &Path) {
        if let Some(line) = self.message(shown) {
            if matches!(self, Self::Left(LeftReason::BrokenMarkers)) {
                let _ = write_line_to_stderr(&line);
            } else {
                println!("{line}");
            }
        }
    }
}

/// Handle guidance update for a file that already exists on disk.
///
/// The block is compared with `block_status`. A stale or changed block is
/// replaced; a current one, a broken one and an owned file with no markers are
/// left alone; a file with no block gets one appended.
pub(super) fn update_existing_guidance(
    target: &GuidanceTarget,
    existing: &str,
    version: &str,
) -> anyhow::Result<UpdateOutcome> {
    let block = target.block(version);
    let changed = match block_status(existing, &block, &target.format) {
        BlockStatus::Current => return Ok(UpdateOutcome::AlreadyCurrent),
        BlockStatus::Broken => return Ok(UpdateOutcome::Left(LeftReason::BrokenMarkers)),
        BlockStatus::Absent if target.format.owned => {
            return Ok(UpdateOutcome::Left(LeftReason::NoMarkers));
        }
        BlockStatus::Absent => {
            guidance_append(&target.path, existing, &block)?;
            return Ok(UpdateOutcome::Appended);
        }
        BlockStatus::Stale { .. } => false,
        BlockStatus::Changed => true,
    };
    let Some(updated) = splice(existing, &block, &target.format) else {
        return Ok(UpdateOutcome::Left(LeftReason::BrokenMarkers));
    };
    atomic_write_stripped(&target.path, &updated)?;
    Ok(UpdateOutcome::Replaced { changed })
}

/// Inject skim guidance section into the agent's main instruction file.
///
/// Resolves the file of `agent` with the path policy, then writes it with
/// [`inject_into`].
pub(super) fn inject_guidance(
    agent: AgentKind,
    global: bool,
    env: &DetectionEnv,
) -> anyhow::Result<Option<String>> {
    let scope = GuidanceScope::for_flag(global)?;
    match guidance_target(agent, &scope, env) {
        Ok(Some(target)) => {
            let mut change = inject_into(&target)?;
            if agent == AgentKind::Cursor && !global && clean_legacy_cursorrules()? {
                let note = change.get_or_insert_with(|| "instructions current".to_owned());
                note.push_str("; removed legacy .cursorrules markers");
            }
            Ok(change)
        }
        Ok(None) if global => Ok(None),
        Ok(None) => anyhow::bail!("No instruction file for {}", agent.display_name()),
        Err(refusal) => refusal.report().map(|()| None),
    }
}

/// Write the skim block. Return the change for the install report.
pub(super) fn inject_into(target: &GuidanceTarget) -> anyhow::Result<Option<String>> {
    let path = target.path.as_path();
    let version = env!("CARGO_PKG_VERSION");
    let shown = display_path(&target.shown);

    if path.exists() {
        let Some(existing) = read_existing_safely(path)? else {
            return Ok(None);
        };
        let outcome = update_existing_guidance(target, &existing, version)?;
        outcome.print_note(&target.shown);
        match outcome {
            UpdateOutcome::Replaced { .. } => {
                return Ok(Some(format!("instructions updated in {shown}")));
            }
            UpdateOutcome::AlreadyCurrent | UpdateOutcome::Left(_) => return Ok(None),
            UpdateOutcome::Appended => {}
        }
    } else {
        guidance_create(path, &target.render(version))?;
    }

    Ok(Some(format!("instructions added to {shown}")))
}

/// Find the old Crush guidance block without changing the file.
pub(crate) fn old_crush_guidance_path(env: &DetectionEnv) -> Option<PathBuf> {
    legacy_crush_target(env).map(|target| target.shown)
}

fn legacy_crush_target(env: &DetectionEnv) -> Option<GuidanceTarget> {
    env.checked_override(AgentKind::Crush).ok()?;
    let path = env.home_dir.as_ref()?.join(".crush/AGENTS.md");
    unread_guide(&path, env)
}

/// The global file at `path`, when it holds a skim block and no agent reads it now.
fn unread_guide(path: &Path, env: &DetectionEnv) -> Option<GuidanceTarget> {
    let ResolvedPath { path, shown } = resolve_guidance_path(path, &GuidanceScope::Global).ok()?;
    if !agents_reading_file(&path, &GuidanceScope::Global, env).is_empty() {
        return None;
    }
    Some(GuidanceTarget {
        format: GuidanceFormat::for_path(&path, GuidanceHooks::NoHook),
        path,
        shown,
    })
    .filter(holds_block)
}

/// The guides in the folders that a variable moved `agent` away from.
fn moved_guides(agent: AgentKind, env: &DetectionEnv) -> Vec<GuidanceTarget> {
    if !matches!(
        agent,
        AgentKind::CodexCli | AgentKind::CopilotCli | AgentKind::GeminiCli
    ) {
        return Vec::new();
    }
    let Some(file) = agent.instruction_file(true, env) else {
        return Vec::new();
    };
    let Some(name) = file.file_name() else {
        return Vec::new();
    };
    super::old_entries::unused_folders(env, agent)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|folder| unread_guide(&folder.join(name), env))
        .collect()
}

/// The guide of an agent that is not installed. Only `~/.cursor` can hold a skim
/// guide and not show its agent.
fn guide_of_absent_agent(agent: AgentKind, env: &DetectionEnv) -> Option<GuidanceTarget> {
    if agent != AgentKind::Cursor || env.is_installed(agent).unwrap_or(true) {
        return None;
    }
    guidance_target(agent, &GuidanceScope::Global, env)
        .ok()
        .flatten()
        .filter(holds_block)
}

/// The global guides that this command removes and that no agent reads now: the
/// old Crush file, and at uninstall the guides in the folders that agents left
/// and the guide of an agent that is not installed. An uninstall that names an
/// agent removes the guide of that agent itself.
pub(super) fn unused_guides(
    flags: &super::flags::InitFlags,
    env: &DetectionEnv,
) -> Vec<(AgentKind, GuidanceTarget)> {
    let mut guides = Vec::new();
    if flags.project {
        return guides;
    }
    for &agent in AgentKind::all_supported() {
        if flags.agent.is_some_and(|named| named != agent) {
            continue;
        }
        if agent == AgentKind::Crush {
            guides.extend(legacy_crush_target(env).map(|target| (agent, target)));
        } else if flags.uninstall {
            guides.extend(
                moved_guides(agent, env)
                    .into_iter()
                    .map(|target| (agent, target)),
            );
            if flags.agent.is_none() {
                guides.extend(guide_of_absent_agent(agent, env).map(|target| (agent, target)));
            }
        }
    }
    guides
}

/// Remove the guides of [`unused_guides`]. A file that skim cannot write gives a
/// note, and the command goes on.
pub(super) fn clean_unused_guides(flags: &super::flags::InitFlags, env: &DetectionEnv) -> Cleanup {
    let mut run = Cleanup::default();
    for (agent, target) in unused_guides(flags, env) {
        if flags.dry_run {
            println!(
                "  [dry-run] Would remove guidance from {}",
                display_path(&target.shown)
            );
            run.changed = true;
            continue;
        }
        match remove_from(&target, &[]) {
            Ok(()) => run.changed = true,
            Err(error) => {
                run.incomplete = true;
                let _ = write_line_to_stderr(&format!(
                    "  Note: {}: did not remove the old guidance: {error}",
                    agent.display_name()
                ));
            }
        }
    }
    run
}

/// Whether the global guide of `agent` holds a skim block.
pub(crate) fn has_global_guide(agent: AgentKind, env: &DetectionEnv) -> bool {
    guidance_target(agent, &GuidanceScope::Global, env)
        .ok()
        .flatten()
        .is_some_and(|target| holds_block(&target))
}

/// Explain why Codex skips the AGENTS.md of the global or the project scope. The
/// override file is beside it. Do not open the override file.
pub(crate) fn codex_override_note(project: bool, env: &DetectionEnv) -> Option<String> {
    let scope = GuidanceScope::for_flag(!project).ok()?;
    let file = AgentKind::CodexCli
        .instruction_file(!project, env)?
        .with_file_name("AGENTS.override.md");
    let target = resolve_guidance_path(&file, &scope).ok()?;
    let meta = target.path.metadata().ok()?;
    (meta.is_file() && meta.len() > 0).then(|| {
        format!(
            "  Note: Codex does not read AGENTS.md because {} is not empty. \
             To use the skim guide, move its text to AGENTS.md.",
            display_path(&file),
        )
    })
}

/// Remove skim guidance section from the agent's main instruction file.
///
/// `shared_with` lists the other agents that read the same file and are still
/// set up. While it is not empty the block stays, because removing it would
/// take the guidance from those agents.
pub(super) fn remove_guidance(
    agent: AgentKind,
    global: bool,
    env: &DetectionEnv,
    shared_with: &[AgentKind],
) -> anyhow::Result<()> {
    let scope = GuidanceScope::for_flag(global)?;
    let target = match guidance_target(agent, &scope, env) {
        Ok(target) => target,
        Err(refusal) => {
            refusal.report()?;
            None
        }
    };

    // A refused file is left alone.
    if let Some(target) = target {
        remove_from(&target, shared_with)?;
    }

    // The legacy `.cursorrules` file belongs to a project folder. A global
    // uninstall never reads or writes in the current folder.
    if agent == AgentKind::Cursor && !global && clean_legacy_cursorrules()? {
        println!("  {} Cleaned legacy .cursorrules markers", check_mark(true));
    }

    Ok(())
}

/// Remove the skim guidance section from the file of `target`.
///
/// This is the one remover of guidance files: the agents and the guidance-only
/// targets both end here. A missing file has nothing to remove. See
/// [`strip_target`] for what happens to a file that exists.
pub(super) fn remove_from(
    target: &GuidanceTarget,
    shared_with: &[AgentKind],
) -> anyhow::Result<()> {
    if target.path.exists() {
        strip_target(target, shared_with)
    } else {
        Ok(())
    }
}

/// `true` when the file of `target` can be read and holds a skim block, so a
/// removal would change it.
///
/// It reads the file and prints nothing: a file that cannot be read, or that
/// holds a broken block, is not one a removal changes.
pub(super) fn holds_block(target: &GuidanceTarget) -> bool {
    read_instruction_text(&target.path).is_ok_and(|text| find_skim_section(&text).is_some())
}

/// `true` when the block in the file of `target` is what this binary writes for
/// `version`. A file that is missing or cannot be read is not current.
/// This check stays silent; the writer reports any skipped file.
pub(super) fn block_is_current(target: &GuidanceTarget, version: &str) -> bool {
    read_instruction_text(&target.path).is_ok_and(|text| {
        block_status(&text, &target.block(version), &target.format) == BlockStatus::Current
    })
}

/// Remove the skim section from the file of `target`.
///
/// A file that is skim-shaped (it holds only the skim section, and for a file
/// skim owns, its frontmatter) is deleted. Any other file is rewritten without
/// the section, and the text of the user stays. A file with no section, or a
/// broken one, is left as it is.
///
/// While `shared_with` is not empty, a file with a section is left as it is and
/// a note says which agents still use it.
fn strip_target(target: &GuidanceTarget, shared_with: &[AgentKind]) -> anyhow::Result<()> {
    let path = target.path.as_path();
    let content = match read_existing_safely(path)? {
        Some(s) => s,
        None => return Ok(()), // soft skip (too large or unreadable)
    };
    if let Some(stripped) = strip_section(&content, target.format.frontmatter) {
        if !shared_with.is_empty() {
            println!("{}", kept_shared_note(&target.shown, shared_with));
            return Ok(());
        }
        if skim_shaped(&content, &target.format) {
            std::fs::remove_file(path)?;
        } else {
            atomic_write_stripped(path, &stripped)?;
        }
        println!(
            "  {} Removed guidance from {}",
            check_mark(true),
            display_path(&target.shown)
        );
    }
    Ok(())
}

/// Write `content` to the guidance file at `path`: the one writer of every
/// guidance file.
///
/// The write goes through [`safe_fs::write_atomic`]: a random temporary name in
/// the same folder, created exclusively, then renamed over `path`. A file that
/// already exists keeps its mode. A new file is created with mode 0600.
pub(super) fn atomic_write_stripped(path: &Path, content: &str) -> anyhow::Result<()> {
    let permissions = match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => Some(meta.permissions()),
        Ok(_) => None,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(e)
                .with_context(|| format!("could not read the mode of {}", display_path(path)));
        }
    };
    safe_fs::write_atomic(path, content, permissions)
        .with_context(|| format!("could not write {}", display_path(path)))
}

/// Whether [`clean_legacy_cursorrules`] would change the file. Print nothing.
pub(super) fn legacy_cursorrules_holds_block() -> bool {
    GuidanceScope::for_flag(false).is_ok_and(|scope| {
        resolve_guidance_path(Path::new(".cursorrules"), &scope).is_ok_and(|file| {
            read_instruction_text(&file.path).is_ok_and(|text| strip_skim_section(&text).is_some())
        })
    })
}

/// Clean up skim markers from legacy `.cursorrules` during Cursor migration.
///
/// Leaves the file in place (even if empty) since the user may have created it
/// intentionally. Only removes the skim section markers.
pub(super) fn clean_legacy_cursorrules() -> anyhow::Result<bool> {
    // The file is in the project folder, so the project link rules apply.
    let scope = GuidanceScope::for_flag(false)?;
    let legacy = match resolve_guidance_path(Path::new(".cursorrules"), &scope) {
        Ok(resolved) => resolved,
        Err(refusal) => {
            println!("  Note: {refusal}");
            return Ok(false);
        }
    };
    if !legacy.path.exists() {
        return Ok(false);
    }
    // Route through read_existing_safely to apply the same bounded read
    // that protects all other instruction file reads.
    let content = match read_existing_safely(&legacy.path)? {
        Some(s) => s,
        None => return Ok(false), // file too large or unreadable — skip silently
    };
    if let Some(cleaned) = strip_skim_section(&content) {
        // Leave the file in place even when cleaned is empty (user may own it).
        atomic_write_stripped(&legacy.path, &cleaned)?;
        return Ok(true);
    }
    Ok(false)
}

// ============================================================================
// Tests (co-located in guidance_tests.rs)
// ============================================================================

#[cfg(test)]
#[path = "guidance_tests.rs"]
mod tests;
