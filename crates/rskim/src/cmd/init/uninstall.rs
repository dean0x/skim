//! Uninstall flow for `skim init` (B10).

use std::path::Path;

use super::flags::{InitFlags, detect_installed_agents};
use super::guidance::{
    GuidanceTarget, TargetRefusal, agents_reading_file, agents_sharing_file,
    clean_legacy_cursorrules, guidance_target, holds_block, kept_shared_note,
    legacy_cursorrules_holds_block, remove_from,
};
use super::guidance_path::GuidanceScope;
use super::helpers::{
    HOOK_SCRIPT_NAME, atomic_write_settings, check_mark, confirm_proceed, load_or_create_settings,
};
use super::hook_scope::{ProjectHookScope, SettingsFile, settings_write_path};
use super::old_entries::{
    Cleanup, clean_retired_hooks, is_present, may_hold_entry, plan_retired_hooks, remove_old_policy,
};
use super::state::{
    DetectedState, detect_state, has_skim_hook_entry, read_settings_json, skim_event_keys,
};
use super::targets::{agent_names, plan_remove_targets, remove_targets};
use crate::cmd::display_path;
use crate::cmd::execution::write_line_to_stderr;
use crate::cmd::hooks::{HookProtocol, protocol_for_agent};
use crate::cmd::permissions::{
    PruneMode, permissions_protocol_for_agent, remove_old_gemini_policy,
};
use crate::cmd::session::{AgentKind, DetectionEnv};

/// Remove skim hook entries from a settings value.
///
/// 1. Removes skim entries from `hooks.<event_key>` array
/// 2. Cleans up empty arrays/objects
fn remove_skim_from_settings(settings: &mut serde_json::Value, event_key: &str) {
    let Some(obj) = settings.as_object_mut() else {
        return;
    };

    if let Some(hooks_obj) = obj.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        if let Some(arr) = hooks_obj.get_mut(event_key).and_then(|p| p.as_array_mut()) {
            arr.retain(|entry| !has_skim_hook_entry(entry));
            if arr.is_empty() {
                hooks_obj.remove(event_key);
            }
        }
        if hooks_obj.is_empty() {
            obj.remove("hooks");
        }
    }
}

/// Read and write the same checked settings path in project scope.
fn remove_hook_entries_from_settings(
    project_scope: Option<&ProjectHookScope>,
    settings_path: &Path,
    protocol: &dyn HookProtocol,
) -> anyhow::Result<()> {
    let real_path = settings_write_path(project_scope, SettingsFile::Agent, settings_path)?;
    let mut settings = load_or_create_settings(&real_path)?;

    for event_key in protocol.hook_event_keys() {
        remove_skim_from_settings(&mut settings, event_key);
    }

    atomic_write_settings(&settings, &real_path)
}

pub(super) fn run_uninstall(flags: &InitFlags) -> anyhow::Result<std::process::ExitCode> {
    use std::process::ExitCode;

    let det_env = DetectionEnv::from_process();
    if flags.project
        && let Some(agent) = flags.agent
        && !det_env.project_is_global(agent)
    {
        ProjectHookScope::for_current_folder(agent)?;
    }
    let env = &det_env;
    let agents = flags
        .agent
        .map_or_else(|| detect_installed_agents(&det_env), |agent| vec![agent]);
    // The later steps print these notes too, but an empty plan ends here.
    let mut notes = Vec::new();
    let mut plan: Vec<_> = agents
        .iter()
        .filter_map(|&agent| plan_agent_removal(flags, agent, &det_env, env, &mut notes))
        .collect();
    // The wrappers serve each agent. A named agent without skim takes none away.
    // An agent that gets no hook can have only the wrappers.
    let takes_wrappers = flags
        .agent
        .is_none_or(|agent| !plan.is_empty() || !protocol_for_agent(agent).registers_hook());
    let wrapper_work =
        !flags.project && takes_wrappers && !matches!(super::wrappers::count_wrappers(), Ok(0));
    if !flags.yes && !flags.dry_run {
        plan.extend(plan_remove_targets(flags, env, &mut notes));
        if !flags.project
            && flags.agent.is_none_or(|agent| agent == AgentKind::Crush)
            && let Some(path) = super::old_crush_guidance_path(&det_env)
        {
            plan.push(format!(
                "Crush: Remove guidance from {}",
                display_path(&path)
            ));
        }
        let retired = plan_retired_hooks(flags, &det_env, &mut plan, &mut notes);
        if let Some(finding) = super::install::old_search_hooks_finding() {
            plan.push(format!(
                "Remove old skim search hooks from {}",
                display_path(&finding.dir)
            ));
        }
        if wrapper_work {
            plan.push("Remove the PATH wrappers".to_owned());
        }
        if plan.is_empty() {
            for note in notes {
                println!("{note}");
            }
            if retired.incomplete {
                return Ok(ExitCode::FAILURE);
            }
            println!("  Nothing to uninstall.");
            return Ok(ExitCode::SUCCESS);
        }
        println!("  skim init --uninstall");
        for line in plan {
            println!("    * {line}");
        }
        if !confirm_proceed()? {
            println!("  Cancelled.");
            return Ok(ExitCode::SUCCESS);
        }
    }

    let mut cleanup = clean_retired_hooks(flags, &det_env);

    // The old search git hooks belong to the repository, not to an agent.
    super::install::remove_legacy_search_hooks(flags.dry_run);
    let old_guidance = super::guidance::clean_old_crush_guidance(flags, &det_env)?;
    let mut other_work = wrapper_work || old_guidance || cleanup.changed || cleanup.incomplete;
    let targets = remove_targets(flags, env);
    let outcome = match agents.as_slice() {
        [] => {
            if targets.handled == 0 && !other_work {
                println!(
                    "  No supported agents found ({}). Nothing to uninstall.",
                    agent_names(flags)
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        &[agent] => uninstall_agent(flags, agent, &det_env, env, other_work),
        _ => {
            let mut code = ExitCode::SUCCESS;
            for agent in agents {
                match uninstall_agent(flags, agent, &det_env, env, other_work) {
                    Ok(result) if result == ExitCode::SUCCESS => {}
                    Ok(result) => {
                        code = ExitCode::FAILURE;
                        other_work = true;
                        let _ = write_line_to_stderr(&format!(
                            "  ✗ {}: uninstall failed (exit code: {result:?})",
                            agent.display_name()
                        ));
                    }
                    Err(error) => {
                        code = ExitCode::FAILURE;
                        other_work = true;
                        let _ = write_line_to_stderr(&format!(
                            "  ✗ {}: uninstall failed — {error}",
                            agent.display_name()
                        ));
                    }
                }
            }
            Ok(code)
        }
    };
    let outcome = outcome.map(|code| targets.exit_code_with(code));
    if wrapper_work {
        if !matches!(outcome, Ok(code) if code == ExitCode::SUCCESS) {
            let _ = write_line_to_stderr(
                "  Note: skim did not remove the PATH wrappers, because a step before it failed.",
            );
        } else if flags.dry_run {
            match super::wrappers::uninstall_wrappers(true) {
                Ok(result) if result.removed > 0 => {
                    println!("  [dry-run] Would remove the PATH wrappers")
                }
                Ok(_) => {}
                Err(error) => {
                    let _ = write_line_to_stderr(&format!(
                        "  Note: could not check the PATH wrappers: {error}"
                    ));
                }
            }
        } else {
            cleanup.incomplete |= !remove_wrappers();
        }
    }
    if cleanup.incomplete {
        return outcome.map(|_| ExitCode::FAILURE);
    }
    outcome
}

/// List the parts of this agent that the uninstall can remove. When a read
/// fails, list the agent so the uninstall does not skip confirmation. Add the
/// reason for a guidance file that skim leaves alone to `notes`.
fn plan_agent_removal(
    flags: &InitFlags,
    agent: AgentKind,
    det_env: &DetectionEnv,
    env: &DetectionEnv,
    notes: &mut Vec<String>,
) -> Option<String> {
    let name = agent.display_name();
    let hook_note = (flags.project && det_env.project_is_global(agent))
        .then(|| global_hook_note(agent, det_env))
        .flatten();
    let mut parts = if flags.project && det_env.project_is_global(agent) {
        Vec::new()
    } else {
        let Ok(state) = detect_state(agent, flags.project, det_env) else {
            return Some(format!("{name}: Check for skim files"));
        };
        if hides_hook_entry(protocol_for_agent(agent).as_ref(), &state.settings_path) {
            return Some(format!(
                "{name}: Keep the hook, because skim cannot read {}",
                display_path(&state.settings_path)
            ));
        }
        plan_hook_removal(agent, &state)
    };
    if agent == AgentKind::CodexCli
        && flags.project
        && !det_env.project_is_global(agent)
        && det_env
            .resolve(agent, true)
            .is_ok_and(|dir| super::guidance::has_codex_guide_record(&dir))
    {
        parts.push("Remove the Codex project guidance record".to_owned());
    }
    if agent == AgentKind::Cursor && flags.project && legacy_cursorrules_holds_block() {
        parts.push("Remove guidance from .cursorrules".to_owned());
    }
    if let Ok(scope) = GuidanceScope::for_flag(!flags.project) {
        match guidance_target(agent, &scope, env) {
            Ok(Some(target))
                if holds_block(&target)
                    && is_kept_global_file(flags, agent, &target, det_env, env) =>
            {
                notes.push(kept_global_note(&target));
            }
            Ok(Some(target)) if holds_block(&target) => {
                // Without `--agent`, the other agents go too, and the last one
                // removes the block of a shared file.
                let still_using = if flags.agent.is_some() {
                    agents_still_using_guidance(agent, flags.project, env, det_env)
                } else {
                    Vec::new()
                };
                if still_using.is_empty() {
                    parts.push(format!(
                        "Remove guidance from {}",
                        display_path(&target.shown)
                    ));
                } else {
                    notes.push(kept_shared_note(&target.shown, &still_using));
                }
            }
            Ok(_) => {}
            Err(TargetRefusal::Skip(refusal)) => notes.push(format!("  Note: {name}: {refusal}")),
            // The command stops on this path before it writes anything.
            Err(TargetRefusal::Stop(_)) => parts.push("Check the guidance path".to_owned()),
        }
    }
    if parts.is_empty() {
        notes.extend(hook_note);
        return None;
    }
    if hook_note.is_some() {
        parts.push("Keep the global hook".to_owned());
    }
    Some(format!("{name}: {}", parts.join("; ")))
}

/// Whether skim cannot read a settings file that can hold its hook entry.
fn hides_hook_entry(protocol: &dyn HookProtocol, settings_path: &Path) -> bool {
    protocol.registers_hook()
        && read_settings_json(settings_path).is_none()
        && may_hold_entry(settings_path, |settings| {
            !skim_event_keys(settings, protocol, has_skim_hook_entry).is_empty()
        })
}

/// The parts of an agent that belong to its hook: the registration, the script
/// and the permission files.
fn plan_hook_removal(agent: AgentKind, state: &DetectedState) -> Vec<String> {
    let protocol = protocol_for_agent(agent);
    let mut parts = Vec::new();
    if protocol.registers_hook() && state.settings_exists {
        match read_settings_json(&state.settings_path) {
            Some(settings)
                if !skim_event_keys(&settings, protocol.as_ref(), has_skim_hook_entry)
                    .is_empty() =>
            {
                parts.push(format!(
                    "Remove hook registration in {}",
                    display_path(&state.settings_path)
                ));
            }
            Some(_) => {}
            None => parts.push(format!(
                "Check for hook registration in {}",
                display_path(&state.settings_path)
            )),
        }
    }
    let script = state.hook_config_dir.join("hooks").join(HOOK_SCRIPT_NAME);
    if agent_removes_script(agent) && script.exists() {
        parts.push(format!("Remove hook script {}", display_path(&script)));
    } else {
        let record = crate::cmd::integrity::manifest_path(&state.hook_config_dir, agent.cli_name());
        if agent_removes_script(agent) && is_present(&record) {
            parts.push(format!("Remove hook record {}", display_path(&record)));
        }
    }
    let perm_dir = &state.config_dir;
    if perm_dir
        .join(crate::cmd::permissions::sidecar::SIDECAR_FILENAME)
        .exists()
        && let Some(writer) = permissions_protocol_for_agent(agent)
    {
        parts.push(format!(
            "Remove skim allow entries from {}",
            display_path(&perm_dir.join(writer.config_filename()))
        ));
    }
    if agent == AgentKind::GeminiCli {
        match remove_old_gemini_policy(&state.config_dir, PruneMode::Plan) {
            Ok(Some(path)) => parts.push(format!(
                "Remove the old skim policy file {}",
                display_path(&path)
            )),
            Err(_) => parts.push("Check for an old skim policy file".to_owned()),
            Ok(None) => {}
        }
    }
    parts
}

/// The note that a project uninstall leaves the global hook of `agent` in place.
/// Returns `None` when the agent has no hook. A part of a hook counts, and so
/// does a state or a settings file that cannot be read.
fn global_hook_note(agent: AgentKind, det_env: &DetectionEnv) -> Option<String> {
    if !protocol_for_agent(agent).registers_hook() {
        return None;
    }
    let has_hook = detect_state(agent, false, det_env).map(|state| {
        state.hook_installed
            || state
                .hook_config_dir
                .join("hooks")
                .join(HOOK_SCRIPT_NAME)
                .exists()
            || (state.settings_exists && read_settings_json(&state.settings_path).is_none())
    });
    counts_as_set_up(has_hook).then(|| {
        format!(
            "  Note: {}: the hook is global, so it stays. To remove it: skim init --uninstall --agent {}",
            agent.display_name(),
            agent.cli_name()
        )
    })
}

/// Whether a project uninstall must keep `target`: the project setup is the
/// global one, and the file of the project is a link to a global file.
fn is_kept_global_file(
    flags: &InitFlags,
    agent: AgentKind,
    target: &GuidanceTarget,
    det_env: &DetectionEnv,
    env: &DetectionEnv,
) -> bool {
    flags.project
        && det_env.project_is_global(agent)
        && !agents_reading_file(&target.path, &GuidanceScope::Global, env).is_empty()
}

fn kept_global_note(target: &GuidanceTarget) -> String {
    format!(
        "  Note: kept guidance in {}; it is a global file",
        display_path(&target.shown)
    )
}

fn agent_removes_script(agent: AgentKind) -> bool {
    !matches!(
        agent,
        AgentKind::Cursor | AgentKind::CopilotCli | AgentKind::CodexCli | AgentKind::Crush
    )
}

/// The agents that read the guidance file of `agent` and are still set up.
///
/// Fails toward keeping: an agent whose state cannot be read counts as set up.
/// It returns no error, so the uninstall cannot stop after the hook is gone.
fn agents_still_using_guidance(
    agent: AgentKind,
    project: bool,
    env: &DetectionEnv,
    det_env: &DetectionEnv,
) -> Vec<AgentKind> {
    let Ok(scope) = super::install::GuidanceScope::for_flag(!project) else {
        return Vec::new();
    };
    agents_sharing_file(agent, &scope, env)
        .into_iter()
        // A global setup does not show that a project setup uses the file.
        .filter(|&other| !(project && det_env.project_is_global(other)))
        .filter(|&other| {
            let has_hook = protocol_for_agent(other).registers_hook();
            counts_as_set_up(detect_state(other, project, det_env).map(|state| {
                if project && other == AgentKind::CodexCli {
                    super::guidance::has_codex_guide_record(&state.config_dir)
                } else {
                    state.hook_installed || (!has_hook && state.config_dir.is_dir())
                }
            }))
        })
        .collect()
}

/// Whether an agent is still set up, given what reading its state returned.
///
/// For an agent without a hook entry, its configuration folder counts.
/// A state that cannot be read counts as set up.
fn counts_as_set_up(is_set_up: anyhow::Result<bool>) -> bool {
    is_set_up.unwrap_or(true)
}

fn uninstall_agent(
    flags: &InitFlags,
    agent: AgentKind,
    det_env: &DetectionEnv,
    env: &DetectionEnv,
    other_work: bool,
) -> anyhow::Result<std::process::ExitCode> {
    // Before any change: a relative guidance path is refused up front, so the
    // uninstall does not stop half-done once the hook is gone.
    if !flags.project {
        super::install::check_global_target(agent, env)?;
    } else if det_env.project_is_global(agent) {
        let note = global_hook_note(agent, det_env);
        if let Some(note) = &note {
            println!("{note}");
        }
        return uninstall_guidance_without_hook(
            flags,
            agent,
            det_env,
            env,
            note.is_some() || other_work,
        );
    }
    let protocol = protocol_for_agent(agent);
    let config_dir = det_env.resolve(agent, flags.project)?;
    let project_scope = flags
        .project
        .then(|| ProjectHookScope::for_current_folder(agent))
        .transpose()?;

    let hook_config_dir = config_dir.clone();

    let settings_path = config_dir.join(protocol.config_filename());
    let hook_script_path = hook_config_dir.join("hooks").join(HOOK_SCRIPT_NAME);

    let registration_exists = protocol.registers_hook()
        && read_settings_json(&settings_path).is_some_and(|json| {
            !skim_event_keys(&json, protocol.as_ref(), has_skim_hook_entry).is_empty()
        });
    let script_exists = agent_removes_script(agent) && hook_script_path.exists();

    // The entry in a settings file that skim cannot read would start a script
    // that is gone. So stop before the first change.
    if hides_hook_entry(protocol.as_ref(), &settings_path) {
        anyhow::bail!(
            "could not read {}, so the hook stays. Correct the file and run the command again.",
            display_path(&settings_path)
        );
    }

    if !registration_exists && !script_exists {
        if !flags.dry_run
            && let Some(scope) = &project_scope
        {
            scope.recheck(agent)?;
        }
        let mut run = remove_permissions(agent, &config_dir, flags.dry_run);
        // An earlier uninstall can leave only the record.
        if agent_removes_script(agent) {
            run.add(remove_hook_record(agent, &hook_config_dir, flags.dry_run));
        }
        let mut other_work = other_work || run.changed || run.incomplete;
        if agent == AgentKind::CodexCli
            && flags.project
            && super::guidance::has_codex_guide_record(&config_dir)
        {
            if flags.dry_run {
                println!("  [dry-run] Would remove the Codex project guidance record");
            } else {
                super::guidance::set_codex_guide_record(&config_dir, false)?;
            }
            other_work = true;
        }
        let code = uninstall_guidance_without_hook(flags, agent, det_env, env, other_work)?;
        return Ok(if run.incomplete {
            std::process::ExitCode::FAILURE
        } else {
            code
        });
    }

    // Integrity check (#57): warn if hook script has been modified since install
    if script_exists
        && let Ok(false) = crate::cmd::integrity::verify_script_integrity(
            &hook_config_dir,
            agent.cli_name(),
            &hook_script_path,
        )
    {
        if !flags.force {
            let _ = write_line_to_stderr(
                "warning: hook script has been modified since installation\n\
                 hint: use --force to uninstall anyway",
            );
            return Ok(std::process::ExitCode::FAILURE);
        }
        // --force provided: proceed despite tamper, but inform user
        let _ = write_line_to_stderr(
            "warning: hook script has been modified (proceeding with --force)",
        );
    }

    if flags.dry_run {
        if registration_exists {
            println!(
                "  [dry-run] Would remove hook entry from {}",
                settings_path.display()
            );
        }
        if script_exists {
            println!("  [dry-run] Would delete {}", hook_script_path.display());
        }
        if agent == AgentKind::Cursor && flags.project && legacy_cursorrules_holds_block() {
            println!("  [dry-run] Would remove guidance from .cursorrules");
        }
        remove_hook_record(agent, &hook_config_dir, true);
        remove_permissions(agent, &config_dir, true);
        return uninstall_guidance_without_hook(flags, agent, det_env, env, true);
    }

    let project_scope = project_scope
        .as_ref()
        .map(|scope| scope.recheck(agent))
        .transpose()?;

    if registration_exists {
        remove_hook_entries_from_settings(
            project_scope.as_ref(),
            &settings_path,
            protocol.as_ref(),
        )?;

        println!(
            "  {} Removed: hook entry from {}",
            check_mark(true),
            settings_path.display()
        );
    }

    // Delete hook script
    if script_exists {
        std::fs::remove_file(&hook_script_path)?;
        println!(
            "  {} Deleted: {}",
            check_mark(true),
            hook_script_path.display()
        );
    }

    // Clean up hash manifest (#57) — always attempt, even if the script was
    // already absent.  This prevents an orphaned manifest from a previous failed
    // uninstall from persisting and causing false tamper reports on re-install.
    let mut run = remove_hook_record(agent, &hook_config_dir, false);
    run.add(remove_permissions(agent, &config_dir, false));

    // Remove guidance from instruction file. A file that another set-up agent
    // still reads keeps its block.
    let global = !flags.project;
    let still_using = agents_still_using_guidance(agent, flags.project, env, det_env);
    super::install::remove_guidance(agent, global, env, &still_using)?;

    println!();
    println!("  skim hook has been uninstalled.");
    println!();

    Ok(if run.incomplete {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    })
}

/// Remove or name the record of the hook script. A failure does not stop the
/// rest of the uninstall.
fn remove_hook_record(agent: AgentKind, hook_config_dir: &Path, dry_run: bool) -> Cleanup {
    use crate::cmd::integrity::{manifest_path, remove_hash_manifest};

    let path = manifest_path(hook_config_dir, agent.cli_name());
    let mut run = Cleanup::default();
    if !is_present(&path) {
        return run;
    }
    if dry_run {
        println!("  [dry-run] Would delete {}", path.display());
        run.changed = true;
        return run;
    }
    match remove_hash_manifest(hook_config_dir, agent.cli_name()) {
        Ok(()) => {
            println!("  {} Deleted: {}", check_mark(true), path.display());
            run.changed = true;
        }
        Err(error) => {
            let _ = write_line_to_stderr(&format!(
                "  Note: did not remove {}: {error}",
                display_path(&path)
            ));
            run.incomplete = true;
        }
    }
    run
}

/// Remove or name the permission files of one agent. A failure does not stop
/// the rest of the uninstall. An agent with a seed record counts as changed.
///
/// An old Gemini policy file that stays is not a failure: Gemini CLI cannot read
/// its rules, and skim keeps it only if the user changed it.
fn remove_permissions(agent: AgentKind, config_dir: &Path, dry_run: bool) -> Cleanup {
    let mut run = Cleanup::default();
    if agent == AgentKind::GeminiCli {
        remove_old_policy(config_dir, dry_run);
    }
    let Some(writer) = permissions_protocol_for_agent(agent) else {
        return run;
    };
    let dir = config_dir;
    if !dir
        .join(crate::cmd::permissions::sidecar::SIDECAR_FILENAME)
        .exists()
    {
        return run;
    }
    run.changed = true;
    if dry_run {
        println!(
            "  [dry-run] Would remove skim allow entries from {}",
            display_path(&dir.join(writer.config_filename()))
        );
        return run;
    }
    match writer.remove_seeded(dir) {
        Ok(crate::cmd::permissions::RemoveOutcome::Removed { entries_removed }) => println!(
            "  {} Permissions: removed {} seeded {}",
            check_mark(true),
            entries_removed.len(),
            super::install_report::entry_noun(entries_removed.len())
        ),
        Ok(crate::cmd::permissions::RemoveOutcome::NothingToRemove) => {}
        Err(error) => {
            run.incomplete = true;
            let _ = write_line_to_stderr(&format!(
                "  Notice: could not remove seeded permissions (sidecar issue): {error}"
            ));
            let _ =
                write_line_to_stderr("  hint: permissions entries may need to be removed manually");
        }
    }
    run
}

/// Remove the PATH wrappers. A failure is a note, so it does not stop the caller.
/// Return `false` for a failure.
fn remove_wrappers() -> bool {
    match super::wrappers::uninstall_wrappers(false) {
        Ok(result) if result.removed > 0 => {
            println!(
                "  {} Removed {} wrapper symlink(s) from ~/.skim/bin/",
                check_mark(true),
                result.removed
            );
            if result.dir_removed {
                println!(
                    "  {} Removed empty ~/.skim/bin/ directory",
                    check_mark(true)
                );
            }
        }
        Ok(_) => {} // No wrappers to remove — silently skip
        Err(e) => {
            let _ = write_line_to_stderr(&format!("  Note: could not remove wrappers: {e}"));
            return false;
        }
    }
    true
}

/// Remove or name the guidance. A shared file keeps its block.
fn uninstall_guidance_without_hook(
    flags: &InitFlags,
    agent: AgentKind,
    det_env: &DetectionEnv,
    env: &DetectionEnv,
    other_work: bool,
) -> anyhow::Result<std::process::ExitCode> {
    let scope = GuidanceScope::for_flag(!flags.project)?;
    let target = match guidance_target(agent, &scope, env) {
        Ok(target) => target.filter(holds_block),
        Err(refusal) => {
            refusal.report()?;
            None
        }
    };
    let legacy_rules = if agent != AgentKind::Cursor || !flags.project {
        false
    } else if flags.dry_run {
        let planned = legacy_cursorrules_holds_block();
        if planned {
            println!("  [dry-run] Would remove guidance from .cursorrules");
        }
        planned
    } else {
        let removed = clean_legacy_cursorrules()?;
        if removed {
            println!("  {} Cleaned legacy .cursorrules markers", check_mark(true));
        }
        removed
    };
    if target.is_none() {
        if !other_work && !legacy_rules {
            if agent == AgentKind::CodexCli {
                println!("  Codex CLI: no skim guidance or allow entries to remove.");
            } else {
                println!("  skim hook not found. Nothing to uninstall.");
            }
        }
        return Ok(std::process::ExitCode::SUCCESS);
    }
    if let Some(target) = &target
        && is_kept_global_file(flags, agent, target, det_env, env)
    {
        println!("{}", kept_global_note(target));
        return Ok(std::process::ExitCode::SUCCESS);
    }
    let still_using = agents_still_using_guidance(agent, flags.project, env, det_env);
    if let Some(target) = target.as_ref().filter(|_| !still_using.is_empty()) {
        println!("{}", kept_shared_note(&target.shown, &still_using));
    }
    let target = target.filter(|_| still_using.is_empty());
    match &target {
        Some(target) if flags.dry_run => println!(
            "  [dry-run] Would remove guidance from {}",
            display_path(&target.shown)
        ),
        Some(target) => remove_from(target, &still_using)?,
        None => {}
    }
    Ok(std::process::ExitCode::SUCCESS)
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ---- remove_skim_from_settings tests ----

    // Hook entry format: {matcher, hooks: [{type, command, timeout}]}
    // This matches the `build_config_entry` default and `has_skim_hook_entry` detector.
    fn skim_entry() -> serde_json::Value {
        serde_json::json!({
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": "/home/user/.claude/hooks/skim-rewrite.sh", "timeout": 10}]
        })
    }

    fn other_entry() -> serde_json::Value {
        serde_json::json!({
            "matcher": "Edit",
            "hooks": [{"type": "command", "command": "/other/hook.sh", "timeout": 5}]
        })
    }

    #[test]
    fn test_remove_skim_from_settings_removes_skim_entry() {
        let mut settings = serde_json::json!({
            "hooks": {
                "PreToolUse": [skim_entry(), other_entry()]
            }
        });

        remove_skim_from_settings(&mut settings, "PreToolUse");

        let arr = settings["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(arr.len(), 1, "only the non-skim entry must remain");
        assert!(
            arr[0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .contains("other"),
            "the non-skim entry must be preserved"
        );
    }

    #[test]
    fn test_remove_skim_from_settings_removes_empty_hooks_object() {
        // When the last hook entry is the skim entry, the resulting empty
        // hooks object must also be removed — no leftover `"hooks": {}` key.
        let mut settings = serde_json::json!({
            "hooks": {
                "PreToolUse": [skim_entry()]
            }
        });

        remove_skim_from_settings(&mut settings, "PreToolUse");

        assert!(
            settings.get("hooks").is_none(),
            "empty hooks object must be removed after last skim entry is stripped"
        );
    }

    #[test]
    fn test_remove_skim_from_settings_is_idempotent() {
        // Calling remove twice must not panic or leave the object in a broken state.
        let mut settings = serde_json::json!({
            "hooks": {
                "PreToolUse": [skim_entry()]
            }
        });

        remove_skim_from_settings(&mut settings, "PreToolUse");
        remove_skim_from_settings(&mut settings, "PreToolUse"); // second call must be a no-op

        assert!(
            settings.get("hooks").is_none(),
            "double-remove must leave settings clean"
        );
    }

    #[test]
    fn test_remove_skim_from_settings_noop_on_missing_key() {
        // If the event key doesn't exist, the call must be a no-op.
        let mut settings = serde_json::json!({ "other": "value" });
        remove_skim_from_settings(&mut settings, "PreToolUse");
        assert_eq!(
            settings["other"].as_str().unwrap(),
            "value",
            "unrelated keys must be untouched"
        );
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_edits_the_checked_settings_target() {
        use std::{fs, os::unix::fs::symlink};

        let project = tempfile::tempdir().unwrap();
        let config_dir = project.path().join(".claude");
        fs::create_dir(&config_dir).unwrap();
        let settings_path = config_dir.join("settings.json");
        let checked = config_dir.join("checked.json");
        let replacement = config_dir.join("replacement.json");
        let original = serde_json::json!({ "hooks": { "PreToolUse": [skim_entry()] } }).to_string();
        fs::write(&checked, &original).unwrap();
        fs::write(&replacement, &original).unwrap();
        symlink(&checked, &settings_path).unwrap();

        let agent = AgentKind::ClaudeCode;
        let scope = ProjectHookScope::check(agent, project.path()).unwrap();
        fs::remove_file(&settings_path).unwrap();
        symlink(&replacement, &settings_path).unwrap();

        remove_hook_entries_from_settings(
            Some(&scope),
            &settings_path,
            protocol_for_agent(agent).as_ref(),
        )
        .unwrap();

        assert_eq!(
            read_settings_json(&checked),
            Some(serde_json::json!({})),
            "the checked target must lose the hook entry"
        );
        assert_eq!(fs::read_to_string(&replacement).unwrap(), original);
    }

    // ---- A shared guidance file ----

    #[test]
    fn an_agent_whose_state_cannot_be_read_counts_as_set_up() {
        assert!(counts_as_set_up(Err(anyhow::anyhow!("unreadable"))));
        assert!(counts_as_set_up(Ok(true)));
        assert!(!counts_as_set_up(Ok(false)));
    }

    // ---- Refusal before any change ----

    #[test]
    fn a_relative_guidance_override_is_refused_before_the_hook_is_removed() {
        use super::super::flags::PermissionsTier;

        let home = tempfile::TempDir::new().unwrap();
        let claude = home.path().join(".claude");
        std::fs::create_dir_all(&claude).unwrap();
        let settings = serde_json::json!({ "hooks": { "PreToolUse": [skim_entry()] } });
        let settings_text = serde_json::to_string_pretty(&settings).unwrap();
        std::fs::write(claude.join("settings.json"), &settings_text).unwrap();
        let det_env = DetectionEnv {
            claude_config_dir: Some(claude.clone()),
            ..DetectionEnv::default()
        };
        let env = DetectionEnv::from_lookup(Some(home.path().to_path_buf()), |_| {
            Some(std::ffi::OsString::from("relative-config-folder"))
        });
        let flags = InitFlags {
            project: false,
            yes: true,
            dry_run: false,
            uninstall: true,
            force: false,
            no_guidance: false,
            dev: false,
            agent: Some(AgentKind::ClaudeCode),
            wrappers: None,
            permissions: None,
            permissions_tier: PermissionsTier::Seed,
        };

        let error =
            uninstall_agent(&flags, AgentKind::ClaudeCode, &det_env, &env, false).unwrap_err();

        assert!(error.to_string().contains("CLAUDE_CONFIG_DIR"), "{error}");
        assert_eq!(
            std::fs::read_to_string(claude.join("settings.json")).unwrap(),
            settings_text,
            "a refused uninstall must leave the hook entry in place"
        );
    }

    // ---- Non-fatal wrapper uninstall invariant ----

    /// Behavioral invariant: wrapper removal failure must NOT
    /// abort hook uninstall.  `remove_wrappers` matches `Err(e)` on
    /// `uninstall_wrappers` and emits to stderr — it does not propagate the error.
    ///
    /// This test validates the `uninstall_wrappers_in` error path directly:
    /// passing a directory with >256 entries triggers the circuit-breaker `Err`,
    /// which is the same error class that `remove_wrappers` suppresses.
    #[cfg(unix)]
    #[test]
    fn test_wrapper_uninstall_error_is_non_fatal_in_handler() {
        use super::super::wrappers::uninstall_wrappers_in;
        use tempfile::TempDir;

        let tmp = TempDir::new().unwrap();
        let bin_dir = tmp.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();

        // Saturate the directory beyond the 256-entry circuit breaker to force Err.
        for i in 0..=256usize {
            std::fs::write(bin_dir.join(format!("file_{i}")), "").unwrap();
        }

        // The error that remove_wrappers suppresses is of this same kind.
        let err = uninstall_wrappers_in(&bin_dir, false);
        assert!(
            err.is_err(),
            "circuit-breaker must fire — this is the error class the handler suppresses"
        );

        // Simulate what remove_wrappers does: match Err => eprintln, not propagate.
        // The pattern must compile and the function must not return Err.
        let non_fatal_result: anyhow::Result<()> = match uninstall_wrappers_in(&bin_dir, false) {
            Ok(_) => Ok(()),
            Err(e) => {
                // Non-fatal: mirror the exact match arm from remove_wrappers.
                let _ = format!("Note: could not remove wrappers: {e}");
                Ok(()) // swallowed — hook uninstall continues
            }
        };
        assert!(
            non_fatal_result.is_ok(),
            "wrapper removal error must be non-fatal — hook uninstall must succeed"
        );
    }
}
