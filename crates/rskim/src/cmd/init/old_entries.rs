//! Remove what earlier versions wrote for an agent that cannot read it.
//!
//! Crush stops at a hook entry without a `command` of its own, and Gemini CLI
//! reports an error for a policy rule without its required fields. A failure is
//! one line on stderr and does not stop the caller.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::flags::InitFlags;
use super::guidance_path::guidance_file_key;
use super::helpers::{
    HOOK_SCRIPT_NAME, atomic_write_settings, check_mark, display_entries,
    resolve_real_settings_path,
};
use super::hook_scope::{
    CURSOR_LEGACY_SETTINGS, ProjectHookScope, SettingsFile, settings_write_path,
};
use super::state::MAX_SETTINGS_SIZE;
use crate::cmd::display_path;
use crate::cmd::execution::write_line_to_stderr;
use crate::cmd::hooks::{copilot::SKIM_JSON_NAME, protocol_for_agent};
use crate::cmd::permissions::sidecar::SIDECAR_FILENAME;
use crate::cmd::permissions::{
    PruneMode,
    copilot::{CONFIG_FILENAME as COPILOT_PERMISSIONS, remove_old_copilot_permissions},
    matches_record, permissions_protocol_for_agent, remove_old_gemini_policy,
};
use crate::cmd::safe_fs::{ReadFailure, read_regular_bounded};
use crate::cmd::session::AgentKind;
use crate::cmd::session::DetectionEnv;

/// What one pass over the old entries did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Cleanup {
    /// The pass removed something, or a dry run named it.
    pub(super) changed: bool,
    /// A step failed, so a part of skim can still be there. A part that a user
    /// hook needs does not count.
    pub(super) incomplete: bool,
}

impl Cleanup {
    pub(super) fn add(&mut self, other: Self) {
        self.changed |= other.changed;
        self.incomplete |= other.incomplete;
    }
}

/// Whether a config that a failed step left can still hold an old entry.
/// `remove` takes the old entries out of the settings and tells if it found one.
///
/// It only reads, so it follows a link that the cleanup refuses. A file that skim
/// cannot read counts. A text that does not parse counts if it names the script.
pub(super) fn may_hold_entry(config: &Path, remove: impl FnOnce(&mut Value) -> bool) -> bool {
    let path = match config.canonicalize() {
        Ok(path) => path,
        Err(error) => return !is_missing(&error),
    };
    let text = match read_regular_bounded(&path, MAX_SETTINGS_SIZE).and_then(|f| f.into_text()) {
        Ok((text, _)) => text,
        Err(ReadFailure::Missing | ReadFailure::Folder) => return false,
        Err(_) => return true,
    };
    serde_json::from_str(&text)
        .map_or_else(|_| text_names_script(&text), |mut value| remove(&mut value))
}

/// Whether the text of a file names the script. A file that skim cannot read
/// counts.
fn may_hold_text(path: &Path) -> bool {
    let path = match path.canonicalize() {
        Ok(path) => path,
        Err(error) => return !is_missing(&error),
    };
    match read_regular_bounded(&path, MAX_SETTINGS_SIZE).and_then(|f| f.into_text()) {
        Ok((text, _)) => text_names_script(&text),
        Err(ReadFailure::Missing | ReadFailure::Folder) => false,
        Err(_) => true,
    }
}

fn is_missing(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    matches!(error.kind(), NotFound | NotADirectory)
}

/// Whether something, also a link to an absent file, is at `path`. A path that
/// skim cannot inspect counts.
pub(super) fn is_present(path: &Path) -> bool {
    !matches!(path.symlink_metadata(), Err(error) if is_missing(&error))
}

/// Take the hook script of skim out of the entries that Crush cannot read, and
/// the parts that are then empty. Returns whether there was one.
///
/// An entry with its own `command` is one that Crush reads, so it stays.
fn remove_old_entry(settings: &mut Value, script: &Path) -> bool {
    const EVENT: &str = "PreToolUse";

    let Some(root) = settings.as_object_mut() else {
        return false;
    };
    let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else {
        return false;
    };
    let Some(entries) = hooks.get_mut(EVENT).and_then(Value::as_array_mut) else {
        return false;
    };
    let mut is_removed = false;
    entries.retain_mut(|entry| {
        if entry.get("command").is_some() {
            return true;
        }
        let Some(commands) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
            return true;
        };
        let count = commands.len();
        commands.retain(|command| !names_hook_script(command, "command", script));
        let is_changed = commands.len() < count;
        is_removed |= is_changed;
        !(is_changed && commands.is_empty())
    });
    if is_removed && entries.is_empty() {
        // `shift_remove` keeps the order of the other keys.
        hooks.shift_remove(EVENT);
        if hooks.is_empty() {
            root.shift_remove("hooks");
        }
    }
    is_removed
}

fn names_hook_script(hook: &Value, field: &str, script: &Path) -> bool {
    let Some(command) = hook.get(field).and_then(Value::as_str) else {
        return false;
    };
    // Earlier versions wrote one path. Keep a user command that takes the
    // script as an argument or runs it beside another command.
    if Path::new(command) == script {
        return true;
    }
    let path = match command.chars().next() {
        Some(quote @ ('"' | '\'')) => {
            let Some(path) = command[1..].strip_suffix(quote) else {
                return false;
            };
            if path.contains(quote) {
                return false;
            }
            path
        }
        _ if command.contains(char::is_whitespace)
            || command.contains([';', '|', '&', '<', '>', '`', '"', '\'']) =>
        {
            return false;
        }
        _ => command,
    };
    Path::new(path).file_name() == Some(HOOK_SCRIPT_NAME.as_ref())
}

const RETIRED_HOOK_AGENTS: [AgentKind; 5] = [
    AgentKind::Cursor,
    AgentKind::CopilotCli,
    AgentKind::CodexCli,
    AgentKind::GeminiCli,
    AgentKind::Crush,
];

/// A read-only scan and the actual cleanup use the same checks.
enum RetiredHookOutput<'a> {
    Plan {
        lines: &'a mut Vec<String>,
        notes: &'a mut Vec<String>,
    },
    DryRun,
    Apply,
}

impl RetiredHookOutput<'_> {
    fn read_only(&self) -> bool {
        !matches!(self, Self::Apply)
    }

    fn note(&mut self, note: String) {
        if let Self::Plan { notes, .. } = self {
            if !notes.contains(&note) {
                notes.push(note);
            }
        } else {
            let _ = write_line_to_stderr(&note);
        }
    }

    fn change(&mut self, description: String) {
        match self {
            Self::Plan { lines, .. } => {
                let line = format!("Remove {description}");
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
            Self::DryRun => println!("  [dry-run] Would remove {description}"),
            Self::Apply => println!("  {} Removed {description}", check_mark(true)),
        }
    }

    fn hook_change(&mut self, file: &Path, result: anyhow::Result<bool>, object: &str) -> bool {
        let path = display_path(file);
        match result {
            Ok(true) => {
                self.change(format!("the old skim {object} {path}"));
                true
            }
            Ok(false) => false,
            Err(error) => {
                self.note(format!(
                    "  Note: did not change {path}: {}",
                    first_line(&error)
                ));
                false
            }
        }
    }
}

pub(super) fn plan_retired_hooks(
    flags: &InitFlags,
    env: &DetectionEnv,
    lines: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Cleanup {
    retired_hooks(flags, env, &mut RetiredHookOutput::Plan { lines, notes })
}

/// Check both scopes for the named agent, or for both agents if none is named.
/// This check does not depend on agent detection.
pub(super) fn clean_retired_hooks(flags: &InitFlags, env: &DetectionEnv) -> Cleanup {
    let mut output = if flags.dry_run {
        RetiredHookOutput::DryRun
    } else {
        RetiredHookOutput::Apply
    };
    retired_hooks(flags, env, &mut output)
}

fn retired_hooks(
    flags: &InitFlags,
    env: &DetectionEnv,
    output: &mut RetiredHookOutput<'_>,
) -> Cleanup {
    let mut total = Cleanup::default();
    for agent in RETIRED_HOOK_AGENTS {
        if flags.agent.is_some_and(|named| named != agent) {
            continue;
        }
        let mut run = Cleanup::default();
        let mut still_named = false;
        let mut unchecked = false;
        for project in [true, false] {
            match retired_hook_changes(output.read_only(), env, agent, project) {
                Ok(changes) => {
                    for (file, result) in changes {
                        match &result {
                            Ok(effect) => still_named |= effect.still_named,
                            Err(_) => {
                                unchecked = true;
                                run.incomplete |= may_hold_retired_entry(&file, agent);
                            }
                        }
                        run.changed |= output.hook_change(
                            &file,
                            result.map(|effect| effect.changed),
                            "hook entry from",
                        );
                    }
                }
                Err(error) => {
                    unchecked = true;
                    run.incomplete |=
                        retired_hook_files(env, agent, project).map_or(true, |files| {
                            files
                                .iter()
                                .any(|(file, _)| may_hold_retired_entry(file, agent))
                        });
                    output.note(did_not_change_hooks(agent, &error));
                }
            }
        }
        let entry_removed = run.changed;
        if still_named {
            // A hook of the user starts the script.
        } else if flags.uninstall || matches!(agent, AgentKind::CodexCli | AgentKind::GeminiCli) {
            let scripts = if unchecked {
                keep_retired_scripts(flags, env, agent, output)
            } else {
                clean_retired_scripts(flags, env, agent, output)
            };
            run.add(scripts.unwrap_or_else(|error| {
                output.note(did_not_change_hooks(agent, &error));
                Cleanup {
                    changed: false,
                    incomplete: true,
                }
            }));
        } else if flags.project
            && matches!(agent, AgentKind::Cursor | AgentKind::CopilotCli)
            && !entry_removed
            && !unchecked
            && !hooks_changed_recently(env, agent)
        {
            // Only with `--project`: a hook of another project can start a global
            // script, and skim cannot see that hook. A script that skim cannot
            // check or remove has no effect, so init gives no note. The
            // uninstall names it.
            run.add(clean_retired_scripts(flags, env, agent, output).unwrap_or_default());
        }
        match agent {
            AgentKind::CopilotCli => {
                let is_in_use = entry_removed || (flags.uninstall && run.changed);
                if is_in_use && !output.read_only() {
                    println!("  To finish, restart open Copilot sessions.");
                }
                run.add(clean_old_copilot_permissions(env, output));
            }
            // Another shell can use Codex without the variable, so only an
            // uninstall removes rules from the default folder.
            AgentKind::CodexCli if !flags.project && flags.uninstall => {
                run.add(clean_unused_codex_permissions(env, output));
            }
            AgentKind::GeminiCli if !flags.project && flags.uninstall => {
                run.add(clean_unused_gemini_policy(env, output));
            }
            _ => {}
        }
        total.add(run);
    }
    total
}

/// Whether a hook file of `agent` changed in the last day, or skim cannot tell.
///
/// An agent session that was open when the hook entry went can still start the
/// script. So `skim init` keeps the script for a day after the entry went.
fn hooks_changed_recently(env: &DetectionEnv, agent: AgentKind) -> bool {
    const SESSION_TIME: Duration = Duration::from_secs(24 * 60 * 60);
    [true, false].into_iter().any(|project| {
        retired_hook_files(env, agent, project).map_or(true, |files| {
            files.iter().any(
                |(file, _)| match file.metadata().and_then(|m| m.modified()) {
                    Ok(time) => time.elapsed().map_or(true, |age| age < SESSION_TIME),
                    Err(error) => !is_missing(&error),
                },
            )
        })
    })
}

fn did_not_change_hooks(agent: AgentKind, error: &anyhow::Error) -> String {
    format!(
        "  Note: did not change the {} hooks: {}",
        agent.display_name(),
        first_line(error)
    )
}

fn clean_old_copilot_permissions(
    env: &DetectionEnv,
    output: &mut RetiredHookOutput<'_>,
) -> Cleanup {
    let mut run = Cleanup::default();
    let mut checked = Vec::new();
    for project in [true, false] {
        match retired_folders(env, AgentKind::CopilotCli, project) {
            Ok(folders) => {
                for config in folders {
                    // In the home folder both scopes can name one folder.
                    let key = guidance_file_key(&config);
                    if !checked.contains(&key) {
                        checked.push(key);
                        run.add(clean_copilot_record(&config, project, output));
                    }
                }
            }
            Err(error) => {
                run.incomplete = true;
                output.note(did_not_clean_copilot_permissions(&error));
            }
        }
    }
    run
}

fn did_not_clean_copilot_permissions(error: &anyhow::Error) -> String {
    format!(
        "  Note: GitHub Copilot CLI: could not complete the cleanup of {COPILOT_PERMISSIONS}: {}",
        first_line(error)
    )
}

/// Remove the allow entries that the record in `config` names.
fn clean_copilot_record(
    config: &Path,
    project: bool,
    output: &mut RetiredHookOutput<'_>,
) -> Cleanup {
    let agent = AgentKind::CopilotCli;
    let mode = if output.read_only() {
        PruneMode::Plan
    } else {
        PruneMode::Apply
    };
    let mut run = Cleanup::default();
    let record = config.join(SIDECAR_FILENAME);
    let result = project
        .then(|| ProjectHookScope::for_current_folder(agent))
        .transpose()
        .and_then(|scope| {
            remove_old_copilot_permissions(config, mode, || {
                if let Some(scope) = &scope {
                    let scope = scope.recheck(agent)?;
                    return scope
                        .permission_config_path(agent)?
                        .map(Path::to_path_buf)
                        .ok_or_else(|| anyhow::anyhow!("no checked path for Copilot permissions"));
                }
                resolve_real_settings_path(&config.join(COPILOT_PERMISSIONS))
            })
        });
    match result {
        Ok(None) => {}
        Ok(Some((path, entries))) => {
            run.changed = true;
            if !entries.is_empty() {
                let entries = display_entries(&entries);
                match output {
                    RetiredHookOutput::DryRun => println!(
                        "  [dry-run] Would remove entries that skim no longer seeds: {entries}"
                    ),
                    RetiredHookOutput::Plan { .. } | RetiredHookOutput::Apply => {
                        output.change(format!(
                            "old Copilot allow entries from {}: {entries}",
                            display_path(&path)
                        ))
                    }
                }
            }
            output.change(format!(
                "the old Copilot permission record {}",
                display_path(&record)
            ));
        }
        Err(error) => {
            run.incomplete = is_present(&record);
            output.note(did_not_clean_copilot_permissions(&error));
        }
    }
    run
}

/// Remove the Codex allow rules that skim wrote in a folder that Codex does not
/// use now. A rules file without a record is a file of the user.
fn clean_unused_codex_permissions(
    env: &DetectionEnv,
    output: &mut RetiredHookOutput<'_>,
) -> Cleanup {
    let agent = AgentKind::CodexCli;
    let mut run = Cleanup::default();
    let Some(writer) = permissions_protocol_for_agent(agent) else {
        return run;
    };
    // A relative variable stops the command for Codex at its own step.
    for config in unused_folders(env, agent).unwrap_or_default() {
        let rules = config.join(writer.config_filename());
        let is_file = rules.symlink_metadata().is_ok_and(|meta| meta.is_file());
        if !is_file || !is_present(&config.join(SIDECAR_FILENAME)) {
            continue;
        }
        let result = if !matches_record(&config, &rules) {
            Err(anyhow::anyhow!("it does not match its record"))
        } else if output.read_only() {
            Ok(())
        } else {
            writer.remove_seeded(&config).map(|_| ())
        };
        match result {
            Ok(()) => {
                run.changed = true;
                output.change(format!("skim allow entries from {}", display_path(&rules)));
            }
            Err(error) => {
                run.incomplete = true;
                output.note(format!(
                    "  Note: did not change {}: {}",
                    display_path(&rules),
                    first_line(&error)
                ));
            }
        }
    }
    run
}

/// Remove the policy file that skim wrote in a folder that Gemini CLI does not
/// use now. A file that the user changed stays, and that is not a failure.
fn clean_unused_gemini_policy(env: &DetectionEnv, output: &mut RetiredHookOutput<'_>) -> Cleanup {
    let mode = if output.read_only() {
        PruneMode::Plan
    } else {
        PruneMode::Apply
    };
    let mut run = Cleanup::default();
    for config in unused_folders(env, AgentKind::GeminiCli).unwrap_or_default() {
        match remove_old_gemini_policy(&config, mode) {
            Ok(None) => {}
            Ok(Some(path)) => {
                run.changed = true;
                output.change(format!("the old skim policy file {}", display_path(&path)));
            }
            Err(error) => output.note(format!("  Note: Gemini CLI: {}", first_line(&error))),
        }
    }
    run
}

#[derive(Default)]
struct HookEffect {
    changed: bool,
    still_named: bool,
}

type HookChange = (PathBuf, anyhow::Result<HookEffect>);

/// List the files that cleanup would change. Skip files that cannot be checked.
pub(crate) fn retired_hook_paths(env: &DetectionEnv, agent: AgentKind) -> Vec<PathBuf> {
    if !RETIRED_HOOK_AGENTS.contains(&agent) {
        return Vec::new();
    }
    let mut paths = Vec::new();
    for project in [true, false] {
        if let Ok(changes) = retired_hook_changes(true, env, agent, project) {
            for (file, effect) in changes {
                if effect.is_ok_and(|effect| effect.changed) && !paths.contains(&file) {
                    paths.push(file);
                }
            }
        }
    }
    paths
}

/// Folders that can hold retired files. Gemini still uses its active folders.
fn retired_folders(
    env: &DetectionEnv,
    agent: AgentKind,
    project: bool,
) -> anyhow::Result<Vec<PathBuf>> {
    let active = env.resolve(agent, project)?;
    if project {
        return Ok(if agent == AgentKind::GeminiCli {
            Vec::new()
        } else {
            vec![active]
        });
    }
    let mut folders = if agent == AgentKind::GeminiCli {
        Vec::new()
    } else {
        vec![active.clone()]
    };
    if let Some(home) = &env.home_dir {
        let extra: &[&str] = match agent {
            AgentKind::Cursor => &["Library/Application Support/Cursor", ".config/Cursor"],
            AgentKind::CopilotCli => &[".copilot", ".github"],
            AgentKind::CodexCli => &[".codex"],
            AgentKind::GeminiCli => &[".gemini"],
            AgentKind::Crush => &[".crush"],
            _ => &[],
        };
        if home.is_absolute() {
            for relative in extra {
                let folder = home.join(relative);
                let key = guidance_file_key(&folder);
                if key != guidance_file_key(&active)
                    && !folders.iter().any(|path| guidance_file_key(path) == key)
                {
                    folders.push(folder);
                }
            }
        }
    }
    if agent == AgentKind::Cursor
        && let Some(override_dir) = env.checked_override(agent)?
    {
        let key = guidance_file_key(override_dir);
        if !folders.iter().any(|path| guidance_file_key(path) == key) {
            folders.push(override_dir.to_path_buf());
        }
    }
    Ok(folders)
}

/// Global folders that `agent` does not use now and that skim can have written to.
pub(super) fn unused_folders(env: &DetectionEnv, agent: AgentKind) -> anyhow::Result<Vec<PathBuf>> {
    let active = guidance_file_key(&env.resolve(agent, false)?);
    Ok(retired_folders(env, agent, false)?
        .into_iter()
        .filter(|folder| guidance_file_key(folder) != active)
        .collect())
}

/// The files of one scope that can hold an old hook entry.
fn retired_hook_files(
    env: &DetectionEnv,
    agent: AgentKind,
    project: bool,
) -> anyhow::Result<Vec<(PathBuf, SettingsFile)>> {
    let protocol = protocol_for_agent(agent);
    let mut files = Vec::new();
    for dir in retired_folders(env, agent, project)? {
        if agent == AgentKind::CopilotCli {
            files.push((dir.join("hooks").join(SKIM_JSON_NAME), SettingsFile::Agent));
            if project {
                continue;
            }
        }
        files.push((dir.join(protocol.config_filename()), SettingsFile::Agent));
        if agent == AgentKind::Cursor {
            files.push((dir.join(CURSOR_LEGACY_SETTINGS), SettingsFile::CursorLegacy));
        }
    }
    Ok(files)
}

/// The script that the entries of a hook file start.
fn retired_script(file: &Path) -> PathBuf {
    if file.file_name() == Some(SKIM_JSON_NAME.as_ref()) {
        file.with_file_name(HOOK_SCRIPT_NAME)
    } else {
        file.with_file_name("hooks").join(HOOK_SCRIPT_NAME)
    }
}

fn may_hold_retired_entry(file: &Path, agent: AgentKind) -> bool {
    may_hold_entry(file, |settings| {
        prune_before_hooks(settings, agent, &retired_script(file))
    })
}

fn retired_hook_changes(
    dry_run: bool,
    env: &DetectionEnv,
    agent: AgentKind,
    project: bool,
) -> anyhow::Result<Vec<HookChange>> {
    let files = retired_hook_files(env, agent, project)?;
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let scope = project
        .then(|| ProjectHookScope::for_current_folder(agent))
        .transpose()?;
    Ok(files
        .into_iter()
        .map(|(file, kind)| {
            let checked = || {
                let current = scope
                    .as_ref()
                    .map(|scope| scope.recheck(agent))
                    .transpose()?;
                settings_write_path(current.as_ref(), kind, &file)
            };
            let result = prune_hook_file(dry_run, agent, &retired_script(&file), checked);
            (file, result)
        })
        .collect())
}

fn prune_hook_file(
    dry_run: bool,
    agent: AgentKind,
    script: &Path,
    checked_path: impl Fn() -> anyhow::Result<PathBuf>,
) -> anyhow::Result<HookEffect> {
    let path = checked_path()?;
    let Some(mut settings) = read_hook_file(&path)? else {
        return Ok(HookEffect::default());
    };
    let changed = prune_before_hooks(&mut settings, agent, script);
    if changed && !dry_run {
        anyhow::ensure!(checked_path()? == path, "settings path changed");
        atomic_write_settings(&settings, &path)?;
    }
    Ok(HookEffect {
        changed,
        still_named: names_script(&settings),
    })
}

fn read_hook_file(path: &Path) -> anyhow::Result<Option<Value>> {
    let input = match read_regular_bounded(path, MAX_SETTINGS_SIZE) {
        Ok(input) => input,
        Err(ReadFailure::Missing) => return Ok(None),
        Err(_) => anyhow::bail!("could not read a regular settings file"),
    };
    let (text, _) = input
        .into_text()
        .map_err(|_| anyhow::anyhow!("settings are not UTF-8"))?;
    Ok(Some(serde_json::from_str(&text)?))
}

// Check every hook event, including commands with arguments. A match keeps the script.
fn names_script(settings: &Value) -> bool {
    settings
        .get("hooks")
        .is_some_and(|hooks| text_names_script(&hooks.to_string()))
}

fn text_names_script(text: &str) -> bool {
    text.split(|c: char| c.is_ascii_whitespace() || "\"'\\;|&()<>,[]{}".contains(c))
        .any(|part| {
            Path::new(part)
                .file_name()
                .is_some_and(|name| name == HOOK_SCRIPT_NAME)
        })
}

/// Copilot can store a second command in the same entry. Keep its options too.
fn keep_other_commands(entry: &mut Value, field: &str) -> bool {
    let Some(object) = entry.as_object_mut() else {
        return false;
    };
    object.shift_remove(field);
    ["powershell", "command", "bash", "hooks"]
        .iter()
        .any(|key| object.contains_key(*key))
}

fn prune_before_hooks(settings: &mut Value, agent: AgentKind, script: &Path) -> bool {
    if agent == AgentKind::Crush {
        return remove_old_entry(settings, script);
    }
    let Some(root) = settings.as_object_mut() else {
        return false;
    };
    let versioned = root.contains_key("version");
    let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else {
        return false;
    };
    let mut changed = false;
    let events: &[&str] = if agent == AgentKind::GeminiCli {
        &["BeforeTool"]
    } else {
        &["PreToolUse", "preToolUse"]
    };
    let expected = (agent == AgentKind::CodexCli).then(|| guidance_file_key(script));
    for &event in events {
        let Some(entries) = hooks.get_mut(event).and_then(Value::as_array_mut) else {
            continue;
        };
        let before = entries.len();
        entries.retain_mut(|entry| {
            let field = if agent == AgentKind::CopilotCli {
                "bash"
            } else {
                "command"
            };
            if agent == AgentKind::CodexCli && entry.get(field).is_some() {
                return true;
            }
            if agent == AgentKind::CopilotCli || entry.get(field).is_some() {
                if !names_hook_script(entry, field, script) {
                    return true;
                }
                changed = true;
                return keep_other_commands(entry, field);
            }
            let Some(commands) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let before = commands.len();
            commands.retain(|command| {
                if let Some(expected) = &expected {
                    // The old installer wrote one absolute path. Do not remove a
                    // user entry that names a different script with the same name.
                    command
                        .get("command")
                        .and_then(Value::as_str)
                        .is_none_or(|path| {
                            let path = Path::new(path);
                            !path.is_absolute() || guidance_file_key(path) != *expected
                        })
                } else {
                    !names_hook_script(command, "command", script)
                }
            });
            let removed = commands.len() < before;
            changed |= removed;
            !removed
                || !commands.is_empty()
                || entry.as_object().is_some_and(|object| {
                    object.keys().any(|key| key != "hooks" && key != "matcher")
                })
        });
        if entries.len() < before {
            changed = true;
            if entries.is_empty() {
                hooks.shift_remove(event);
            }
        }
    }
    if changed && hooks.is_empty() && !versioned {
        root.shift_remove("hooks");
    }
    changed
}

/// A folder that can hold the script of an earlier version.
struct ScriptFolder {
    config: PathBuf,
    project: bool,
    /// The first Copilot folder. The current hook files are in another one.
    legacy: bool,
}

impl ScriptFolder {
    fn script(&self) -> PathBuf {
        self.config.join("hooks").join(HOOK_SCRIPT_NAME)
    }

    /// Whether the folder has a script that is not a file of the user. A script
    /// that skim cannot check counts.
    fn may_hold_script(&self, flags: &InitFlags, agent: AgentKind) -> bool {
        let found =
            remove_retired_script(true, flags.force, agent, &self.config, &self.script(), None);
        !matches!(found, Ok(false))
    }
}

fn script_folders(env: &DetectionEnv, agent: AgentKind) -> anyhow::Result<Vec<ScriptFolder>> {
    let mut folders = Vec::new();
    for project in [true, false] {
        for config in retired_folders(env, agent, project)? {
            let key = guidance_file_key(&config);
            // In the home folder both scopes can name the same script.
            if !folders
                .iter()
                .any(|other: &ScriptFolder| guidance_file_key(&other.config) == key)
            {
                let legacy =
                    agent == AgentKind::CopilotCli && !project && config.ends_with(".github");
                folders.push(ScriptFolder {
                    config,
                    project,
                    legacy,
                });
            }
        }
    }
    Ok(folders)
}

/// Keep each script, because a hook file that skim did not check can start it.
fn keep_retired_scripts(
    flags: &InitFlags,
    env: &DetectionEnv,
    agent: AgentKind,
    output: &mut RetiredHookOutput<'_>,
) -> anyhow::Result<Cleanup> {
    let mut run = Cleanup::default();
    for folder in script_folders(env, agent)? {
        if folder.may_hold_script(flags, agent) {
            run.incomplete = true;
            output.note(format!(
                "  Note: kept {}: skim could not check each hook file",
                display_path(&folder.script())
            ));
        }
    }
    Ok(run)
}

fn clean_retired_scripts(
    flags: &InitFlags,
    env: &DetectionEnv,
    agent: AgentKind,
    output: &mut RetiredHookOutput<'_>,
) -> anyhow::Result<Cleanup> {
    let folders = script_folders(env, agent)?;
    let mut run = Cleanup::default();
    if folders.is_empty() {
        return Ok(run);
    }
    let scope = folders
        .iter()
        .any(|folder| folder.project)
        .then(|| ProjectHookScope::for_current_folder(agent))
        .transpose()?;
    if agent == AgentKind::CopilotCli {
        let mut checked = Vec::new();
        for project in [true, false] {
            let files = retired_hook_files(env, agent, project)?;
            checked.extend(files.into_iter().map(|(file, _)| file));
        }
        for folder in &folders {
            match other_copilot_hooks_name_script(&folder.config, folder.legacy, &checked) {
                Ok(false) => {}
                Ok(true) => return Ok(run),
                Err(error) => {
                    if flags.uninstall && folders.iter().any(|f| f.may_hold_script(flags, agent)) {
                        run.incomplete = true;
                        output.note(format!(
                            "  Note: kept the Copilot script: {}: {}",
                            display_path(&folder.config),
                            first_line(&error)
                        ));
                    }
                    return Ok(run);
                }
            }
        }
    }
    // The project folder can also be a global one: in the home folder, or
    // through a link. Compare the real paths.
    let global_scripts: Vec<_> = retired_folders(env, agent, false)?
        .into_iter()
        .map(|config| guidance_file_key(&config.join("hooks").join(HOOK_SCRIPT_NAME)))
        .collect();
    for folder in folders {
        if !flags.uninstall
            && matches!(agent, AgentKind::Cursor | AgentKind::CopilotCli)
            && global_scripts.contains(&guidance_file_key(&folder.script()))
        {
            continue;
        }
        let scope = scope.as_ref().filter(|_| folder.project);
        let script = folder.script();
        let result = remove_retired_script(
            output.read_only(),
            // At init, `--force` is about the new hook, not about this script.
            flags.uninstall && flags.force,
            agent,
            &folder.config,
            &script,
            scope,
        );
        let is_kept = result.is_err();
        if is_kept && !flags.uninstall {
            continue;
        }
        run.incomplete |= is_kept;
        run.changed |= output.hook_change(&script, result, "hook script");
        if is_kept {
            continue;
        }
        // Also without a script: an earlier run can leave only the record.
        let result = remove_retired_record(output.read_only(), agent, &folder.config, scope);
        if result.is_err() && !flags.uninstall {
            continue;
        }
        run.incomplete |= result.is_err();
        let record = crate::cmd::integrity::manifest_path(&folder.config, agent.cli_name());
        run.changed |= output.hook_change(&record, result, "hook record");
    }
    Ok(run)
}

/// Whether the text of a hook script says that skim wrote it for another agent.
fn is_script_of_other_agent(text: &str, agent: AgentKind) -> bool {
    text.lines()
        .take(3)
        .find_map(|line| line.strip_prefix("# Generated by: skim init --agent "))
        .and_then(|rest| rest.split_whitespace().next())
        .is_some_and(|name| name != agent.cli_name())
}

/// Remove the script of an earlier version. Return `false` if there is none, if
/// the file has no record and no skim marker, so it is a file of the user, or if
/// it is the script of another agent (a hooks folder can be a link).
fn remove_retired_script(
    dry_run: bool,
    force: bool,
    agent: AgentKind,
    config: &Path,
    script: &Path,
    scope: Option<&ProjectHookScope>,
) -> anyhow::Result<bool> {
    use crate::cmd::integrity::{ScriptIntegrity, classify_script_integrity};
    let input = match read_regular_bounded(script, MAX_SETTINGS_SIZE) {
        Ok(input) => input,
        Err(ReadFailure::Missing) => return Ok(false),
        Err(_) => anyhow::bail!("could not read a regular hook script"),
    };
    let text = input.into_text().ok().map(|(text, _)| text);
    if text
        .as_deref()
        .is_some_and(|text| is_script_of_other_agent(text, agent))
    {
        return Ok(false);
    }
    match classify_script_integrity(config, agent.cli_name(), script) {
        ScriptIntegrity::Verified => {}
        ScriptIntegrity::NoManifest => {
            if !text
                .ok_or_else(|| anyhow::anyhow!("script is not UTF-8"))?
                .lines()
                .take(3)
                .any(|line| line.starts_with("# skim-hook v"))
            {
                return Ok(false);
            }
        }
        ScriptIntegrity::Tampered if force => {}
        ScriptIntegrity::Tampered => {
            anyhow::bail!("the hook script does not match its record; use --force to remove it")
        }
        ScriptIntegrity::Unreadable => anyhow::bail!("could not check the hook script"),
    }
    if !dry_run {
        if let Some(scope) = scope {
            scope.recheck(agent)?;
        }
        std::fs::remove_file(script)?;
    }
    Ok(true)
}

/// Remove the record of a script that is not there. Return whether there was one.
fn remove_retired_record(
    dry_run: bool,
    agent: AgentKind,
    config: &Path,
    scope: Option<&ProjectHookScope>,
) -> anyhow::Result<bool> {
    use crate::cmd::integrity::{manifest_path, remove_hash_manifest};
    if !is_present(&manifest_path(config, agent.cli_name())) {
        return Ok(false);
    }
    if !dry_run {
        if let Some(scope) = scope {
            scope.recheck(agent)?;
        }
        remove_hash_manifest(config, agent.cli_name())?;
    }
    Ok(true)
}

/// Keep the script if a different file can still call it: a file in the hooks
/// folder, or a settings file. `checked` are the files that the cleanup changes.
fn other_copilot_hooks_name_script(
    config: &Path,
    legacy_folder: bool,
    checked: &[PathBuf],
) -> anyhow::Result<bool> {
    const MAX_HOOK_FILES: usize = 50;
    const SETTINGS: [&str; 4] = [
        "settings.json",
        "config.json",
        "copilot/settings.json",
        "copilot/settings.local.json",
    ];
    for path in SETTINGS.map(|name| config.join(name)) {
        // The text, because these files can hold comments.
        let is_other = !checked.contains(&path);
        if is_other && may_hold_text(&path) {
            return Ok(true);
        }
    }
    let entries = match std::fs::read_dir(config.join("hooks")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    for (index, entry) in entries.take(MAX_HOOK_FILES + 1).enumerate() {
        anyhow::ensure!(
            index < MAX_HOOK_FILES,
            "could not check all Copilot hook files"
        );
        let path = entry?.path();
        if path.extension() == Some("json".as_ref())
            && (legacy_folder || path.file_name() != Some(SKIM_JSON_NAME.as_ref()))
            && read_hook_file(&path)?.as_ref().is_some_and(names_script)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Remove the policy file that earlier versions wrote for Gemini CLI.
///
/// It needs no consent, because it can only make the allow list smaller.
pub(super) fn remove_old_policy(config_dir: &Path, dry_run: bool) {
    let mode = if dry_run {
        PruneMode::Plan
    } else {
        PruneMode::Apply
    };
    match remove_old_gemini_policy(config_dir, mode) {
        Ok(None) => {}
        Ok(Some(path)) if dry_run => println!(
            "  [dry-run] Would remove the old policy file {}",
            path.display()
        ),
        Ok(Some(path)) => println!(
            "  {} Removed the old policy file {}",
            check_mark(true),
            path.display()
        ),
        Err(error) => {
            let _ = write_line_to_stderr(&format!(
                "  Note: did not remove the old policy file: {}",
                first_line(&error)
            ));
        }
    }
}

fn first_line(error: &anyhow::Error) -> String {
    error.to_string().lines().next().unwrap_or_default().into()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::cell::Cell;
    use std::fs;

    use super::*;

    /// The path can change between the check and the write. Then nothing changes.
    #[test]
    fn a_hook_file_path_that_changes_before_the_write_stops_it() {
        const TEXT: &str = r#"{"hooks":{"preToolUse":[{"command":"./hooks/skim-rewrite.sh"}]}}"#;
        let dir = tempfile::tempdir().unwrap();
        let [first, second] = ["first.json", "second.json"].map(|name| dir.path().join(name));
        for file in [&first, &second] {
            fs::write(file, TEXT).unwrap();
        }
        let script = dir.path().join("hooks").join(HOOK_SCRIPT_NAME);
        let prune = |second: &Path| {
            let calls = Cell::new(0);
            prune_hook_file(false, AgentKind::Cursor, &script, || {
                calls.set(calls.get() + 1);
                let path = if calls.get() == 1 { &first } else { second };
                Ok(path.to_path_buf())
            })
        };

        let error = prune(&second).err().unwrap();
        assert_eq!(error.to_string(), "settings path changed");
        for file in [&first, &second] {
            assert_eq!(fs::read_to_string(file).unwrap(), TEXT);
        }

        assert!(
            prune(&first).unwrap().changed,
            "a path that stays is edited"
        );
        assert_eq!(fs::read_to_string(&second).unwrap(), TEXT);
    }
}
