//! Remove what earlier versions wrote for an agent that cannot read it.
//!
//! Crush stops at a hook entry without a `command` of its own, and Gemini CLI
//! reports an error for a policy rule without its required fields. A failure is
//! one line on stderr and does not stop the caller.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::flags::{DetectionEnv, InitFlags};
use super::helpers::{
    HOOK_SCRIPT_NAME, atomic_write_settings, check_mark, confirm_proceed, load_or_create_settings,
    resolve_real_settings_path,
};
use super::hook_scope::{
    CURSOR_LEGACY_SETTINGS, ProjectHookScope, SettingsFile, settings_write_path,
};
use super::state::MAX_SETTINGS_SIZE;
use crate::cmd::display_path;
use crate::cmd::execution::write_line_to_stderr;
use crate::cmd::hooks::{copilot::SKIM_JSON_NAME, protocol_for_agent};
use crate::cmd::permissions::{PruneMode, remove_old_gemini_policy};
use crate::cmd::safe_fs::{ReadFailure, read_regular_bounded};
use crate::cmd::session::AgentKind;

/// Remove the old hook entry from the Crush configuration of this project and of
/// the home folder.
///
/// It runs for Crush and when no agent is named. It does not depend on a Crush
/// folder in the home folder, because Crush can keep its configuration elsewhere.
/// An uninstall asks first.
pub(super) fn remove_old_crush_hooks(flags: &InitFlags, env: &DetectionEnv) {
    if flags.agent.is_some_and(|agent| agent != AgentKind::Crush) {
        return;
    }
    let mut project_config = None;
    for project in [true, false] {
        let result = crush_config(project, env).and_then(|config| {
            // The project folder can be the home folder.
            if project_config.as_ref() == Some(&config) {
                return Ok(());
            }
            remove_from_config(&config, flags)?;
            project_config = Some(config);
            Ok(())
        });
        if let Err(error) = result {
            eprintln!(
                "  Note: did not change the Crush configuration: {}",
                first_line(&error)
            );
        }
    }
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

fn remove_from_config(config: &Path, flags: &InitFlags) -> anyhow::Result<()> {
    let mut settings = load_or_create_settings(config)?;
    if !remove_old_entry(&mut settings) {
        return Ok(());
    }
    if flags.dry_run {
        println!(
            "  [dry-run] Would remove the old skim hook entry from {}",
            display_path(config)
        );
        return Ok(());
    }
    if flags.uninstall && !flags.yes {
        println!(
            "    * Remove the old skim hook entry from {}",
            display_path(config)
        );
        if !confirm_proceed()? {
            println!("  Cancelled.");
            return Ok(());
        }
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
fn remove_old_entry(settings: &mut Value) -> bool {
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
        commands.retain(|command| !starts_hook_script(command));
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

fn starts_hook_script(hook: &Value) -> bool {
    names_hook_script(hook, "command")
}

fn names_hook_script(hook: &Value, field: &str) -> bool {
    hook.get(field)
        .and_then(Value::as_str)
        .is_some_and(|command| {
            Path::new(command.trim_matches(['"', '\'']))
                .file_name()
                .is_some_and(|name| name == HOOK_SCRIPT_NAME)
        })
}

/// Check both scopes before agent detection. Report only files that change or
/// files that cannot be checked.
pub(super) fn clean_retired_hooks(flags: &InitFlags, env: &DetectionEnv) {
    for agent in [AgentKind::Cursor, AgentKind::CopilotCli] {
        for project in [true, false] {
            let changes = retired_hook_changes(flags, env, agent, project);
            match changes {
                Ok(changes) => {
                    for (file, result) in changes {
                        report_hook_change(flags, &file, result);
                    }
                }
                Err(error) => {
                    let _ = write_line_to_stderr(&format!(
                        "  Note: did not change the {} hooks: {}",
                        agent.display_name(),
                        first_line(&error)
                    ));
                }
            }
        }
    }
}

type HookChange = (PathBuf, anyhow::Result<bool>);

fn retired_hook_changes(
    flags: &InitFlags,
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
            let result = prune_hook_file(flags.dry_run, agent, checked);
            (file, result)
        })
        .collect())
}

fn prune_hook_file(
    dry_run: bool,
    agent: AgentKind,
    checked_path: impl Fn() -> anyhow::Result<PathBuf>,
) -> anyhow::Result<bool> {
    let path = checked_path()?;
    let input = match read_regular_bounded(&path, MAX_SETTINGS_SIZE) {
        Ok(input) => input,
        Err(ReadFailure::Missing) => return Ok(false),
        Err(_) => anyhow::bail!("could not read a regular settings file"),
    };
    let (text, _) = input
        .into_text()
        .map_err(|_| anyhow::anyhow!("settings are not UTF-8"))?;
    let mut settings: Value = serde_json::from_str(&text)?;
    let changed = prune_before_hooks(&mut settings, agent);
    if changed && !dry_run {
        anyhow::ensure!(checked_path()? == path, "settings path changed");
        atomic_write_settings(&settings, &path)?;
    }
    Ok(changed)
}

fn report_hook_change(flags: &InitFlags, file: &Path, result: anyhow::Result<bool>) {
    let path = display_path(file);
    match result {
        Ok(true) if flags.dry_run => {
            println!("  [dry-run] Would remove the old skim hook entry from {path}")
        }
        Ok(true) => println!(
            "  {} Removed the old skim hook entry from {path}",
            check_mark(true)
        ),
        Ok(false) => {}
        Err(error) => {
            let _ = write_line_to_stderr(&format!(
                "  Note: did not change {path}: {}",
                first_line(&error)
            ));
        }
    }
}

fn prune_before_hooks(settings: &mut Value, agent: AgentKind) -> bool {
    let Some(root) = settings.as_object_mut() else {
        return false;
    };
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
            if agent == AgentKind::CopilotCli {
                return !names_hook_script(entry, "bash");
            }
            if entry.get("command").is_some() {
                return !starts_hook_script(entry);
            }
            let Some(commands) = entry.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let before = commands.len();
            commands.retain(|command| !starts_hook_script(command));
            let removed = commands.len() < before;
            changed |= removed;
            !removed || !commands.is_empty()
        });
        if entries.len() < before {
            changed = true;
            if entries.is_empty() {
                hooks.shift_remove(event);
            }
        }
    }
    if changed && hooks.is_empty() {
        root.shift_remove("hooks");
    }
    changed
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
