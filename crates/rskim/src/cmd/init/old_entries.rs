//! Remove what earlier versions wrote for an agent that cannot read it.
//!
//! Crush stops at a hook entry without a `command` of its own, and Gemini CLI
//! reports an error for a policy rule without its required fields. A failure is
//! one line on stderr and does not stop the caller.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::flags::{DetectionEnv, InitFlags};
use super::helpers::{
    HOOK_SCRIPT_NAME, atomic_write_settings, check_mark, load_or_create_settings,
    resolve_real_settings_path,
};
use super::hook_scope::ProjectHookScope;
use crate::cmd::display_path;
use crate::cmd::hooks::protocol_for_agent;
use crate::cmd::permissions::{PruneMode, remove_old_gemini_policy};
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
                Ok(mut settings) => remove_old_entry(&mut settings).then(|| {
                    format!(
                        "Crush: Remove the old skim hook entry from {}",
                        display_path(&path)
                    )
                }),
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
    hook.get("command")
        .and_then(Value::as_str)
        .is_some_and(|command| {
            Path::new(command.trim_matches(['"', '\'']))
                .file_name()
                .is_some_and(|name| name == HOOK_SCRIPT_NAME)
        })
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
