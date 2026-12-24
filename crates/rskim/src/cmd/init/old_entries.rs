//! Remove what earlier versions wrote for an agent that cannot read it.
//!
//! Crush stops at a hook entry without a `command` of its own, and Gemini CLI
//! reports an error for a policy rule without its required fields. A failure is
//! one line on stderr and does not stop the caller.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::flags::{DetectionEnv, InitFlags};
use super::helpers::{
    HOOK_SCRIPT_NAME, atomic_write_settings, check_mark, display_entries, load_or_create_settings,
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
    remove_old_gemini_policy,
};
use crate::cmd::safe_fs::{ReadFailure, read_regular_bounded};
use crate::cmd::session::AgentKind;

/// Remove the old hook entry from the Crush configuration of this project and of
/// the home folder.
///
/// It runs for Crush and when no agent is named. It does not depend on a Crush
/// folder in the home folder, because Crush can keep its configuration elsewhere.
/// The caller confirms the entire uninstall before it calls this function.
pub(super) fn remove_old_crush_hooks(flags: &InitFlags, env: &DetectionEnv) {
    for config in crush_configs(flags, env) {
        if let Err(error) = config.and_then(|path| remove_from_config(&path, flags)) {
            let _ = crate::cmd::execution::write_line_to_stderr(&format!(
                "  Note: did not change the Crush configuration: {}",
                first_line(&error)
            ));
        }
    }
}

/// Use the same files in the uninstall list and the cleanup.
fn crush_configs(flags: &InitFlags, env: &DetectionEnv) -> Vec<anyhow::Result<PathBuf>> {
    if flags.agent.is_some_and(|agent| agent != AgentKind::Crush) {
        return Vec::new();
    }
    let project = crush_config(true, env);
    let global = crush_config(false, env);
    if matches!((&project, &global), (Ok(a), Ok(b)) if a == b) {
        vec![project]
    } else {
        vec![project, global]
    }
}

pub(super) fn plan_old_crush_hooks(flags: &InitFlags, env: &DetectionEnv) -> Vec<String> {
    crush_configs(flags, env)
        .into_iter()
        .filter_map(|config| match config {
            Ok(path) => match load_or_create_settings(&path) {
                Ok(mut settings) => {
                    remove_old_entry(&mut settings, &crush_script(&path)).then(|| {
                        format!(
                            "Crush: Remove the old skim hook entry from {}",
                            display_path(&path)
                        )
                    })
                }
                Err(_) => Some(format!(
                    "Crush: Check for an old skim hook entry in {}",
                    display_path(&path)
                )),
            },
            Err(_) => Some("Crush: Check for old skim hook entries".to_owned()),
        })
        .collect()
}

/// The configuration file of Crush that a write goes to.
fn crush_config(project: bool, env: &DetectionEnv) -> anyhow::Result<PathBuf> {
    if project {
        return ProjectHookScope::for_current_folder(AgentKind::Crush)?
            .settings_path()
            .map(Path::to_path_buf)
            .ok_or_else(|| anyhow::anyhow!("no checked path for project settings"));
    }
    let file = protocol_for_agent(AgentKind::Crush).config_filename();
    let path = resolve_real_settings_path(&env.resolve(AgentKind::Crush, false)?.join(file))?;
    Ok(path.canonicalize().unwrap_or(path))
}

fn crush_script(config: &Path) -> PathBuf {
    config.with_file_name("hooks").join(HOOK_SCRIPT_NAME)
}

fn remove_from_config(config: &Path, flags: &InitFlags) -> anyhow::Result<()> {
    let mut settings = load_or_create_settings(config)?;
    if !remove_old_entry(&mut settings, &crush_script(config)) {
        return Ok(());
    }
    if flags.dry_run {
        println!(
            "  [dry-run] Would remove the old skim hook entry from {}",
            display_path(config)
        );
        return Ok(());
    }
    atomic_write_settings(&settings, config)?;
    println!(
        "  {} Removed the old skim hook entry from {}",
        check_mark(true),
        display_path(config)
    );
    Ok(())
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
) {
    retired_hooks(flags, env, &mut RetiredHookOutput::Plan { lines, notes });
}

/// Check both scopes for the named agent, or for both agents if none is named.
/// This check does not depend on agent detection.
pub(super) fn clean_retired_hooks(flags: &InitFlags, env: &DetectionEnv) -> bool {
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
) -> bool {
    let mut any_change = false;
    for agent in [AgentKind::Cursor, AgentKind::CopilotCli] {
        if flags.agent.is_some_and(|named| named != agent) {
            continue;
        }
        let mut changed = false;
        let mut keep_scripts = false;
        for project in [true, false] {
            match retired_hook_changes(output.read_only(), env, agent, project) {
                Ok(changes) => {
                    for (file, result) in changes {
                        keep_scripts |= result.as_ref().map_or(true, |effect| effect.still_named);
                        changed |= output.hook_change(
                            &file,
                            result.map(|effect| effect.changed),
                            "hook entry from",
                        );
                    }
                }
                Err(error) => {
                    keep_scripts = true;
                    output.note(format!(
                        "  Note: did not change the {} hooks: {}",
                        agent.display_name(),
                        first_line(&error)
                    ));
                }
            }
        }
        if flags.uninstall && !keep_scripts {
            changed |= clean_retired_scripts(flags, env, agent, output);
        }
        if agent == AgentKind::CopilotCli {
            if changed && !output.read_only() {
                println!("  To finish, restart open Copilot sessions.");
            }
            changed |= clean_old_copilot_permissions(env, output);
        }
        any_change |= changed;
    }
    any_change
}

fn clean_old_copilot_permissions(env: &DetectionEnv, output: &mut RetiredHookOutput<'_>) -> bool {
    let agent = AgentKind::CopilotCli;
    let protocol = protocol_for_agent(agent);
    let mode = if output.read_only() {
        PruneMode::Plan
    } else {
        PruneMode::Apply
    };
    let mut changed = false;
    for project in [true, false] {
        let result = env.resolve(agent, project).and_then(|dir| {
            let config = protocol.hook_config_dir(&dir, project, env.override_for(agent).is_some());
            let scope = project
                .then(|| ProjectHookScope::for_current_folder(agent))
                .transpose()?;
            let removed = remove_old_copilot_permissions(&config, mode, || {
                if let Some(scope) = &scope {
                    let scope = scope.recheck(agent)?;
                    return scope
                        .permission_config_path(agent)?
                        .map(Path::to_path_buf)
                        .ok_or_else(|| anyhow::anyhow!("no checked path for Copilot permissions"));
                }
                resolve_real_settings_path(&config.join(COPILOT_PERMISSIONS))
            })?;
            Ok(removed.map(|(path, entries)| (path, entries, config.join(SIDECAR_FILENAME))))
        });
        match result {
            Ok(None) => {}
            Ok(Some((path, entries, record))) => {
                changed = true;
                if !entries.is_empty() {
                    let entries = display_entries(&entries);
                    match output {
                        RetiredHookOutput::DryRun => println!(
                            "  [dry-run] Would remove entries that skim no longer seeds: {entries}"
                        ),
                        RetiredHookOutput::Plan { .. } | RetiredHookOutput::Apply => output.change(
                            format!("old Copilot allow entries from {}: {entries}", display_path(&path)),
                        ),
                    }
                }
                output.change(format!("the old Copilot permission record {}", display_path(&record)));
            }
            Err(error) => output.note(format!(
                "  Note: GitHub Copilot CLI: could not complete the cleanup of {COPILOT_PERMISSIONS}: {}",
                first_line(&error)
            )),
        }
    }
    changed
}

#[derive(Default)]
struct HookEffect {
    changed: bool,
    still_named: bool,
}

type HookChange = (PathBuf, anyhow::Result<HookEffect>);

/// List the files that cleanup would change. Skip files that cannot be checked.
pub(crate) fn retired_hook_paths(env: &DetectionEnv, agent: AgentKind) -> Vec<PathBuf> {
    if !matches!(agent, AgentKind::Cursor | AgentKind::CopilotCli) {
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

fn retired_hook_changes(
    dry_run: bool,
    env: &DetectionEnv,
    agent: AgentKind,
    project: bool,
) -> anyhow::Result<Vec<HookChange>> {
    let dir = env.resolve(agent, project)?;
    let scope = project
        .then(|| ProjectHookScope::for_current_folder(agent))
        .transpose()?;
    let protocol = protocol_for_agent(agent);
    let hook_dir = protocol.hook_config_dir(&dir, project, env.override_for(agent).is_some());
    let mut files = Vec::new();
    if agent == AgentKind::Cursor {
        files.push((dir.join(protocol.config_filename()), SettingsFile::Agent));
        files.push((dir.join(CURSOR_LEGACY_SETTINGS), SettingsFile::CursorLegacy));
    } else {
        files.push((
            hook_dir.join("hooks").join(SKIM_JSON_NAME),
            SettingsFile::Agent,
        ));
        if !project {
            files.push((dir.join(protocol.config_filename()), SettingsFile::Agent));
        }
    }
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
            let script = if file.file_name() == Some(SKIM_JSON_NAME.as_ref()) {
                file.with_file_name(HOOK_SCRIPT_NAME)
            } else {
                file.with_file_name("hooks").join(HOOK_SCRIPT_NAME)
            };
            let result = prune_hook_file(dry_run, agent, &script, checked);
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
    settings.get("hooks").is_some_and(|hooks| {
        hooks
            .to_string()
            .split(|c: char| c.is_ascii_whitespace() || "\"'\\;|&()<>,[]{}".contains(c))
            .any(|part| {
                Path::new(part)
                    .file_name()
                    .is_some_and(|name| name == HOOK_SCRIPT_NAME)
            })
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
    let Some(root) = settings.as_object_mut() else {
        return false;
    };
    let versioned = root.contains_key("version");
    let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else {
        return false;
    };
    let mut changed = false;
    for event in ["PreToolUse", "preToolUse"] {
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
            commands.retain(|command| !names_hook_script(command, "command", script));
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

fn clean_retired_scripts(
    flags: &InitFlags,
    env: &DetectionEnv,
    agent: AgentKind,
    output: &mut RetiredHookOutput<'_>,
) -> bool {
    let protocol = protocol_for_agent(agent);
    let mut locations = Vec::new();
    for project in [true, false] {
        let Ok(dir) = env.resolve(agent, project) else {
            return false;
        };
        let Ok(scope) = project
            .then(|| ProjectHookScope::for_current_folder(agent))
            .transpose()
        else {
            return false;
        };
        let hook_dir = protocol.hook_config_dir(&dir, project, env.override_for(agent).is_some());
        if hook_dir != dir {
            locations.push((dir, None, true));
        }
        locations.push((hook_dir, scope, false));
    }
    if agent == AgentKind::CopilotCli {
        for (config, _, legacy) in &locations {
            match other_copilot_hooks_name_script(config, *legacy) {
                Ok(false) => {}
                Ok(true) => return false,
                Err(error) => {
                    output.note(format!(
                        "  Note: kept the Copilot script: {}: {}",
                        display_path(config),
                        first_line(&error)
                    ));
                    return false;
                }
            }
        }
    }
    let mut changed = false;
    for (config, scope, _) in locations {
        let script = config.join("hooks").join(HOOK_SCRIPT_NAME);
        let record = crate::cmd::integrity::manifest_path(&config, agent.cli_name());
        let has_record = record.symlink_metadata().is_ok();
        let result = remove_retired_script(
            output.read_only(),
            flags.force,
            agent,
            &config,
            &script,
            scope.as_ref(),
        );
        let removed = output.hook_change(&script, result, "hook script");
        if removed && has_record {
            output.change(format!(
                "the old skim hook record {}",
                display_path(&record)
            ));
        }
        changed |= removed;
    }
    changed
}

fn remove_retired_script(
    dry_run: bool,
    force: bool,
    agent: AgentKind,
    config: &Path,
    script: &Path,
    scope: Option<&ProjectHookScope>,
) -> anyhow::Result<bool> {
    use crate::cmd::integrity::{ScriptIntegrity, classify_script_integrity, remove_hash_manifest};
    let input = match read_regular_bounded(script, MAX_SETTINGS_SIZE) {
        Ok(input) => input,
        Err(ReadFailure::Missing) => return Ok(false),
        Err(_) => anyhow::bail!("could not read a regular hook script"),
    };
    match classify_script_integrity(config, agent.cli_name(), script) {
        ScriptIntegrity::Verified => {}
        ScriptIntegrity::NoManifest => {
            let (text, _) = input
                .into_text()
                .map_err(|_| anyhow::anyhow!("script is not UTF-8"))?;
            if !text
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
        remove_hash_manifest(config, agent.cli_name())?;
    }
    Ok(true)
}

/// Keep the script if a different file in the hooks folder can still call it.
fn other_copilot_hooks_name_script(config: &Path, legacy_folder: bool) -> anyhow::Result<bool> {
    const MAX_HOOK_FILES: usize = 50;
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
        Err(error) => eprintln!(
            "  Note: did not remove the old policy file: {}",
            first_line(&error)
        ),
    }
}

fn first_line(error: &anyhow::Error) -> String {
    error.to_string().lines().next().unwrap_or_default().into()
}
