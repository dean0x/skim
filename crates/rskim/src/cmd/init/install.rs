//! Install flow for `skim init`.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use super::flags::{
    DetectionEnv, InitFlags, PermissionsTier, detect_installed_agents, resolve_single_agent,
};
use super::helpers::{
    HOOK_SCRIPT_NAME, SETTINGS_BACKUP, atomic_write_settings, backup_config_file, check_mark,
    config_backup_name, confirm_grant, confirm_proceed, display_entries, load_or_create_settings,
    resolve_real_settings_path,
};
use super::hook_scope::{
    CURSOR_LEGACY_SETTINGS, ProjectHookScope, SettingsFile, settings_write_path,
};
use super::old_entries::{clean_retired_hooks, remove_old_crush_hooks, remove_old_policy};
use super::state::{
    DetectedState, ForeignPostHook, detect_state, has_skim_hook_entry, read_settings_json,
};
use super::targets::{agent_names, install_targets};
use crate::cmd::hooks::copilot::SKIM_JSON_NAME;
use crate::cmd::hooks::{generate_hook_script, protocol_for_agent};
use crate::cmd::session::{AgentKind, InstructionEnv};
use crate::cmd::{display_path, sanitize_for_display};

// ============================================================================
// The write-decision predicate
// ============================================================================

impl DetectedState {
    /// Whether the installed hook is the artefact THIS INVOCATION would write.
    ///
    /// The single predicate every WRITE DECISION consults, and the reason there
    /// is one: three sites in this file ask the same question from three angles —
    /// [`print_install_summary`] ("will we write?"), the fast path in
    /// `run_install_single` ("can we skip?") and [`create_hook_script`]'s
    /// idempotence check ("do we write?"). They must agree, or the installer
    /// either announces a no-op it then performs or reinstalls on every run. Spelt
    /// as a conjunction at each site, they agreed only by inspection.
    ///
    /// # Why it lives here and not on `DetectedState` in `state.rs`
    ///
    /// Its visibility IS the asymmetry it has to protect. `init::hook_facts` —
    /// `skim doctor`'s path — must keep calling the NARROWER
    /// [`DetectedState::hook_is_current`] alone, because doctor has no `--dev` to
    /// read and so has no request to match: conjoining the mode term there would
    /// evaluate it against `dev_requested = false`, report every dev-pinned hook
    /// as stale and exit 1 on precisely the installs the waiver exists to keep
    /// green (ADR-019; `state.rs` pins the two predicates' independence directly).
    /// Defined in this module, this method is not reachable from `init/mod.rs` at
    /// all, so that is a compiler property rather than a comment repeated three
    /// times — and `hook_is_current` stays the name of the narrower,
    /// provenance-only question a reader can still ask.
    fn matches_request(&self, dev_requested: bool) -> bool {
        self.hook_is_current() && self.mode_matches(dev_requested)
    }
}

/// Verify that the target agent appears to be installed on this system.
///
/// Checks for the expected config directory. If the agent's config dir
/// doesn't exist, returns an error with a helpful message rather than
/// silently creating an orphan config.
fn verify_agent_installed(
    state: &DetectedState,
    agent: AgentKind,
    flags: &InitFlags,
) -> anyhow::Result<()> {
    // Claude Code: always proceed (we create ~/.claude/ if needed)
    if agent == AgentKind::ClaudeCode {
        return Ok(());
    }

    // For --project mode, we always create the dir, so skip the check
    if flags.project {
        return Ok(());
    }

    // Check if the config dir exists (or a parent indicator)
    if !state.config_dir.exists() {
        let hint = match agent {
            AgentKind::Cursor => "Install Cursor from https://cursor.com",
            AgentKind::GeminiCli => "Install Gemini CLI: npm install -g @google/gemini-cli",
            AgentKind::CopilotCli => {
                "Install GitHub Copilot CLI: gh extension install github/gh-copilot"
            }
            AgentKind::CodexCli => "Install Codex CLI: npm install -g @openai/codex",
            AgentKind::Crush => "Install Crush from https://crushcode.ai",
            AgentKind::ClaudeCode => unreachable!("handled above"),
        };
        anyhow::bail!(
            "{} does not appear to be installed (config dir not found: {})\nhint: {}",
            agent.display_name(),
            state.config_dir.display(),
            hint
        );
    }

    Ok(())
}

/// Return `true` when the guidance section in the agent's instruction file is
/// already at the current skim version (or when guidance is disabled).
///
/// Returns `true` (treat as current) when:
/// - `--no-guidance` is set, or
/// - The agent has no instruction file (guidance feature not applicable), or
/// - The block in the file is current: [`block_is_current`] says it is byte-equal
///   to what this binary writes for `skim_version`.
///
/// Returns `false` when the path policy refuses the file, so the install goes on
/// to the writer, which prints the note that names the file. It also returns
/// `false` for a block that is stale, changed or broken, and for a file that
/// cannot be read, so the full install runs and the writer decides.
fn is_guidance_current(
    agent: AgentKind,
    flags: &InitFlags,
    skim_version: &str,
    env: &InstructionEnv,
) -> bool {
    if flags.no_guidance {
        return true;
    }
    let Ok(scope) = GuidanceScope::for_flag(!flags.project) else {
        return false;
    };
    match guidance_target(agent, &scope, env) {
        // No instruction file path = guidance not applicable for this agent
        Ok(None) => true,
        Ok(Some(target)) => block_is_current(&target, skim_version),
        Err(_) => false,
    }
}

fn print_install_header(agent_name: &str) {
    println!();
    println!("  skim init -- {} integration setup", agent_name);
    println!();
}

fn print_collision_warning(hooks: &[String]) {
    println!("  WARNING: Other hooks detected for the same tool matcher:");
    for hook_cmd in hooks {
        println!("    - {}", sanitize_for_display(hook_cmd));
    }
    println!("  Both hooks will fire on Bash commands. This is usually harmless");
    println!("  but may cause unexpected behavior if the other hook also modifies commands.");
    println!();
}

fn print_already_up_to_date() {
    println!("  Already up to date. Nothing to do.");
    println!();
}

fn print_dual_scope_warning(warning: &str) {
    println!("  WARNING: {warning}");
    println!();
}

/// Print what the install is about to do.
///
/// Reads the same [`DetectedState::matches_request`] the write path decides on,
/// so the summary cannot claim a no-op that `create_hook_script` then performs
/// (or the reverse).
fn print_install_summary(state: &DetectedState, agent: AgentKind, dev_requested: bool) {
    println!("  Summary:");
    let script_stale = !state.hook_installed || !state.matches_request(dev_requested);
    if script_stale || !state.missing_hook_events.is_empty() {
        if script_stale {
            let hook_script_path = state.hook_config_dir.join("hooks").join(HOOK_SCRIPT_NAME);
            println!("    * Create hook script: {}", hook_script_path.display());
        }
        let protocol = protocol_for_agent(agent);
        if protocol.uses_dedicated_hook_file() {
            // Copilot CLI: registration via hooks/skim.json, not settings.json.
            let skim_json = state.hook_config_dir.join("hooks").join(SKIM_JSON_NAME);
            println!(
                "    * Register hook: {} ({} entry)",
                skim_json.display(),
                protocol.hook_event_key(),
            );
        } else {
            // Settings-based agents: patch settings.json with the correct event key.
            println!(
                "    * Patch settings: {} (add {} hook)",
                state.settings_path.display(),
                protocol.hook_event_keys().join(", "),
            );
        }
    }
    println!();
}

fn print_completion_message(agent: AgentKind) {
    let name = agent.display_name();
    println!();
    if protocol_for_agent(agent).changes_commands() {
        println!("  Done! skim is now active in {name}.");
    } else {
        println!("  Done! skim is set up for {name}.");
        println!("  skim does not change commands in {name} yet.");
    }
    println!();
}

// ============================================================================
// Permissions install helpers
// ============================================================================

/// Returns `true` when the "already up to date" fast path must be bypassed
/// because permissions work may be needed.
///
/// Rule:
/// - `Some(false)` → never block (explicit opt-out).
/// - `Some(true)` → always block when a writer exists (explicit request).
/// - `None` → block only when the sidecar exists but entries are stale (auto-update).
fn permissions_blocks_fast_path(
    flags: &InitFlags,
    agent: AgentKind,
    perm_dir: &std::path::Path,
) -> bool {
    match flags.permissions {
        Some(false) => false,
        Some(true) => crate::cmd::permissions::permissions_protocol_for_agent(agent).is_some(),
        None => {
            let Some(protocol) = crate::cmd::permissions::permissions_protocol_for_agent(agent)
            else {
                return false;
            };
            // Stale = sidecar exists AND entries are not all present in agent config.
            let sidecar_path = perm_dir.join("skim-permissions.json");
            if !sidecar_path.exists() {
                return false; // Never seeded → don't auto-seed on upgrade.
            }
            let entries = crate::cmd::permissions::seeded_entries(protocol.as_ref());
            !protocol.is_current(perm_dir, &entries)
        }
    }
}

/// Remove the entries that skim no longer seeds from the agent config, and
/// print one line when there are any. Returns them.
///
/// This step needs no consent and no terminal, and it runs for every
/// permissions flag, the explicit opt-out included: it removes only entries
/// that a seed-tier sidecar records, so it can only make the allow list
/// smaller. It runs before the fast path and the consent prompt, so neither
/// can skip it. On `--dry-run` it writes nothing and prints the planned
/// removal instead.
///
/// A failure does not stop `skim init`: it prints one line on stderr that
/// names the agent and the file, and the install continues with nothing
/// removed. A dry-run prints the same line when the plan fails.
fn prune_retired_permissions(
    agent: AgentKind,
    perm_dir: &std::path::Path,
    dry_run: bool,
    project_scope: Option<&ProjectHookScope>,
) -> Vec<String> {
    use crate::cmd::permissions::PruneMode;

    if agent == AgentKind::GeminiCli {
        remove_old_policy(perm_dir, dry_run);
        return Vec::new();
    }
    let Some(protocol) = crate::cmd::permissions::permissions_protocol_for_agent(agent) else {
        return Vec::new();
    };
    let current = crate::cmd::permissions::seeded_entries(protocol.as_ref());
    let mode = if dry_run {
        PruneMode::Plan
    } else {
        PruneMode::Apply
    };
    let result = project_scope
        .map_or(Ok(None), |scope| scope.permission_config_path(agent))
        .and_then(|path| match path {
            Some(path) => protocol.prune_retired_at(perm_dir, &current, mode, Some(path)),
            None => protocol.prune_retired(perm_dir, &current, mode),
        });
    let removed = match result {
        Ok(removed) => removed,
        Err(e) => {
            eprintln!(
                "  Note: {}: could not remove the entries that skim no longer seeds from {}, \
                 so nothing was removed: {}",
                protocol.agent_label(),
                perm_dir.join(protocol.config_filename()).display(),
                e.to_string().lines().collect::<Vec<_>>().join(" ")
            );
            return Vec::new();
        }
    };
    if removed.is_empty() {
        return removed;
    }
    if dry_run {
        println!(
            "  [dry-run] Would remove entries that skim no longer seeds: {}",
            display_entries(&removed)
        );
    } else {
        println!(
            "  {} Permissions: removed {} entr{} that skim no longer seeds: {}",
            check_mark(true),
            removed.len(),
            if removed.len() == 1 { "y" } else { "ies" },
            display_entries(&removed)
        );
    }
    removed
}

/// Resolve whether consent has been obtained to seed permissions.
///
/// Calls `confirm_grant` at most once (the single consent resolution point).
/// `removed` lists the entries that skim no longer seeds and that
/// [`prune_retired_permissions`] removed; the prompt shows them so the user
/// knows that the answer does not keep them.
///
/// Returns `Ok(true)` when the user consented.
/// Returns `Ok(false)` when consent was not obtained: non-TTY, explicit opt-out,
/// user declined, no writer exists for this agent, empty mirror proposals, or
/// Copilot seeding is impossible (not inside a git repository).
fn resolve_permissions_consent(
    flags: &InitFlags,
    agent: AgentKind,
    perm_dir: &std::path::Path,
    removed: &[String],
) -> anyhow::Result<bool> {
    // Explicit opt-out.
    if flags.permissions == Some(false) {
        return Ok(false);
    }

    // No writer for this agent (Cursor, Gemini CLI, Crush).
    let Some(protocol) = crate::cmd::permissions::permissions_protocol_for_agent(agent) else {
        return Ok(false);
    };

    // Determine whether seeding is desired.
    let requested = match flags.permissions {
        Some(true) => true,
        None => {
            // Auto: only when sidecar exists and is stale.
            let sidecar_path = perm_dir.join("skim-permissions.json");
            if !sidecar_path.exists() {
                return Ok(false);
            }
            let entries = crate::cmd::permissions::seeded_entries(protocol.as_ref());
            !protocol.is_current(perm_dir, &entries)
        }
        Some(false) => return Ok(false), // already handled above; exhaustive match
    };
    if !requested {
        return Ok(false);
    }

    // I-25: Copilot permissions seeding requires a git repository (the seed()
    // implementation calls find_git_root_from_cwd() internally). Pre-check here,
    // before any computation or prompt, so consent is never taken for an impossible
    // seed and the install completes fully even outside a git repo.
    if agent == AgentKind::CopilotCli && find_git_root_from_cwd().is_none() {
        println!(
            "  skim: Copilot permissions seeding skipped \u{2014} not inside a git repository; \
             re-run `skim init --agent copilot --permissions` from your project root."
        );
        return Ok(false);
    }

    // Blanket tier + Codex: hard error (Codex is unsandboxed; blanket is too broad).
    if agent == AgentKind::CodexCli && flags.permissions_tier == PermissionsTier::Blanket {
        anyhow::bail!(
            "Blanket permission tier is not supported for Codex CLI: Codex runs without \
             a sandbox — blanket grants are too broad.\n\
             hint: use --permissions-tier seed instead"
        );
    }

    // Compute entries and target file for the consent prompt.
    let (entries_for_prompt, config_file) = match flags.permissions_tier {
        PermissionsTier::Mirror if agent == AgentKind::ClaudeCode => {
            let proposals = crate::cmd::permissions::claude::propose_mirrors(perm_dir)?;
            if proposals.is_empty() {
                println!("  No existing allow-list entries eligible to mirror; nothing to seed.");
                return Ok(false);
            }
            // Display entries with a `[mutating tool]` annotation for user clarity.
            // The annotation is display-only: actual writes use `p.mirror` verbatim.
            let entries: Vec<String> = proposals
                .iter()
                .map(|p| {
                    if p.is_mutating {
                        format!("{} [mutating tool]", p.mirror)
                    } else {
                        p.mirror.clone()
                    }
                })
                .collect();
            (entries, perm_dir.join(protocol.config_filename()))
        }
        _ => {
            if flags.permissions_tier == PermissionsTier::Mirror {
                println!("  mirror tier is not supported for {agent}; falling back to seed tier");
            }
            let entries = crate::cmd::permissions::seeded_entries(protocol.as_ref());
            (entries, perm_dir.join(protocol.config_filename()))
        }
    };

    // Blanket tier: second confirmation before the main consent prompt.
    if flags.permissions_tier == PermissionsTier::Blanket {
        use std::io::IsTerminal;
        if !std::io::stdin().is_terminal() {
            return Ok(false);
        }
        println!();
        println!("  WARNING: Blanket permission tier grants skim broad access to all wrapped");
        println!("  tools, including mutating operations. This is a broad grant.");
        println!();
        if !confirm_proceed()? {
            return Ok(false);
        }
    }

    // Codex CLI: additional "unsandboxed" confirmation (Codex lacks a sandbox).
    if agent == AgentKind::CodexCli {
        use std::io::IsTerminal;
        if !std::io::stdin().is_terminal() {
            return Ok(false);
        }
        println!();
        println!("  WARNING: Codex CLI does not sandbox tool calls. Seeding permissions for");
        println!("  Codex may allow unintended tool access if the model is compromised.");
        println!();
        if !confirm_proceed()? {
            return Ok(false);
        }
    }

    // Non-negotiable TTY gate — confirm_grant returns false on non-TTY.
    let granted = confirm_grant(
        protocol.agent_label(),
        &config_file,
        &entries_for_prompt,
        removed,
    );
    Ok(granted)
}

/// Seed permissions into the agent config after consent has been obtained.
///
/// # Ordering invariant
///
/// Must be called AFTER `patch_settings` for all agents, and AFTER
/// `migrate_copilot_legacy` for Copilot CLI, so that new hook artifacts are
/// in place before permissions are written.
fn write_permissions(state: &DetectedState, tier: PermissionsTier) -> anyhow::Result<()> {
    let agent = agent_from_state(state)?;
    let Some(protocol) = crate::cmd::permissions::permissions_protocol_for_agent(agent) else {
        return Ok(());
    };

    // Copilot CLI: permissions-config.json lives in hook_config_dir (~/.copilot),
    // not in config_dir (~/.github). For all other agents, use config_dir.
    let perm_dir: &std::path::Path = if agent == AgentKind::CopilotCli {
        &state.hook_config_dir
    } else {
        &state.config_dir
    };

    let outcome = match tier {
        PermissionsTier::Mirror if agent == AgentKind::ClaudeCode => {
            let proposals = crate::cmd::permissions::claude::propose_mirrors(perm_dir)?;
            crate::cmd::permissions::claude::seed_mirrors(perm_dir, &proposals)?
        }
        _ => {
            let entries = crate::cmd::permissions::seeded_entries(protocol.as_ref());
            protocol.seed(perm_dir, tier, &entries)?
        }
    };

    match outcome {
        crate::cmd::permissions::SeedOutcome::Added { entries_added } => {
            println!(
                "  {} Permissions: added {} entr{} to {}",
                check_mark(true),
                entries_added.len(),
                if entries_added.len() == 1 { "y" } else { "ies" },
                protocol.config_filename()
            );
        }
        crate::cmd::permissions::SeedOutcome::AlreadyCurrent => {
            println!("  {} Permissions: already current", check_mark(true));
        }
    }

    Ok(())
}

pub(super) fn run_install(flags: &InitFlags) -> anyhow::Result<std::process::ExitCode> {
    let det_env = DetectionEnv::from_process();
    clean_retired_hooks(flags, &det_env);
    remove_old_crush_hooks(flags, &det_env);
    if let Some(agent) = resolve_single_agent(flags) {
        // Explicit --agent: single-agent mode
        run_install_single(flags, agent, &det_env)
    } else {
        // No --agent: auto-detect all installed agents
        run_install_auto_detect(flags, &det_env)
    }
}

/// Build the per-agent `InitFlags` for auto-detect mode.
///
/// Codex CLI is excluded from the permissions fan-out: it runs without a
/// sandbox, so blanket or seed permissions require explicit `--agent codex`
/// consent, not implicit fan-out. Any other agent inherits the caller's flags.
fn agent_flags_for_auto_detect(agent: AgentKind, flags: &InitFlags) -> InitFlags {
    InitFlags {
        agent: Some(agent),
        // Suppress permissions for Codex in auto-detect mode.
        // Explicit `skim init --agent codex --permissions` bypasses this path.
        permissions: if agent == AgentKind::CodexCli
            && matches!(flags.permissions, Some(true) | None)
        {
            Some(false)
        } else {
            flags.permissions
        },
        ..*flags
    }
}

/// Install skim for all detected agents when no explicit `--agent` was given.
fn run_install_auto_detect(
    flags: &InitFlags,
    det_env: &DetectionEnv,
) -> anyhow::Result<std::process::ExitCode> {
    // The guidance-only agents come before both early returns below: a user who
    // has only one of them, or only one other agent, still gets their files.
    let targets = install_targets(flags, &InstructionEnv::from_process());

    let agents = detect_installed_agents(det_env);
    if agents.is_empty() {
        if targets.handled > 0 {
            return Ok(targets.exit_code_with(std::process::ExitCode::SUCCESS));
        }
        eprintln!(
            "No supported agents found. Install one of: {}",
            agent_names(flags)
        );
        return Ok(std::process::ExitCode::FAILURE);
    }

    // Single-agent fast path: skip the loop overhead when only one agent is detected.
    // This also preserves the original error propagation behaviour (errors are returned
    // rather than caught-and-summarised), which is important for test assertions.
    if agents.len() == 1 {
        let agent_flags = agent_flags_for_auto_detect(agents[0], flags);
        let code = run_install_single(&agent_flags, agents[0], det_env)?;
        return Ok(targets.exit_code_with(code));
    }

    let mut any_failed = false;
    for &agent in &agents {
        let agent_flags = agent_flags_for_auto_detect(agent, flags);
        match run_install_single(&agent_flags, agent, det_env) {
            Ok(code) if code == std::process::ExitCode::SUCCESS => {}
            Ok(code) => {
                any_failed = true;
                eprintln!(
                    "  ✗ {}: failed (exit code: {:?})",
                    agent.display_name(),
                    code
                );
            }
            Err(e) => {
                any_failed = true;
                eprintln!("  ✗ {}: failed — {e}", agent.display_name());
            }
        }
    }

    Ok(targets.exit_code_with(if any_failed {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }))
}

/// Install skim for a single, explicit agent.
fn run_install_single(
    flags: &InitFlags,
    agent: AgentKind,
    det_env: &DetectionEnv,
) -> anyhow::Result<std::process::ExitCode> {
    let env = InstructionEnv::from_process();
    // Before any write: a relative guidance path is refused up front, so the
    // install does not stop half-done once the hook is in place.
    if !flags.no_guidance && !flags.project {
        check_global_target(agent, &env)?;
    }
    let state = detect_state(agent, flags.project, det_env)?;

    // The directory where permissions sidecar and config live.
    // Copilot CLI: hook_config_dir (~/.copilot). All others: config_dir.
    let perm_dir: &std::path::Path = if agent == AgentKind::CopilotCli {
        &state.hook_config_dir
    } else {
        &state.config_dir
    };

    verify_agent_installed(&state, agent, flags)?;
    print_install_header(agent.display_name());
    let has_permissions = crate::cmd::permissions::permissions_protocol_for_agent(agent).is_some();
    if flags.permissions == Some(true) && !has_permissions {
        println!(
            "  Note: skim writes no permissions for {}.",
            agent.display_name()
        );
    }
    if !protocol_for_agent(agent).registers_hook() {
        return install_without_hook(flags, agent, &state.skim_version, &env);
    }
    print_detected_state(&state);

    if !state.existing_hooks.is_empty() {
        print_collision_warning(&state.existing_hooks);
    }
    if !state.existing_post_hooks.found.is_empty() {
        let hooks: Vec<String> = state
            .existing_post_hooks
            .found
            .iter()
            .map(ForeignPostHook::describe)
            .collect();
        println!(
            "  WARNING: Other PostToolUse hooks can select Bash: {}",
            hooks.join(", ")
        );
        println!("  Claude Code uses one PostToolUse result per call; skim's may be dropped.");
        println!();
    }

    // Before the fast path, so that an install that is already current still
    // loses the search git hooks that skim 2.x wrote.
    remove_legacy_search_hooks(flags.dry_run);

    // Before the fast path, so that a current install still loses the entries
    // that skim no longer seeds.
    let removed =
        prune_retired_permissions(agent, perm_dir, flags.dry_run, state.project_scope.as_ref());

    let guidance_current = is_guidance_current(agent, flags, &state.skim_version, &env);
    let permissions_blocked = permissions_blocks_fast_path(flags, agent, perm_dir);

    // The install mode this invocation asks for.
    //
    // Read straight off the flag, with no memory of the installed state: the
    // ABSENCE of `--dev` is itself a request, for a strict install. That is what
    // makes a plain `skim init` revert a dev-pinned hook (`matches_request` below
    // sees Dev ≠ Strict, blocks the fast path, and `create_hook_script`
    // regenerates without the marker), and why ADR-019 needs no `--undev`.
    //
    // It fans out to every detected agent for free: `agent_flags_for_auto_detect`
    // builds each agent's flags with `..*flags`. That is required, not incidental
    // — several agents' hooks pin the SAME binary, so leaving three strict while
    // one is dev keeps `skim doctor` at exit 1 and fixes nothing.
    let dev_requested = flags.dev;

    // Gate the fast path on integrity, not just manifest presence.
    //
    // Variant decisions:
    // - Verified   → fast path ALLOWED: hash matches the stored manifest.
    // - Tampered   → fast path BLOCKED: must reach create_hook_script, which
    //                regenerates from source and prints "Repaired". Allowing the
    //                fast path here would launder the divergence and produce a
    //                non-converging repair loop (same shape as the binary-pin bug
    //                this branch already fixed once).
    // - NoManifest → fast path BLOCKED: fall through so execute_install →
    //                create_hook_script writes the manifest for the first time
    //                (Group 4 fix / #471; matches the old manifest_present = false
    //                behaviour that was intentional).
    // - Unreadable → fast path BLOCKED (fail-closed): cannot verify the script,
    //                so fall through. create_hook_script also bails on Unreadable
    //                with an actionable error, so both gates agree — no stuck state.
    //
    // Read from the detected state rather than reclassified here: `hook_is_current`
    // consults the same field to decide whether a dev declaration waives the commit
    // gate, and a gate that waives must never be computed from a different read
    // than the gate that admits.
    let integrity_verified = matches!(
        state.script_integrity,
        crate::cmd::integrity::ScriptIntegrity::Verified
    );
    if state.hook_installed
        && state.matches_request(dev_requested)
        && state.missing_hook_events.is_empty()
        && guidance_current
        && !permissions_blocked
        && !flags.force
        && integrity_verified
    {
        // Wrappers run inside the fast path so that `skim init --wrappers` on a
        // current hook install still installs wrappers without falling through to
        // a full reinstall (C-3 fix: repeat `--wrappers` no longer clobbers
        // settings.json.bak).  `flags.dry_run` is forwarded so `--dry-run
        // --wrappers` on a current install shows dry-run output rather than
        // actually creating symlinks.
        if !flags.project {
            maybe_install_wrappers(flags.wrappers, flags.dry_run)?;
        }
        if !flags.project && !flags.no_guidance && agent.instruction_file(true, &env).is_none() {
            println!("{}", no_global_file_note(agent));
        }
        print_already_up_to_date();
        return Ok(std::process::ExitCode::SUCCESS);
    }

    if let Some(ref warning) = state.dual_scope_warning {
        print_dual_scope_warning(warning);
    }

    let global = !flags.project;
    print_install_summary(&state, agent, dev_requested);

    if flags.dry_run {
        // Dry-run writes nothing, so consent is not required to DISPLAY what
        // would happen.  We deliberately do NOT call resolve_permissions_consent
        // here — that function may prompt on a real TTY and must never fire on
        // a pure-display path.  Permission entries are enumerated (with a
        // "(consent required at install)" annotation) by print_dry_run_permissions.
        print_dry_run_actions(&state, flags.no_guidance, global, &env, agent)?;
        print_dry_run_permissions(agent, flags.permissions, flags.permissions_tier, perm_dir)?;
        // Also show dry-run for wrappers if they would be installed.
        if !flags.project {
            maybe_install_wrappers(flags.wrappers, flags.dry_run)?;
        }
        return Ok(std::process::ExitCode::SUCCESS);
    }

    // Resolve consent ONCE before any install action.
    // Returns Ok(false) on non-TTY (the test harness never has a TTY).
    let grant_permissions = resolve_permissions_consent(flags, agent, perm_dir, &removed)?;

    // F2/F3: Print a loud notice when --permissions was explicitly requested
    // but refused because stdin is not a terminal.  A TTY user who types 'n'
    // gets no extra notice (they saw the prompt).  Default (None) non-TTY
    // installs stay silent.
    if flags.permissions == Some(true) && has_permissions && !grant_permissions {
        use std::io::IsTerminal;
        if !std::io::stdin().is_terminal() {
            println!(
                "  Note: --permissions was requested but not granted: non-interactive \
                 session (a human must approve at a TTY; --yes cannot grant). \
                 Re-run skim init --permissions interactively."
            );
        }
    }

    let state = DetectedState {
        project_scope: state
            .project_scope
            .as_ref()
            .map(|scope| scope.recheck(agent))
            .transpose()?,
        ..state
    };
    execute_install(
        &state,
        flags.no_guidance,
        global,
        &env,
        grant_permissions,
        flags.permissions_tier,
        dev_requested,
    )?;

    // Install shell wrappers (global scope only — wrappers are per-user, not per-project).
    if !flags.project {
        maybe_install_wrappers(flags.wrappers, flags.dry_run)?;
    }

    print_completion_message(agent);

    Ok(std::process::ExitCode::SUCCESS)
}

/// Set up an agent that gets no hook: the instructions and the PATH wrappers.
fn install_without_hook(
    flags: &InitFlags,
    agent: AgentKind,
    skim_version: &str,
    env: &InstructionEnv,
) -> anyhow::Result<std::process::ExitCode> {
    remove_legacy_search_hooks(flags.dry_run);
    let global = !flags.project;
    let is_current = is_guidance_current(agent, flags, skim_version, env);
    let is_written = !flags.no_guidance && (flags.force || !is_current);
    if is_written {
        if flags.dry_run {
            print_dry_run_guidance(agent, global, env)?;
        } else {
            inject_guidance(agent, global, env)?;
        }
    }
    if global {
        maybe_install_wrappers(flags.wrappers, flags.dry_run)?;
    }
    if !is_written {
        print_already_up_to_date();
    } else if !flags.dry_run {
        print_completion_message(agent);
    }
    Ok(std::process::ExitCode::SUCCESS)
}

/// Print the detected state summary to stdout.
pub(super) fn print_detected_state(state: &DetectedState) {
    println!("  Checking current state...");
    let compiled_commit = option_env!("SKIM_GIT_COMMIT").unwrap_or("unknown");
    println!(
        "  {} skim binary: {} (v{}, commit {})",
        check_mark(true),
        state.skim_binary.display(),
        state.skim_version,
        compiled_commit,
    );

    let config_label = if state.settings_exists {
        "exists"
    } else {
        "will be created"
    };
    println!(
        "  {} Config: {} ({})",
        check_mark(state.settings_exists),
        state.settings_path.display(),
        config_label
    );

    let hook_label = if state.hook_installed {
        match &state.hook_version {
            Some(v) if v == &state.skim_version => format!("installed (v{v})"),
            Some(v) => format!("installed (v{v} -> v{} available)", state.skim_version),
            None => "installed".to_string(),
        }
    } else {
        "not installed".to_string()
    };
    println!(
        "  {} Hook: {}",
        check_mark(state.hook_installed),
        hook_label
    );
    println!();
}

/// Resolve the `AgentKind` for a state's `agent_cli_name`.
///
/// Returns an error when the name is unrecognised — this would indicate a bug
/// in state detection, since `DetectedState` is always built from a known `AgentKind`.
fn agent_from_state(state: &DetectedState) -> anyhow::Result<AgentKind> {
    AgentKind::from_str(state.agent_cli_name).ok_or_else(|| {
        anyhow::anyhow!(
            "unrecognised agent CLI name {:?}; this is a bug in state detection",
            state.agent_cli_name
        )
    })
}

pub(super) fn execute_install(
    state: &DetectedState,
    no_guidance: bool,
    global: bool,
    env: &InstructionEnv,
    grant_permissions: bool,
    tier: PermissionsTier,
    dev_requested: bool,
) -> anyhow::Result<()> {
    // B7: Create hook script
    create_hook_script(state, dev_requested)?;

    // Legacy migration: if this is Cursor, clean skim entries from settings.json
    // before writing to the correct hooks.json. This removes stale entries that
    // may have been written in a previous skim version when Cursor was (incorrectly)
    // treated as using the Claude Code settings.json / PreToolUse format.
    if let Some(AgentKind::Cursor) = AgentKind::from_str(state.agent_cli_name) {
        migrate_cursor_legacy_settings(&state.config_dir, state.project_scope.as_ref())?;
    }

    // B8: Patch settings.json (or hooks.json for Cursor)
    patch_settings(state)?;

    // Legacy migration: if this is Copilot CLI, remove stale skim artifacts from
    // ~/.github/ AFTER new artifacts have been written to ~/.copilot/.
    // state.config_dir  = ~/.github (rules dir; legacy hook location)
    // state.hook_config_dir = ~/.copilot (new hook artifact location)
    //
    // Ordering: migrate BEFORE write_permissions for Copilot, so that
    // the new hook_config_dir is fully established before permissions are written.
    if let Some(AgentKind::CopilotCli) = AgentKind::from_str(state.agent_cli_name) {
        migrate_copilot_legacy(&state.config_dir, &state.hook_config_dir)?;
    }

    // Write permissions if consent was obtained.
    // Ordering invariant: after patch_settings for all agents; after
    // migrate_copilot_legacy for Copilot CLI (see comment above).
    if grant_permissions {
        write_permissions(state, tier)?;
    }

    // Inject guidance into agent instruction file
    if !no_guidance {
        inject_guidance(agent_from_state(state)?, global, env)?;
    }

    Ok(())
}

/// Remove the search git hooks that skim 2.x installed in the repository around
/// the current folder.
///
/// Called by `skim init` and `skim init --uninstall`. Nothing is installed and no
/// program is started. Only the old block goes; every other line of each hook
/// stays (see `cmd::search::hooks`). With `dry_run`, it names the directory and
/// writes nothing. Non-fatal: a failure is a note and does not stop the caller.
/// A hook that cannot be read or rewritten gets its own note, and the other hooks
/// are still cleaned. Outside a git repository it does nothing.
pub(super) fn remove_legacy_search_hooks(dry_run: bool) {
    let Some(project_root) = find_git_root_from_cwd() else {
        return;
    };
    if dry_run {
        if let Some(finding) = crate::cmd::search::hooks::find_search_hooks(&project_root) {
            if finding.block_found {
                println!(
                    "  [dry-run] Would remove old search git hooks from {:?}",
                    finding.dir
                );
            }
            for failure in &finding.unreadable {
                eprintln!("{}", legacy_hooks_failure_note(failure));
            }
        }
        return;
    }
    let result = crate::cmd::search::hooks::remove_search_hooks(&project_root);
    for line in legacy_hooks_lines(&result) {
        match line {
            LegacyHooksLine::Removed(line) => println!("{line}"),
            LegacyHooksLine::Failed(note) => eprintln!("{note}"),
        }
    }
}

/// What `skim init` says once the removal of the old search git hooks has run.
#[derive(Debug, PartialEq, Eq)]
enum LegacyHooksLine {
    /// A block was removed: a line for stdout.
    Removed(String),
    /// The removal failed: a note for stderr.
    Failed(String),
}

/// The lines for the outcome of `remove_search_hooks`: the removal line when a
/// block went, then one note for each hook that could not be read or rewritten.
/// Empty when no hook held a block and every hook could be read.
fn legacy_hooks_lines(
    result: &anyhow::Result<crate::cmd::search::hooks::HooksOutcome>,
) -> Vec<LegacyHooksLine> {
    match result {
        Ok(outcome) => {
            let mut lines = Vec::new();
            if outcome.changed {
                // `{:?}` quotes ESC/CR/LF that a repository-controlled path can hold.
                lines.push(LegacyHooksLine::Removed(format!(
                    "  {} Old search git hooks removed from {:?}",
                    check_mark(true),
                    outcome.dir
                )));
            }
            lines.extend(
                outcome
                    .failures
                    .iter()
                    .map(|failure| LegacyHooksLine::Failed(legacy_hooks_failure_note(failure))),
            );
            lines
        }
        Err(e) => vec![LegacyHooksLine::Failed(format!(
            "  Note: could not remove old search git hooks: {e}"
        ))],
    }
}

/// The note for one hook that skim could not read or rewrite.
fn legacy_hooks_failure_note(failure: &crate::cmd::search::hooks::HookFailure) -> String {
    format!("  Note: could not remove old search git hooks: {failure}")
}

/// What the hooks of the repository around the current folder hold: a hook that
/// still has the old search block, or a hook that cannot be read. `skim doctor`
/// reports it. Writes nothing.
pub(crate) fn old_search_hooks_finding() -> Option<crate::cmd::search::hooks::HooksFinding> {
    let project_root = find_git_root_from_cwd()?;
    crate::cmd::search::hooks::find_search_hooks(&project_root)
}

/// Install or prompt for shell wrapper installation in `~/.skim/bin/`.
///
/// - `Some(true)`: install unconditionally.
/// - `Some(false)`: skip.
/// - `None`: prompt interactively on TTY; default to false on non-TTY.
///
/// Wrapper installation is global-only; callers should not call this for
/// `--project` scope installs.
fn maybe_install_wrappers(wrappers: Option<bool>, dry_run: bool) -> anyhow::Result<()> {
    use super::helpers::confirm_proceed;
    use std::io::IsTerminal;

    let should_install = match wrappers {
        Some(v) => v,
        None => {
            if !std::io::stdin().is_terminal() {
                // Non-interactive: default to false, do not prompt.
                return Ok(());
            }
            println!();
            println!("  Shell wrappers in ~/.skim/bin/ let sub-agents bypass hooks.");
            println!("  Install PATH wrappers? (requires adding ~/.skim/bin to PATH)");
            confirm_proceed()?
        }
    };

    if !should_install {
        return Ok(());
    }

    let skim_binary = super::helpers::resolve_skim_binary()?;

    let result = super::wrappers::install_wrappers(&skim_binary, dry_run)?;

    print_wrapper_install_result(&result, dry_run);

    Ok(())
}

/// Print the post-install summary for wrapper installation.
///
/// Separated from `maybe_install_wrappers` to keep the decision/IO boundary
/// clear and to allow independent unit testing of the output logic.
fn print_wrapper_install_result(result: &super::wrappers::InstallResult, dry_run: bool) {
    if dry_run {
        println!(
            "  [dry-run] Wrappers: would create {}, update {}, skip {} (correct), \
             skip {} (non-symlink)",
            result.created, result.updated, result.skipped_correct, result.skipped_non_symlink
        );
    } else {
        println!(
            "  {} Wrappers: created {}, updated {}, skipped {} (already correct)",
            super::helpers::check_mark(true),
            result.created,
            result.updated,
            result.skipped_correct,
        );
        if result.skipped_non_symlink > 0 {
            println!(
                "  Warning: {} path(s) skipped — existing non-symlink files were not overwritten",
                result.skipped_non_symlink
            );
        }
        // Only print the PATH setup instructions when wrappers were actually
        // created or updated. When all are already correct (re-run of `init
        // --wrappers` on an up-to-date install) the blurb is noise.
        if result.created + result.updated > 0 {
            println!();
            println!("  To enable wrappers, add to ~/.zshrc or ~/.bashrc:");
            println!("    export PATH=\"$HOME/.skim/bin:$PATH\"");
            println!();
            println!("  Set SKIM_SESSION_ID in your shell profile for analytics attribution:");
            println!("    export SKIM_SESSION_ID=\"<your-session-id>\"");
        }
    }
}

/// Walk up from `cwd` looking for a directory that contains `.git`.
///
/// Returns `None` when no `.git` is found within 64 ancestors.
///
/// The bound is 64: realistic repo nesting is rarely deeper than 10–20 levels,
/// and capping at 64 reduces worst-case `stat` calls on slow/network filesystems
/// while still covering all real-world cases.
///
/// # Note
///
/// The root lookup of `skim search` performs a similar walk but falls back to
/// `cwd` when no `.git` is found and canonicalises the start path first.  This
/// function has different semantics: callers here need `None` to mean "not a
/// git repo" so they can skip the old-hook cleanup entirely.  The two lookups are
/// kept separate to preserve the distinct caller contracts.
fn find_git_root_from_cwd() -> Option<std::path::PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let mut current = cwd.as_path();
    for _ in 0..64 {
        if current.join(".git").exists() {
            return Some(current.to_path_buf());
        }
        current = current.parent()?;
    }
    None
}

// ============================================================================
// Hook script generation (B7)
// ============================================================================

/// Human-readable name for an install mode, as the install output spells it.
fn mode_label(mode: crate::cmd::hooks::HookMode) -> &'static str {
    match mode {
        crate::cmd::hooks::HookMode::Strict => "pinned",
        crate::cmd::hooks::HookMode::Dev => "dev-pinned",
    }
}

/// `Some("<old> -> <new>")` when this invocation changes the install mode.
///
/// `None` when it does not — including every invocation made without `--dev`
/// against a script that carries no marker, which is both sides `Strict`. That
/// is why adding this cannot change any output for anyone who has not opted in.
///
/// The revert direction (`dev-pinned -> pinned`) is the one with no flag behind
/// it: dev-ness is a property of the COMMAND, so omitting `--dev` asks for
/// strict and gets it, with no `--undev` to remember (ADR-014).
///
/// Both ends are rendered by [`mode_label`], so the two directions cannot end up
/// spelling the same mode differently.
fn mode_transition(installed: crate::cmd::hooks::HookMode, dev_requested: bool) -> Option<String> {
    let requested = crate::cmd::hooks::HookMode::requested(dev_requested);
    if installed == requested {
        return None;
    }
    Some(format!(
        "{} -> {}",
        mode_label(installed),
        mode_label(requested)
    ))
}

/// Write (or knowingly skip writing) the agent's hook script.
///
/// `dev_requested` is the mode this invocation asks for, and the idempotence
/// check below consults [`DetectedState::matches_request`] — the same predicate
/// the caller's fast path and the summary use — rather than re-spelling the
/// conjunction. It is a term HERE and not merely in the caller: an installed
/// script that declares a mode this command did not ask for is not the artefact
/// this command produces, so skipping the write would leave the declaration in
/// place and make dev mode sticky state (ADR-019).
fn create_hook_script(state: &DetectedState, dev_requested: bool) -> anyhow::Result<()> {
    let hooks_dir = state.hook_config_dir.join("hooks");
    let script_path = hooks_dir.join(HOOK_SCRIPT_NAME);

    // Create hooks directory if needed
    if !hooks_dir.exists() {
        std::fs::create_dir_all(&hooks_dir)?;
        #[cfg(unix)]
        {
            let perms = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(&hooks_dir, perms)?;
        }
    }

    // Check if existing script is current (idempotent).
    // Uses the already-detected hook state rather than re-reading the script.
    if script_path.exists() {
        if state.matches_request(dev_requested) {
            // Script is current — but only self-heal the manifest when integrity
            // passes. A Tampered verdict means the on-disk bytes are unknown;
            // hashing and writing them would launder the divergence, making a
            // subsequent `skim doctor` report Verified for the wrong reason.
            // Instead, fall through to the write path so the script is restored
            // from the known-good generator (applies PF-016 / ADR-004 repair).
            use crate::cmd::integrity::{ScriptIntegrity, classify_script_integrity};
            match classify_script_integrity(
                &state.hook_config_dir,
                state.agent_cli_name,
                &script_path,
            ) {
                ScriptIntegrity::Verified | ScriptIntegrity::NoManifest => {
                    // Verified: hash matches the stored manifest → re-write to
                    // refresh a stale sidecar (Group 4 fix / #471).
                    // NoManifest: no manifest yet → write it for the first time
                    // (self-heal for pre-manifest installs).
                    // In both cases we hash the CONFIRMED-GOOD on-disk bytes.
                    let hash = crate::cmd::integrity::compute_file_hash(&script_path)?;
                    crate::cmd::integrity::write_hash_manifest(
                        &state.hook_config_dir,
                        state.agent_cli_name,
                        HOOK_SCRIPT_NAME,
                        &hash,
                    )?;
                    println!(
                        "  {} Skipped: {} (already v{})",
                        check_mark(true),
                        script_path.display(),
                        state.skim_version
                    );
                    return Ok(());
                }
                ScriptIntegrity::Tampered => {
                    // Script content was modified after install. Do NOT hash the
                    // tampered bytes — that would launder the divergence. Fall
                    // through to the regeneration path below so the known-good
                    // content is written and the manifest is recomputed from it.
                    println!(
                        "  {} Repaired: {} (content tampered; regenerating from source v{})",
                        check_mark(true),
                        script_path.display(),
                        state.skim_version,
                    );
                }
                ScriptIntegrity::Unreadable => {
                    anyhow::bail!(
                        "cannot read hook script {} to verify its integrity: check permissions\n\
                         hint: run `skim init --force --agent {}` to overwrite",
                        script_path.display(),
                        state.agent_cli_name,
                    );
                }
            }
        } else if let Some(transition) = mode_transition(state.hook_mode, dev_requested) {
            // The install mode changed. Reported instead of the version pair
            // because that pair is `(v2.14.0 -> v2.14.0)` on exactly this path —
            // a revert does not move the version, so the version message would
            // print a no-op and hide the only thing that actually changed.
            //
            // Unreachable without `--dev`: with no flag and no marker in any
            // generated script, both sides of the comparison are `Strict`.
            println!(
                "  {} Updated: {} ({transition})",
                check_mark(true),
                script_path.display()
            );
        } else {
            // Different version — will overwrite
            if let Some(old_ver) = &state.hook_version {
                println!(
                    "  {} Updated: {} (v{} -> v{})",
                    check_mark(true),
                    script_path.display(),
                    old_ver,
                    state.skim_version
                );
            } else {
                println!("  {} Updated: {}", check_mark(true), script_path.display());
            }
        }
    } else {
        println!("  {} Created: {}", check_mark(true), script_path.display());
    }

    // Resolve the canonical binary path for embedding in the hook script.
    // B5b: failure here must be loud — a silent empty path produces an
    // unpinned hook script, which is exactly the state this whole change
    // exists to eliminate. `create_hook_script` returns `Result`, so we
    // thread the error instead of falling back to an empty string.
    // Uses the shared `resolve_skim_binary()` helper so this site and
    // `maybe_install_wrappers` always produce the same canonical path.
    let binary_path = super::helpers::resolve_skim_binary()?;
    let binary_path_str = binary_path.to_string_lossy();

    // Delegate to the shared generator in hooks/mod.rs so install.rs and per-agent
    // HookProtocol impls always produce identical scripts. generate_hook_script
    // validates that version and agent_cli_name are shell-safe and panics if not —
    // both values are &'static str from AgentKind::cli_name() and
    // compile-time CARGO_PKG_VERSION, so this is safe.
    //
    // The mode comes from `HookMode::requested`, the same mapping `mode_matches`
    // used above to decide whether this write was needed at all. If the two
    // disagreed, `skim init --dev` would write one artefact, judge it wrong on
    // the next run, and reinstall forever.
    let script_content = generate_hook_script(
        &state.skim_version,
        state.agent_cli_name,
        &binary_path_str,
        crate::cmd::hooks::HookMode::requested(dev_requested),
    );

    atomic_write_executable(&script_path, &script_content)?;

    // Compute and store SHA-256 hash for integrity verification (#57).
    // Errors are propagated with `?` — silently installing without tamper
    // detection (e.g. on a read-only hooks dir) is worse than a hard error.
    //
    // The hash is taken from the finished file, so it covers the dev declaration
    // too. That is what makes `honour_dev_declaration`'s Verified requirement
    // mean something: a marker is only honoured when the manifest written over it
    // still verifies (PF-016).
    let hash = crate::cmd::integrity::compute_file_hash(&script_path)?;
    crate::cmd::integrity::write_hash_manifest(
        &state.hook_config_dir,
        state.agent_cli_name,
        HOOK_SCRIPT_NAME,
        &hash,
    )?;

    Ok(())
}

/// Publish the script from an exclusive temporary file. On Unix, set mode
/// 0755 on the open file before the rename. Replace a link at the final name.
fn atomic_write_executable(script_path: &std::path::Path, content: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    let permissions = Some(std::fs::Permissions::from_mode(0o755));
    #[cfg(not(unix))]
    let permissions = None;
    crate::cmd::safe_fs::write_atomic(script_path, content, permissions)
}

// ============================================================================
// Legacy Cursor migration (AC-9)
// ============================================================================

/// Remove skim hook entries from a JSON settings value, using the Claude Code
/// format (nested `hooks` array under `hooks.<event_key>`).
///
/// This is the mirror of `remove_skim_from_settings` in `uninstall.rs`, but
/// operating on a mutable `serde_json::Value` and a specific event key.
fn remove_skim_entries_from_event(settings: &mut serde_json::Value, event_key: &str) -> bool {
    let Some(obj) = settings.as_object_mut() else {
        return false;
    };

    if let Some(hooks_obj) = obj.get_mut("hooks").and_then(|h| h.as_object_mut())
        && let Some(arr) = hooks_obj.get_mut(event_key).and_then(|p| p.as_array_mut())
    {
        let before = arr.len();
        arr.retain(|entry| !has_skim_hook_entry(entry));
        let removed = arr.len() < before;
        if arr.is_empty() {
            hooks_obj.remove(event_key);
        }
        if hooks_obj.is_empty() {
            obj.remove("hooks");
        }
        return removed;
    }
    false
}

/// Clean up skim hook entries from Cursor's legacy `settings.json`.
///
/// Earlier skim versions incorrectly wrote Cursor hook config to `settings.json`
/// using the Claude Code / PreToolUse format. This migration removes those stale
/// entries before writing to the correct `hooks.json` location, so both files
/// are kept clean.
///
/// Non-fatal: if `settings.json` doesn't exist or can't be parsed, this is
/// silently skipped (the correct `hooks.json` is still written).
fn migrate_cursor_legacy_settings(
    config_dir: &std::path::Path,
    project_scope: Option<&ProjectHookScope>,
) -> anyhow::Result<()> {
    let legacy_path = config_dir.join(CURSOR_LEGACY_SETTINGS);
    let checked_path = project_scope
        .map(|scope| settings_write_path(Some(scope), SettingsFile::CursorLegacy, &legacy_path))
        .transpose()?;
    let read_path = checked_path.as_deref().unwrap_or(&legacy_path);
    if !read_path.exists() {
        return Ok(());
    }

    let Some(mut settings) = read_settings_json(read_path) else {
        return Ok(()); // Unreadable or invalid — skip silently
    };

    // Remove skim entries from all legacy event keys (both casing variants)
    let removed_pre = remove_skim_entries_from_event(&mut settings, "PreToolUse");
    let removed_lower = remove_skim_entries_from_event(&mut settings, "preToolUse");

    if removed_pre || removed_lower {
        let real_path = match checked_path {
            Some(path) => path,
            None => resolve_real_settings_path(&legacy_path)?,
        };
        atomic_write_settings(&settings, &real_path)?;
        println!(
            "  {} Cleaned legacy settings.json entry (migrated to hooks.json)",
            check_mark(true)
        );
    }

    Ok(())
}

// ============================================================================
// Legacy Copilot CLI migration
// ============================================================================

/// Returns `true` when `entry` is a Copilot CLI skim hook entry (uses the `bash` field).
///
/// Equivalent to `CopilotCliHook::is_skim_entry` but defined here to keep the migration
/// helper self-contained and avoid importing the protocol.
fn is_copilot_skim_entry(entry: &serde_json::Value) -> bool {
    entry
        .get("bash")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.contains("skim-rewrite"))
}

/// Remove all Copilot-format skim entries from `settings` (in-place).
///
/// Handles both `"preToolUse"` and `"PreToolUse"` event keys.
/// Cleans up empty event-key arrays and the empty `"hooks"` object afterwards.
/// Returns `true` if any entries were removed.
fn remove_copilot_skim_from_settings(settings: &mut serde_json::Value) -> bool {
    fn hooks_array<'a>(s: &'a serde_json::Value, key: &str) -> Option<&'a [serde_json::Value]> {
        s.get("hooks")
            .and_then(|h| h.get(key))
            .and_then(|v| v.as_array())
            .map(|v| v.as_slice())
    }
    fn hooks_array_mut<'a>(
        s: &'a mut serde_json::Value,
        key: &str,
    ) -> Option<&'a mut Vec<serde_json::Value>> {
        s.get_mut("hooks")
            .and_then(|h| h.get_mut(key))
            .and_then(|v| v.as_array_mut())
    }

    let mut changed = false;
    for event_key in ["preToolUse", "PreToolUse"] {
        // Two-pass: read-only pass to detect, then mutable pass to remove.
        // This avoids simultaneous mutable + immutable borrow of the same value.
        if !hooks_array(settings, event_key)
            .is_some_and(|arr| arr.iter().any(is_copilot_skim_entry))
        {
            continue;
        }
        changed = true;
        if let Some(arr) = hooks_array_mut(settings, event_key) {
            arr.retain(|e| !is_copilot_skim_entry(e));
        }
        // Clean up empty event-key array.
        if hooks_array(settings, event_key).is_some_and(|a| a.is_empty())
            && let Some(hooks) = settings.get_mut("hooks").and_then(|h| h.as_object_mut())
        {
            hooks.remove(event_key);
        }
    }
    // Clean up empty hooks object.
    let hooks_empty = settings
        .get("hooks")
        .and_then(|v| v.as_object())
        .is_some_and(|h| h.is_empty());
    if hooks_empty {
        settings.as_object_mut().map(|o| o.remove("hooks"));
    }
    changed
}

/// Returns `true` when the parsed `.bak` value is "skim-shaped":
/// it contains a Copilot-format skim entry, indicating skim wrote this backup.
fn copilot_bak_is_skim_shaped(v: &serde_json::Value) -> bool {
    v.get("hooks")
        .and_then(|h| h.get("preToolUse").or_else(|| h.get("PreToolUse")))
        .and_then(|arr| arr.as_array())
        .is_some_and(|entries| entries.iter().any(is_copilot_skim_entry))
}

/// Returns `true` when `script_path` is safe to delete (skim-owned, unmodified).
///
/// Tries SHA-256 verification via the sidecar first (exact-match required).
/// Falls back to checking for the `# skim-hook v` marker header when no sidecar
/// exists (backward compat for installs that predate the sidecar feature).
/// Returns `false` on any doubt (hash mismatch, read error, marker absent).
fn legacy_script_is_skim_owned(
    config_dir: &std::path::Path,
    script_path: &std::path::Path,
) -> bool {
    let has_sidecar = crate::cmd::integrity::read_hash_manifest(config_dir, "copilot").is_some();
    if has_sidecar {
        matches!(
            crate::cmd::integrity::verify_script_integrity(config_dir, "copilot", script_path),
            Ok(true)
        )
    } else {
        std::fs::read_to_string(script_path)
            .ok()
            .is_some_and(|c| c.contains("# skim-hook v"))
    }
}

/// Migrate legacy Copilot CLI skim artifacts from `legacy_config_dir` (`~/.github`) to
/// `new_hook_config_dir` (`~/.copilot`), removing each stale artifact under an independent
/// conservative guard.
///
/// # Ordering guarantee
///
/// This function MUST be called AFTER all new artifacts have been written at
/// `new_hook_config_dir`. If `hooks/skim-rewrite.sh` or `hooks/skim.json` are absent the
/// function returns immediately without touching anything at the legacy location.
///
/// # Per-artifact removal guards (each independent)
///
/// 1. `settings.json` — skim `bash` entries removed surgically; all other keys preserved.
/// 2. `settings.json.bak` — deleted only when the backup is skim-shaped (contains a skim
///    `preToolUse` entry), indicating skim's own backup step created it.
/// 3. `hooks/skim-rewrite.sh` — deleted only when SHA-verified (sidecar exists + hash
///    matches) or, with no sidecar, when the script contains the `# skim-hook v` marker.
/// 4. `hooks/skim-copilot.sha256` — always deleted (skim-owned metadata, no user content).
/// 5. `hooks/` directory — `rmdir` (silent no-op when non-empty or missing; user files survive).
fn migrate_copilot_legacy(
    legacy_config_dir: &std::path::Path,
    new_hook_config_dir: &std::path::Path,
) -> anyhow::Result<()> {
    // No-op when the legacy and new locations are the same directory.
    // This occurs when COPILOT_CONFIG_DIR is set (both config_dir and
    // hook_config_dir resolve to the override value), meaning the hook
    // artifacts were already written to the correct location — there is
    // nothing stale to clean up.
    if legacy_config_dir == new_hook_config_dir {
        return Ok(());
    }

    // Ordering guard: new artifacts must already exist before we touch the legacy location.
    let new_script = new_hook_config_dir.join("hooks").join(HOOK_SCRIPT_NAME);
    let new_skim_json = new_hook_config_dir.join("hooks").join("skim.json");
    if !new_script.exists() || !new_skim_json.exists() {
        return Ok(());
    }

    // ---- 1. settings.json: surgical skim entry removal ----
    let settings_path = legacy_config_dir.join("settings.json");
    if settings_path.is_file()
        && let Some(mut settings) = read_settings_json(&settings_path)
        && remove_copilot_skim_from_settings(&mut settings)
        && let Ok(real_path) = resolve_real_settings_path(&settings_path)
    {
        // Non-fatal: new artifacts are already in place; stale entry is harmless.
        let _ = atomic_write_settings(&settings, &real_path);
        println!(
            "  {} Cleaned legacy Copilot skim entry from {}",
            check_mark(true),
            settings_path.display()
        );
    }

    // ---- 2. settings.json.bak: delete only if skim-shaped ----
    let bak_path = legacy_config_dir.join(SETTINGS_BACKUP);
    if bak_path.is_file() {
        let is_skim = read_settings_json(&bak_path)
            .as_ref()
            .is_some_and(copilot_bak_is_skim_shaped);
        if is_skim {
            let _ = std::fs::remove_file(&bak_path);
            println!(
                "  {} Removed skim-owned legacy Copilot settings backup",
                check_mark(true)
            );
        }
    }

    // ---- 3. hooks/skim-rewrite.sh: delete when hash-verified or marker-present ----
    let legacy_hooks_dir = legacy_config_dir.join("hooks");
    let legacy_script = legacy_hooks_dir.join(HOOK_SCRIPT_NAME);
    if legacy_script.is_file() && legacy_script_is_skim_owned(legacy_config_dir, &legacy_script) {
        let _ = std::fs::remove_file(&legacy_script);
        println!("  {} Removed legacy Copilot hook script", check_mark(true));
    }

    // ---- 4. skim-copilot.sha256 sidecar: always remove (skim-owned metadata) ----
    let _ = crate::cmd::integrity::remove_hash_manifest(legacy_config_dir, "copilot");

    // ---- 5. hooks/ dir: rmdir — silent no-op when non-empty or missing ----
    let _ = std::fs::remove_dir(&legacy_hooks_dir);

    Ok(())
}

// ============================================================================
// Settings.json patching (B8)
// ============================================================================

fn patch_settings(state: &DetectedState) -> anyhow::Result<()> {
    let agent = agent_from_state(state)?;
    let protocol = protocol_for_agent(agent);
    let hook_script_path = state.hook_config_dir.join("hooks").join(HOOK_SCRIPT_NAME);

    // Agents that store hook registration in a dedicated file (e.g. Copilot CLI
    // uses ~/.copilot/hooks/skim.json) bypass the settings.json write entirely.
    if protocol.uses_dedicated_hook_file() {
        protocol.install_hook_registration(
            &state.hook_config_dir,
            &hook_script_path.display().to_string(),
        )?;
        println!("  {} Registered hook in hooks/skim.json", check_mark(true),);
        return Ok(());
    }

    // settings.json path — all other agents.

    // Ensure config dir exists
    if !state.config_dir.exists() {
        std::fs::create_dir_all(&state.config_dir)?;
    }

    let real_path = settings_write_path(
        state.project_scope.as_ref(),
        SettingsFile::Agent,
        &state.settings_path,
    )?;
    let mut settings = load_or_create_settings(&real_path)?;

    // Back up the existing file under the name of its own config file. The
    // backup owner stops the install when a link or a folder sits at that name.
    if real_path.exists() {
        let backup_name = config_backup_name(agent);
        backup_config_file(&real_path, &state.config_dir.join(&backup_name))?;
        println!(
            "  {} Backed up: {} -> {}",
            check_mark(true),
            state.settings_path.display(),
            backup_name
        );
    }

    // Upsert hook entry via the agent-specific protocol (correct event key and format)
    protocol.upsert_hook(&mut settings, &hook_script_path.display().to_string())?;

    atomic_write_settings(&settings, &real_path)?;

    println!(
        "  {} Patched: {} ({} hook added)",
        check_mark(true),
        state.settings_path.display(),
        protocol.hook_event_keys().join(", "),
    );

    Ok(())
}

// ============================================================================
// Guidance injection (see guidance.rs)
// ============================================================================

// Re-export guidance symbols used by production code in this module.
pub(super) use super::guidance::{
    block_is_current, guidance_target, inject_guidance, no_global_file_note, remove_guidance,
};
pub(super) use super::guidance_path::{GuidanceScope, check_global_target};

// Re-export additional guidance symbols for the unit tests below (via `use super::*`).
#[cfg(test)]
pub(super) use super::guidance::{
    MAX_INSTRUCTION_FILE_SIZE, atomic_write_stripped, guidance_append, read_existing_safely,
};
#[cfg(test)]
pub(super) use super::guidance_block::{find_skim_section, strip_skim_section};

// ============================================================================
// Dry-run output (B11)
// ============================================================================

/// Enumerate permissions entries in dry-run output without performing any
/// consent check or write.
///
/// Prints what permissions would be seeded, annotated with
/// "(consent required at install)", so the user understands that a real
/// install would still require interactive approval.  Called immediately
/// after `print_dry_run_actions` from `run_install_single`.
///
/// On the Mirror tier, if `propose_mirrors` returns an error the fallback
/// is the seed-tier entry list; a `SKIM_DEBUG=1` notice is emitted to stderr
/// so the error is visible without changing control flow.
fn print_dry_run_permissions(
    agent: AgentKind,
    permissions: Option<bool>,
    tier: PermissionsTier,
    perm_dir: &std::path::Path,
) -> anyhow::Result<()> {
    // Skip if permissions are explicitly disabled or no writer exists.
    if permissions == Some(false) {
        return Ok(());
    }
    let Some(protocol) = crate::cmd::permissions::permissions_protocol_for_agent(agent) else {
        return Ok(());
    };

    // Determine whether permissions are active for this dry-run.
    let permissions_active = match permissions {
        Some(false) => false, // explicit opt-out (already guarded above)
        Some(true) => true,   // explicitly requested
        None => {
            // Auto-mode: active only when the sidecar already exists and
            // is stale (same condition as permissions_blocks_fast_path).
            let sidecar_path = perm_dir.join("skim-permissions.json");
            if sidecar_path.exists() {
                let entries = crate::cmd::permissions::seeded_entries(protocol.as_ref());
                !protocol.is_current(perm_dir, &entries)
            } else {
                false
            }
        }
    };
    if !permissions_active {
        return Ok(());
    }

    let entries = match tier {
        PermissionsTier::Mirror if agent == AgentKind::ClaudeCode => {
            let proposals = match crate::cmd::permissions::claude::propose_mirrors(perm_dir) {
                Ok(p) => p,
                Err(e) => {
                    if std::env::var("SKIM_DEBUG").as_deref() == Ok("1") {
                        eprintln!(
                            "[skim:debug] dry-run mirror preview: could not read allow-list: {e}"
                        );
                    }
                    Vec::new()
                }
            };
            if proposals.is_empty() {
                // No mirroring candidates: fall back to seed entries.
                crate::cmd::permissions::seeded_entries(protocol.as_ref())
            } else {
                proposals
                    .into_iter()
                    .map(|p| {
                        if p.is_mutating {
                            format!("{} [mutating tool]", p.mirror)
                        } else {
                            p.mirror
                        }
                    })
                    .collect::<Vec<_>>()
            }
        }
        _ => crate::cmd::permissions::seeded_entries(protocol.as_ref()),
    };
    let config_file = perm_dir.join(protocol.config_filename());
    println!(
        "  [dry-run] Would seed permissions (consent required at install): {}",
        config_file.display()
    );
    for entry in &entries {
        println!("    {}", entry.escape_debug());
    }

    Ok(())
}

pub(super) fn print_dry_run_actions(
    state: &DetectedState,
    no_guidance: bool,
    global: bool,
    env: &InstructionEnv,
    agent: AgentKind,
) -> anyhow::Result<()> {
    let hook_script_path = state.hook_config_dir.join("hooks").join(HOOK_SCRIPT_NAME);
    let protocol = protocol_for_agent(agent);

    println!("  [dry-run] Would create: {}", hook_script_path.display());
    if protocol.uses_dedicated_hook_file() {
        // Copilot CLI: write hooks/skim.json; no settings.json backup or patch.
        let skim_json = state.hook_config_dir.join("hooks").join(SKIM_JSON_NAME);
        println!(
            "  [dry-run] Would write: {} (register {} hook)",
            skim_json.display(),
            protocol.hook_event_key(),
        );
    } else {
        // Settings-based agents: back up + patch settings.json.
        if state.settings_exists {
            println!(
                "  [dry-run] Would back up: {} -> {}",
                state.settings_path.display(),
                config_backup_name(agent)
            );
        }
        println!(
            "  [dry-run] Would patch: {} (add {} hook)",
            state.settings_path.display(),
            protocol.hook_event_keys().join(", "),
        );
    }
    if !no_guidance {
        print_dry_run_guidance(agent, global, env)?;
    }

    Ok(())
}

/// Print the dry-run line for the guidance file: the file the install would
/// write, or the note that says why it would leave the file alone.
fn print_dry_run_guidance(
    agent: AgentKind,
    global: bool,
    env: &InstructionEnv,
) -> anyhow::Result<()> {
    let scope = GuidanceScope::for_flag(global)?;
    match guidance_target(agent, &scope, env) {
        Ok(Some(target)) => println!(
            "  [dry-run] Would inject guidance into {}",
            display_path(&target.shown)
        ),
        Ok(None) if global => println!("{}", no_global_file_note(agent)),
        Ok(None) => {}
        Err(refusal) => refusal.report()?,
    }
    Ok(())
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::hooks::protocol_for_agent;
    use crate::cmd::init::guidance_block::GuidanceHooks;
    use crate::cmd::init::helpers::guidance_content;
    use crate::cmd::session::AgentKind;

    #[cfg(unix)]
    fn check_hook_script_write(link_name: &str, keeps_link: bool) {
        use std::fs;
        use std::os::unix::fs::symlink;

        let hooks = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("user.txt");
        fs::write(&target, b"user data\n").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o640)).unwrap();
        let link = hooks.path().join(link_name);
        symlink(&target, &link).unwrap();

        let script = hooks.path().join(HOOK_SCRIPT_NAME);
        let content = "#!/bin/sh\nexit 0\n";
        atomic_write_executable(&script, content).unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"user data\n");
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o7777,
            0o640
        );
        let entries: Vec<_> = fs::read_dir(outside.path())
            .unwrap()
            .take(2)
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, ["user.txt"]);
        if keeps_link {
            assert_eq!(fs::read_link(&link).unwrap(), target);
        }
        let meta = fs::symlink_metadata(&script).unwrap();
        assert!(meta.is_file());
        assert_eq!(meta.permissions().mode() & 0o7777, 0o755);
        assert_eq!(fs::read_to_string(&script).unwrap(), content);
    }

    #[cfg(unix)]
    #[test]
    fn hook_script_writer_leaves_the_old_temp_link_untouched() {
        check_hook_script_write("skim-rewrite.sh.tmp", true);
    }

    #[cfg(unix)]
    #[test]
    fn hook_script_writer_replaces_a_link_with_an_executable_file() {
        check_hook_script_write(HOOK_SCRIPT_NAME, false);
    }

    #[test]
    fn test_upsert_hook_entry_idempotent() {
        let protocol = protocol_for_agent(AgentKind::ClaudeCode);
        let mut settings = serde_json::json!({});
        protocol
            .upsert_hook(&mut settings, "/path/to/skim-rewrite.sh")
            .unwrap();
        protocol
            .upsert_hook(&mut settings, "/path/to/skim-rewrite.sh")
            .unwrap();

        let entries = settings["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(
            entries.len(),
            1,
            "running upsert twice should produce exactly one entry, not a duplicate"
        );
    }

    #[cfg(unix)]
    #[test]
    fn patch_settings_edits_the_checked_settings_target() {
        use std::{fs, os::unix::fs::symlink};

        let project = tempfile::tempdir().unwrap();
        let config_dir = project.path().join(".claude");
        fs::create_dir(&config_dir).unwrap();
        let settings_path = config_dir.join("settings.json");
        let checked = config_dir.join("checked.json");
        let replacement = config_dir.join("replacement.json");
        let replacement_bytes = br#"{"model":"replacement"}"#;
        fs::write(&checked, br#"{"model":"checked"}"#).unwrap();
        fs::write(&replacement, replacement_bytes).unwrap();
        symlink(&checked, &settings_path).unwrap();

        let agent = AgentKind::ClaudeCode;
        let scope = ProjectHookScope::check(agent, project.path()).unwrap();
        fs::remove_file(&settings_path).unwrap();
        symlink(&replacement, &settings_path).unwrap();
        let state = DetectedState {
            config_dir: config_dir.clone(),
            hook_config_dir: config_dir,
            project_scope: Some(scope),
            settings_path,
            ..state_with_cli_name(agent.cli_name())
        };

        patch_settings(&state).unwrap();

        let settings = read_settings_json(&checked).unwrap();
        let script = state.hook_config_dir.join("hooks").join(HOOK_SCRIPT_NAME);
        assert_eq!(
            settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
            script.to_str().unwrap(),
            "the checked target must gain the hook"
        );
        assert_eq!(settings["model"], "checked");
        assert_eq!(fs::read(&replacement).unwrap(), replacement_bytes);
    }

    #[cfg(unix)]
    #[test]
    fn cursor_migration_edits_the_checked_legacy_settings_target() {
        use std::{fs, os::unix::fs::symlink};

        let project = tempfile::tempdir().unwrap();
        let config_dir = project.path().join(".cursor");
        fs::create_dir(&config_dir).unwrap();
        let settings_path = config_dir.join(CURSOR_LEGACY_SETTINGS);
        let checked = config_dir.join("checked.json");
        let replacement = config_dir.join("replacement.json");
        let legacy_settings = |theme| {
            serde_json::json!({
                "theme": theme,
                "hooks": { "PreToolUse": [{ "hooks": [{ "command": "skim-rewrite.sh" }] }] }
            })
            .to_string()
        };
        let replacement_bytes = legacy_settings("replacement").into_bytes();
        fs::write(&checked, legacy_settings("checked")).unwrap();
        fs::write(&replacement, &replacement_bytes).unwrap();
        symlink(&checked, &settings_path).unwrap();

        let scope = ProjectHookScope::check(AgentKind::Cursor, project.path()).unwrap();
        fs::remove_file(&settings_path).unwrap();
        symlink(&replacement, &settings_path).unwrap();

        migrate_cursor_legacy_settings(&config_dir, Some(&scope)).unwrap();

        assert_eq!(
            read_settings_json(&checked),
            Some(serde_json::json!({ "theme": "checked" })),
            "only the legacy skim hook must be removed from the checked target"
        );
        assert_eq!(fs::read(&replacement).unwrap(), replacement_bytes);
    }

    #[cfg(unix)]
    fn check_prune_uses_checked_permission_config(agent: AgentKind, key: &str) {
        use crate::cmd::permissions::{permissions_protocol_for_agent, sidecar::SIDECAR_FILENAME};
        use std::{fs, os::unix::fs::symlink};

        let project = tempfile::tempdir().unwrap();
        let dir = project.path().join(agent.dot_dir_name());
        let protocol = permissions_protocol_for_agent(agent).unwrap();
        let config = dir.join(protocol.config_filename());
        let checked = dir.join("checked.json");
        let other = dir.join("other.json");
        let settings = |tag| serde_json::json!({(key): {"allow": ["retired", tag]}}).to_string();
        let other_bytes = settings("other");
        fs::create_dir(&dir).unwrap();
        fs::write(&checked, settings("checked")).unwrap();
        fs::write(&other, &other_bytes).unwrap();
        let record = r#"{"version":1,"tier":"seed","entries":["retired"],"source_mirrors":{},"config_hash":""}"#;
        fs::write(dir.join(SIDECAR_FILENAME), record).unwrap();
        symlink(&checked, &config).unwrap();
        let scope = ProjectHookScope::check(agent, project.path()).unwrap();
        fs::remove_file(&config).unwrap();
        symlink(&other, &config).unwrap();

        prune_retired_permissions(agent, &dir, false, Some(&scope));
        let pruned = read_settings_json(&checked).unwrap();
        assert_eq!(pruned[key]["allow"], serde_json::json!(["checked"]));
        assert_eq!(fs::read(&other).unwrap(), other_bytes.as_bytes());
    }

    #[cfg(unix)]
    #[test]
    fn claude_prunes_the_checked_permission_config() {
        check_prune_uses_checked_permission_config(AgentKind::ClaudeCode, "permissions");
    }

    #[cfg(unix)]
    #[test]
    fn copilot_prunes_the_checked_permission_config() {
        check_prune_uses_checked_permission_config(AgentKind::CopilotCli, "/project");
    }

    // ---- find_skim_section unit tests ----

    #[test]
    fn test_find_skim_section_normal_case() {
        let content =
            "Before\n<!-- skim-start v1.0.0 -->\nsome guidance\n<!-- skim-end -->\nAfter\n";
        let result = find_skim_section(content);
        assert!(result.is_some(), "Should find section with both markers");
        let (start, end) = result.unwrap();
        assert_eq!(
            &content[start..],
            "<!-- skim-start v1.0.0 -->\nsome guidance\n<!-- skim-end -->\nAfter\n"
        );
        assert_eq!(
            &content[..end],
            "Before\n<!-- skim-start v1.0.0 -->\nsome guidance\n<!-- skim-end -->"
        );
    }

    #[test]
    fn test_find_skim_section_markers_in_wrong_order() {
        // End marker appears before start marker — corrupted file
        let content = "<!-- skim-end -->\nsome content\n<!-- skim-start v1.0.0 -->\n";
        assert!(
            find_skim_section(content).is_none(),
            "Should return None when end marker precedes start marker"
        );
    }

    #[test]
    fn test_find_skim_section_only_start_marker() {
        let content = "<!-- skim-start v1.0.0 -->\nsome guidance\nno end marker\n";
        assert!(
            find_skim_section(content).is_none(),
            "Should return None when only start marker is present"
        );
    }

    #[test]
    fn test_find_skim_section_only_end_marker() {
        let content = "some content\n<!-- skim-end -->\nmore content\n";
        assert!(
            find_skim_section(content).is_none(),
            "Should return None when only end marker is present"
        );
    }

    #[test]
    fn test_find_skim_section_empty_input() {
        assert!(
            find_skim_section("").is_none(),
            "Should return None for empty input"
        );
    }

    #[test]
    fn test_find_skim_section_adjacent_markers() {
        // Start and end markers with no content between them
        let content = "prefix\n<!-- skim-start v2.0.0 --><!-- skim-end -->\nsuffix\n";
        let result = find_skim_section(content);
        assert!(
            result.is_some(),
            "Should find section when markers are adjacent"
        );
        let (start, end) = result.unwrap();
        // start should point to the start marker; end should cover the end marker
        assert!(content[start..].starts_with("<!-- skim-start"));
        assert!(content[..end].ends_with("<!-- skim-end -->"));
    }

    // ---- Guidance injection ----

    #[test]
    fn test_inject_guidance_appends_to_existing() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("CLAUDE.md");
        let existing = "# Existing Content\n\nSome rules here.\n";
        std::fs::write(&path, existing).unwrap();

        let version = "2.1.0";
        let guidance = guidance_content(version, GuidanceHooks::Hook);
        guidance_append(&path, existing, &guidance).unwrap();

        let result = std::fs::read_to_string(&path).unwrap();
        assert!(result.starts_with("# Existing Content"));
        assert!(result.contains("<!-- skim-start v2.1.0 -->"));
    }

    #[test]
    fn test_remove_guidance_strips_section() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("CLAUDE.md");

        let guidance = guidance_content("2.1.0", GuidanceHooks::Hook);
        let existing = format!("# Header\n\n{}\n\n# Footer\n", guidance);
        std::fs::write(&path, &existing).unwrap();

        let stripped = strip_skim_section(&existing).expect("should find and strip skim section");
        atomic_write_stripped(&path, &stripped).unwrap();

        let result = std::fs::read_to_string(&path).unwrap();
        assert!(!result.contains("skim-start"));
        assert!(result.contains("# Header"));
        assert!(result.contains("# Footer"));
    }

    #[test]
    fn test_remove_guidance_deletes_empty_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("CLAUDE.md");

        let guidance = guidance_content("2.1.0", GuidanceHooks::Hook);
        std::fs::write(&path, format!("{}\n", guidance)).unwrap();
        assert!(path.exists());

        let content = std::fs::read_to_string(&path).unwrap();
        let stripped = strip_skim_section(&content).expect("should find skim section");
        if stripped.trim().is_empty() {
            std::fs::remove_file(&path).unwrap();
        } else {
            std::fs::write(&path, &stripped).unwrap();
        }

        assert!(!path.exists(), "Empty file should be deleted");
    }

    // ---- read_existing_safely: oversized-file guard ----

    #[test]
    fn test_read_existing_safely_oversized_file_returns_none() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("large.md");

        // Write a file that is exactly one byte over the limit.
        let large_content = vec![b'x'; MAX_INSTRUCTION_FILE_SIZE as usize + 1];
        std::fs::write(&path, &large_content).unwrap();

        let result = read_existing_safely(&path).unwrap();
        assert!(
            result.is_none(),
            "read_existing_safely must return None for files exceeding MAX_INSTRUCTION_FILE_SIZE"
        );
    }

    #[test]
    fn test_read_existing_safely_file_at_limit_is_accepted() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("ok.md");

        // A file exactly at the limit should pass.
        let content = vec![b'y'; MAX_INSTRUCTION_FILE_SIZE as usize];
        std::fs::write(&path, &content).unwrap();

        let result = read_existing_safely(&path).unwrap();
        assert!(
            result.is_some(),
            "read_existing_safely must accept files at exactly MAX_INSTRUCTION_FILE_SIZE bytes"
        );
    }

    // ---- is_guidance_current: the gate asks the question the writer asks ----

    fn global_flags() -> super::super::flags::InitFlags {
        super::super::flags::InitFlags {
            project: false,
            yes: false,
            dry_run: false,
            uninstall: false,
            force: false,
            no_guidance: false,
            dev: false,
            agent: None,
            wrappers: None,
            permissions: None,
            permissions_tier: super::super::flags::PermissionsTier::Seed,
        }
    }

    #[test]
    fn test_guidance_gate_is_open_only_for_a_current_block() {
        let home = tempfile::TempDir::new().unwrap();
        let env = InstructionEnv::from_lookup(Some(home.path().to_path_buf()), |_| None);
        let file = home.path().join(".claude").join("CLAUDE.md");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let flags = global_flags();
        let gate = |text: Option<&str>| {
            match text {
                Some(text) => std::fs::write(&file, text).unwrap(),
                None => drop(std::fs::remove_file(&file)),
            }
            is_guidance_current(AgentKind::ClaudeCode, &flags, "3.0.1", &env)
        };
        let current = guidance_content("3.0.1", GuidanceHooks::Hook);
        let longer_version = guidance_content("3.0.10", GuidanceHooks::Hook);
        let edited = current.replace(
            "structural overview, kept under about 29,000 characters",
            "structural overview (default mode)",
        );
        let broken = current.replace("<!-- skim-end -->", "");

        assert!(!gate(None), "no file: the install must run");
        assert!(gate(Some(&format!("{current}\n"))), "a current block");
        assert!(
            gate(Some(&format!("# Mine\n\n{current}\n\n# More\n"))),
            "a current block with text around it"
        );
        assert!(
            !gate(Some(&format!("{longer_version}\n"))),
            "v3.0.10 is not v3.0.1"
        );
        assert!(
            !gate(Some(&format!("{edited}\n"))),
            "the same version with other text"
        );
        assert!(!gate(Some(&broken)), "a start marker with no end marker");
    }

    #[test]
    fn test_guidance_gate_is_open_when_guidance_is_off() {
        let home = tempfile::TempDir::new().unwrap();
        let env = InstructionEnv::from_lookup(Some(home.path().to_path_buf()), |_| None);
        let mut flags = global_flags();
        flags.no_guidance = true;

        assert!(is_guidance_current(
            AgentKind::ClaudeCode,
            &flags,
            "3.0.1",
            &env
        ));
    }

    // ---- agent_from_state ----

    /// Build a minimal `DetectedState` with the given `agent_cli_name` for
    /// `agent_from_state` tests. All other fields are inert defaults.
    fn state_with_cli_name(agent_cli_name: &'static str) -> DetectedState {
        DetectedState {
            skim_binary: std::path::PathBuf::from("/usr/bin/skim"),
            skim_version: "1.0.0".to_string(),
            config_dir: std::path::PathBuf::from("/tmp"),
            hook_config_dir: std::path::PathBuf::from("/tmp"),
            project_scope: None,
            settings_path: std::path::PathBuf::from("/tmp/settings.json"),
            settings_exists: false,
            hook_installed: false,
            hook_version: None,
            hook_commit: None,
            hook_binary_pin: None,
            hook_uses_pinned_binary: false,
            hook_mode: crate::cmd::hooks::HookMode::Strict,
            script_integrity: crate::cmd::integrity::ScriptIntegrity::NoManifest,
            dual_scope_warning: None,
            existing_hooks: vec![],
            missing_hook_events: vec![],
            existing_post_hooks: Default::default(),
            agent_cli_name,
        }
    }

    #[test]
    fn test_agent_from_state_valid_name_returns_ok() {
        // Every known cli_name must round-trip through agent_from_state without error.
        for agent in AgentKind::all_supported() {
            let state = state_with_cli_name(agent.cli_name());
            assert!(
                agent_from_state(&state).is_ok(),
                "agent_from_state must succeed for known cli_name {:?}",
                agent.cli_name()
            );
        }
    }

    #[test]
    fn test_agent_from_state_invalid_name_returns_err() {
        // An unrecognised cli_name is a bug in state detection; must produce an Err.
        let state = state_with_cli_name("not-a-real-agent");
        let err = agent_from_state(&state).unwrap_err();
        assert!(
            err.to_string().contains("unrecognised agent CLI name"),
            "error message must mention 'unrecognised agent CLI name', got: {err}"
        );
    }

    // ---- maybe_install_wrappers project-scope guard ----

    #[test]
    fn test_project_scope_skips_wrapper_installation() {
        // Invariant: maybe_install_wrappers must NOT be called when flags.project is true.
        // This test exercises the guard by verifying that the skip path in
        // maybe_install_wrappers (wrappers: Some(false)) returns Ok without installing.
        // The call-site guards in run_install_single at lines 228 and 237 enforce this
        // invariant; this test locks down the skip path to catch accidental removal.
        let result = maybe_install_wrappers(Some(false), false);
        assert!(
            result.is_ok(),
            "maybe_install_wrappers(Some(false), _) must return Ok without touching the filesystem"
        );
    }

    // ---- Legacy Copilot CLI migration ----

    /// Populate the new hook artifact location with the minimum files needed to
    /// satisfy `migrate_copilot_legacy`'s ordering guard.
    fn setup_new_copilot_artifacts(new_dir: &tempfile::TempDir) {
        let new_hooks = new_dir.path().join("hooks");
        std::fs::create_dir_all(&new_hooks).unwrap();
        std::fs::write(
            new_hooks.join(HOOK_SCRIPT_NAME),
            "#!/bin/sh\n# skim-hook v9.9.9\nexec skim rewrite --hook --agent copilot\n",
        )
        .unwrap();
        std::fs::write(
            new_hooks.join("skim.json"),
            r#"{"version":1,"hooks":{"preToolUse":[{"type":"command","bash":"/tmp/skim-rewrite.sh"}]}}"#,
        )
        .unwrap();
    }

    #[test]
    fn test_migrate_copilot_legacy_no_op_when_new_artifacts_missing() {
        // Ordering guard: if new artifacts are absent, legacy location must not be touched.
        let legacy_dir = tempfile::TempDir::new().unwrap();
        let new_dir = tempfile::TempDir::new().unwrap();
        // Do NOT call setup_new_copilot_artifacts — ordering guard must fire.

        let legacy_hooks = legacy_dir.path().join("hooks");
        std::fs::create_dir_all(&legacy_hooks).unwrap();
        let settings = serde_json::json!({
            "hooks": {
                "preToolUse": [{"bash": legacy_hooks.join(HOOK_SCRIPT_NAME).display().to_string()}]
            }
        });
        let settings_path = legacy_dir.path().join("settings.json");
        std::fs::write(
            &settings_path,
            serde_json::to_string_pretty(&settings).unwrap(),
        )
        .unwrap();

        super::migrate_copilot_legacy(legacy_dir.path(), new_dir.path()).unwrap();

        // settings.json must be unchanged (still has the skim entry)
        let on_disk: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert!(
            on_disk["hooks"]["preToolUse"]
                .as_array()
                .is_some_and(|a| !a.is_empty()),
            "settings.json must not be touched when new artifacts are absent"
        );
    }

    #[test]
    fn test_migrate_copilot_legacy_removes_settings_skim_entry() {
        let legacy_dir = tempfile::TempDir::new().unwrap();
        let new_dir = tempfile::TempDir::new().unwrap();
        setup_new_copilot_artifacts(&new_dir);

        // Create legacy settings.json with a Copilot-format skim entry and user content.
        let legacy_hooks = legacy_dir.path().join("hooks");
        std::fs::create_dir_all(&legacy_hooks).unwrap();
        let settings = serde_json::json!({
            "hooks": {
                "preToolUse": [
                    {"bash": legacy_hooks.join(HOOK_SCRIPT_NAME).display().to_string(), "type": "command"}
                ]
            },
            "user_key": "must_be_preserved"
        });
        let settings_path = legacy_dir.path().join("settings.json");
        std::fs::write(
            &settings_path,
            serde_json::to_string_pretty(&settings).unwrap(),
        )
        .unwrap();

        super::migrate_copilot_legacy(legacy_dir.path(), new_dir.path()).unwrap();

        let result: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        // skim entry must be gone
        assert!(
            result.get("hooks").is_none()
                || result["hooks"].get("preToolUse").is_none()
                || result["hooks"]["preToolUse"]
                    .as_array()
                    .is_some_and(|a| a.is_empty()),
            "skim preToolUse entry must be removed from settings.json"
        );
        // user content must survive
        assert_eq!(
            result.get("user_key").and_then(|v| v.as_str()),
            Some("must_be_preserved"),
            "non-skim keys must be preserved in settings.json"
        );
    }

    #[test]
    fn test_migrate_copilot_legacy_removes_sidecar_always() {
        let legacy_dir = tempfile::TempDir::new().unwrap();
        let new_dir = tempfile::TempDir::new().unwrap();
        setup_new_copilot_artifacts(&new_dir);

        let legacy_hooks = legacy_dir.path().join("hooks");
        std::fs::create_dir_all(&legacy_hooks).unwrap();
        let sidecar = legacy_hooks.join("skim-copilot.sha256");
        std::fs::write(&sidecar, "sha256:abc123  skim-rewrite.sh\n").unwrap();

        super::migrate_copilot_legacy(legacy_dir.path(), new_dir.path()).unwrap();
        assert!(!sidecar.exists(), "SHA sidecar must always be removed");
    }

    #[test]
    fn test_migrate_copilot_legacy_removes_script_when_hash_verified() {
        let legacy_dir = tempfile::TempDir::new().unwrap();
        let new_dir = tempfile::TempDir::new().unwrap();
        setup_new_copilot_artifacts(&new_dir);

        let legacy_hooks = legacy_dir.path().join("hooks");
        std::fs::create_dir_all(&legacy_hooks).unwrap();
        let legacy_script = legacy_hooks.join(HOOK_SCRIPT_NAME);
        std::fs::write(
            &legacy_script,
            "#!/bin/sh\n# skim-hook v1.0.0\nexec skim rewrite --hook --agent copilot\n",
        )
        .unwrap();
        let hash = crate::cmd::integrity::compute_file_hash(&legacy_script).unwrap();
        crate::cmd::integrity::write_hash_manifest(
            legacy_dir.path(),
            "copilot",
            HOOK_SCRIPT_NAME,
            &hash,
        )
        .unwrap();

        super::migrate_copilot_legacy(legacy_dir.path(), new_dir.path()).unwrap();
        assert!(
            !legacy_script.exists(),
            "SHA-verified legacy script must be removed"
        );
    }

    #[test]
    fn test_migrate_copilot_legacy_preserves_tampered_script() {
        let legacy_dir = tempfile::TempDir::new().unwrap();
        let new_dir = tempfile::TempDir::new().unwrap();
        setup_new_copilot_artifacts(&new_dir);

        let legacy_hooks = legacy_dir.path().join("hooks");
        std::fs::create_dir_all(&legacy_hooks).unwrap();
        let legacy_script = legacy_hooks.join(HOOK_SCRIPT_NAME);
        let original = "#!/bin/sh\n# skim-hook v1.0.0\nexec skim rewrite --hook\n";
        std::fs::write(&legacy_script, original).unwrap();
        // Write hash for the original content, then tamper.
        let hash = crate::cmd::integrity::compute_file_hash(&legacy_script).unwrap();
        crate::cmd::integrity::write_hash_manifest(
            legacy_dir.path(),
            "copilot",
            HOOK_SCRIPT_NAME,
            &hash,
        )
        .unwrap();
        std::fs::write(&legacy_script, "#!/bin/sh\necho INJECTED\n").unwrap();

        super::migrate_copilot_legacy(legacy_dir.path(), new_dir.path()).unwrap();
        assert!(
            legacy_script.exists(),
            "tampered legacy script must be preserved (hash mismatch = user modification)"
        );
    }

    #[test]
    fn test_migrate_copilot_legacy_removes_script_by_marker_fallback() {
        // No sidecar: fall back to the `# skim-hook v` marker header.
        let legacy_dir = tempfile::TempDir::new().unwrap();
        let new_dir = tempfile::TempDir::new().unwrap();
        setup_new_copilot_artifacts(&new_dir);

        let legacy_hooks = legacy_dir.path().join("hooks");
        std::fs::create_dir_all(&legacy_hooks).unwrap();
        let legacy_script = legacy_hooks.join(HOOK_SCRIPT_NAME);
        std::fs::write(
            &legacy_script,
            "#!/bin/sh\n# skim-hook v1.0.0\nexec skim rewrite --hook --agent copilot\n",
        )
        .unwrap();
        // No sidecar written.

        super::migrate_copilot_legacy(legacy_dir.path(), new_dir.path()).unwrap();
        assert!(
            !legacy_script.exists(),
            "marker-identified script (no sidecar) must be removed via fallback"
        );
    }

    #[test]
    fn test_migrate_copilot_legacy_deletes_bak_if_skim_shaped() {
        let legacy_dir = tempfile::TempDir::new().unwrap();
        let new_dir = tempfile::TempDir::new().unwrap();
        setup_new_copilot_artifacts(&new_dir);

        let bak = serde_json::json!({
            "hooks": {
                "preToolUse": [
                    {"bash": "/home/.github/hooks/skim-rewrite.sh", "type": "command"}
                ]
            }
        });
        let bak_path = legacy_dir.path().join(SETTINGS_BACKUP);
        std::fs::write(&bak_path, serde_json::to_string_pretty(&bak).unwrap()).unwrap();

        super::migrate_copilot_legacy(legacy_dir.path(), new_dir.path()).unwrap();
        assert!(
            !bak_path.exists(),
            "skim-shaped .bak (contains skim preToolUse entry) must be deleted"
        );
    }

    #[test]
    fn test_migrate_copilot_legacy_preserves_bak_if_not_skim_shaped() {
        let legacy_dir = tempfile::TempDir::new().unwrap();
        let new_dir = tempfile::TempDir::new().unwrap();
        setup_new_copilot_artifacts(&new_dir);

        // .bak contains only user settings — no skim entry.
        let bak = serde_json::json!({"copilot": {"editor": "neovim"}});
        let bak_path = legacy_dir.path().join(SETTINGS_BACKUP);
        std::fs::write(&bak_path, serde_json::to_string_pretty(&bak).unwrap()).unwrap();

        super::migrate_copilot_legacy(legacy_dir.path(), new_dir.path()).unwrap();
        assert!(
            bak_path.exists(),
            "non-skim-shaped .bak (user settings only) must be preserved"
        );
    }

    #[test]
    fn test_migrate_copilot_legacy_idempotent() {
        // Two consecutive calls must both succeed without errors.
        let legacy_dir = tempfile::TempDir::new().unwrap();
        let new_dir = tempfile::TempDir::new().unwrap();
        setup_new_copilot_artifacts(&new_dir);

        // No legacy artifacts — first and second call are both no-ops.
        super::migrate_copilot_legacy(legacy_dir.path(), new_dir.path())
            .expect("first call must not error");
        super::migrate_copilot_legacy(legacy_dir.path(), new_dir.path())
            .expect("second call (idempotent) must not error");
    }

    // ---- mode_transition ----

    /// THE INVARIANT, on the install-output side. Without `--dev` the requested
    /// mode is `Strict`, and no generated script carries the marker, so the only
    /// reachable cell is strict→strict — `None`, which leaves the pre-existing
    /// version message as the sole output of this branch.
    #[test]
    fn test_mode_transition_is_silent_for_a_strict_install() {
        assert_eq!(
            super::mode_transition(crate::cmd::hooks::HookMode::Strict, false),
            None,
            "a strict install asked to stay strict must print nothing new"
        );
    }

    /// The revert. No flag drives it: omitting `--dev` IS the request for strict,
    /// which is why ADR-014 needs no `--undev`.
    #[test]
    fn test_mode_transition_reports_the_revert_to_strict() {
        assert_eq!(
            super::mode_transition(crate::cmd::hooks::HookMode::Dev, false).as_deref(),
            Some("dev-pinned -> pinned"),
        );
    }

    #[test]
    fn test_mode_transition_reports_the_switch_to_dev() {
        assert_eq!(
            super::mode_transition(crate::cmd::hooks::HookMode::Strict, true).as_deref(),
            Some("pinned -> dev-pinned"),
        );
    }

    /// Re-running with the same request is not a transition, so `skim init --dev`
    /// twice does not claim to have changed something.
    #[test]
    fn test_mode_transition_is_silent_when_dev_is_already_installed() {
        assert_eq!(
            super::mode_transition(crate::cmd::hooks::HookMode::Dev, true),
            None
        );
    }

    // ---- agent_flags_for_auto_detect: --dev fan-out pin ----

    /// INVARIANT: `--dev` reaches EVERY detected agent, including the one the
    /// permissions fan-out deliberately excludes.
    ///
    /// Narrowing it would defeat the feature rather than contain it: several
    /// agents' hooks pin the same binary, so a dev install that covered only one
    /// of them would leave the rest reporting a stale commit and `skim doctor`
    /// still at exit 1. The Codex carve-out below is about CONSENT for a
    /// permission grant, which dev mode is not — it writes no permission entry
    /// and grants no access.
    #[test]
    fn test_dev_fans_out_to_every_agent_including_codex() {
        let base_flags = super::super::flags::InitFlags {
            project: false,
            yes: false,
            dry_run: false,
            uninstall: false,
            force: false,
            no_guidance: false,
            dev: true,
            agent: None,
            wrappers: None,
            permissions: Some(true),
            permissions_tier: super::super::flags::PermissionsTier::Seed,
        };

        for agent in [
            AgentKind::ClaudeCode,
            AgentKind::GeminiCli,
            AgentKind::CodexCli,
        ] {
            let per_agent = super::agent_flags_for_auto_detect(agent, &base_flags);
            assert!(
                per_agent.dev,
                "{agent:?} must inherit the dev request from the fan-out"
            );
        }
    }

    /// The other direction: an install made WITHOUT `--dev` never asks any agent
    /// for dev mode, so the fan-out cannot manufacture one.
    #[test]
    fn test_no_dev_request_fans_out_as_strict() {
        let base_flags = super::super::flags::InitFlags {
            project: false,
            yes: false,
            dry_run: false,
            uninstall: false,
            force: false,
            no_guidance: false,
            dev: false,
            agent: None,
            wrappers: None,
            permissions: None,
            permissions_tier: super::super::flags::PermissionsTier::Seed,
        };

        for agent in [AgentKind::ClaudeCode, AgentKind::CodexCli] {
            assert!(!super::agent_flags_for_auto_detect(agent, &base_flags).dev);
        }
    }

    // ---- agent_flags_for_auto_detect: Codex permissions exclusion pin ----

    /// INVARIANT: Codex must never receive permissions in auto-detect mode.
    ///
    /// This test pins the exclusion. If it fails, investigate before changing
    /// `agent_flags_for_auto_detect` — Codex is unsandboxed and blanket/seed
    /// grants require explicit `--agent codex --permissions` consent.
    #[test]
    fn test_codex_excluded_from_auto_detect_permissions_fan_out() {
        let base_flags = super::super::flags::InitFlags {
            project: false,
            yes: false,
            dry_run: false,
            uninstall: false,
            force: false,
            no_guidance: false,
            dev: false,
            agent: None,
            wrappers: None,
            permissions: Some(true),
            permissions_tier: super::super::flags::PermissionsTier::Seed,
        };

        // Codex must get permissions=Some(false) regardless of the caller flags.
        let codex_flags = super::agent_flags_for_auto_detect(AgentKind::CodexCli, &base_flags);
        assert_eq!(
            codex_flags.permissions,
            Some(false),
            "Codex must be excluded from auto-detect permissions fan-out"
        );

        // Other agents must inherit the caller's permissions flag unchanged.
        let claude_flags = super::agent_flags_for_auto_detect(AgentKind::ClaudeCode, &base_flags);
        assert_eq!(
            claude_flags.permissions,
            Some(true),
            "ClaudeCode must inherit permissions=Some(true) from caller flags"
        );
        let gemini_flags = super::agent_flags_for_auto_detect(AgentKind::GeminiCli, &base_flags);
        assert_eq!(
            gemini_flags.permissions,
            Some(true),
            "GeminiCli must inherit permissions=Some(true) from caller flags"
        );
    }

    #[test]
    fn test_codex_excluded_when_permissions_is_none() {
        // When permissions=None (auto mode), Codex must also be excluded.
        let base_flags = super::super::flags::InitFlags {
            project: false,
            yes: false,
            dry_run: false,
            uninstall: false,
            force: false,
            no_guidance: false,
            dev: false,
            agent: None,
            wrappers: None,
            permissions: None,
            permissions_tier: super::super::flags::PermissionsTier::Seed,
        };
        let codex_flags = super::agent_flags_for_auto_detect(AgentKind::CodexCli, &base_flags);
        assert_eq!(
            codex_flags.permissions,
            Some(false),
            "Codex must be excluded from auto permissions fan-out even in None (auto) mode"
        );
    }

    #[test]
    fn test_codex_not_excluded_when_permissions_is_false() {
        // When --no-permissions is set, Codex's permissions stays Some(false) — no change.
        let base_flags = super::super::flags::InitFlags {
            project: false,
            yes: false,
            dry_run: false,
            uninstall: false,
            force: false,
            no_guidance: false,
            dev: false,
            agent: None,
            wrappers: None,
            permissions: Some(false),
            permissions_tier: super::super::flags::PermissionsTier::Seed,
        };
        let codex_flags = super::agent_flags_for_auto_detect(AgentKind::CodexCli, &base_flags);
        assert_eq!(
            codex_flags.permissions,
            Some(false),
            "Codex permissions must remain Some(false) when caller says Some(false)"
        );
    }

    // ---- permissions_blocks_fast_path ----

    #[test]
    fn test_permissions_blocks_fast_path_some_false_never_blocks() {
        let tmp = tempfile::TempDir::new().unwrap();
        let flags = super::super::flags::InitFlags {
            project: false,
            yes: false,
            dry_run: false,
            uninstall: false,
            force: false,
            no_guidance: false,
            dev: false,
            agent: None,
            wrappers: None,
            permissions: Some(false),
            permissions_tier: super::super::flags::PermissionsTier::Seed,
        };
        assert!(
            !super::permissions_blocks_fast_path(&flags, AgentKind::ClaudeCode, tmp.path()),
            "Some(false) must never block the fast path"
        );
    }

    #[test]
    fn test_permissions_blocks_fast_path_some_true_blocks_when_writer_exists() {
        let tmp = tempfile::TempDir::new().unwrap();
        let flags = super::super::flags::InitFlags {
            project: false,
            yes: false,
            dry_run: false,
            uninstall: false,
            force: false,
            no_guidance: false,
            dev: false,
            agent: None,
            wrappers: None,
            permissions: Some(true),
            permissions_tier: super::super::flags::PermissionsTier::Seed,
        };
        assert!(
            super::permissions_blocks_fast_path(&flags, AgentKind::ClaudeCode, tmp.path()),
            "Some(true) must block the fast path when a writer exists"
        );
        // Cursor has no writer → must not block even with Some(true).
        assert!(
            !super::permissions_blocks_fast_path(&flags, AgentKind::Cursor, tmp.path()),
            "Some(true) must not block when agent has no writer (Cursor)"
        );
    }

    #[test]
    fn test_permissions_blocks_fast_path_none_no_sidecar_does_not_block() {
        let tmp = tempfile::TempDir::new().unwrap();
        let flags = super::super::flags::InitFlags {
            project: false,
            yes: false,
            dry_run: false,
            uninstall: false,
            force: false,
            no_guidance: false,
            dev: false,
            agent: None,
            wrappers: None,
            permissions: None,
            permissions_tier: super::super::flags::PermissionsTier::Seed,
        };
        // No sidecar → no auto-seed → does not block.
        assert!(
            !super::permissions_blocks_fast_path(&flags, AgentKind::ClaudeCode, tmp.path()),
            "None with no sidecar must not block the fast path"
        );
    }

    // ---- the note about the removal of the old search git hooks ----

    fn outcome(
        changed: bool,
        failures: Vec<crate::cmd::search::hooks::HookFailure>,
    ) -> anyhow::Result<crate::cmd::search::hooks::HooksOutcome> {
        Ok(crate::cmd::search::hooks::HooksOutcome {
            dir: std::path::PathBuf::from("/r/.git/hooks"),
            changed,
            failures,
        })
    }

    fn unreadable(name: &str) -> crate::cmd::search::hooks::HookFailure {
        crate::cmd::search::hooks::HookFailure {
            path: std::path::PathBuf::from("/r/.git/hooks").join(name),
            step: crate::cmd::search::hooks::HookStep::Read,
            kind: std::io::ErrorKind::PermissionDenied,
        }
    }

    #[test]
    fn test_legacy_hooks_lines_is_a_note_when_the_removal_fails() {
        let failure: anyhow::Result<crate::cmd::search::hooks::HooksOutcome> = Err(
            anyhow::anyhow!("\"/r/sub\" is a subdirectory of the git repository \"/r\""),
        );

        assert_eq!(
            super::legacy_hooks_lines(&failure),
            vec![super::LegacyHooksLine::Failed(
                "  Note: could not remove old search git hooks: \"/r/sub\" is a subdirectory of the git repository \"/r\""
                    .to_string()
            )]
        );
    }

    #[test]
    fn test_legacy_hooks_lines_names_the_folder_when_a_block_was_removed() {
        let lines = super::legacy_hooks_lines(&outcome(true, Vec::new()));

        let [super::LegacyHooksLine::Removed(line)] = lines.as_slice() else {
            panic!("a removed block must give one line for stdout: {lines:?}");
        };

        assert!(
            line.ends_with("Old search git hooks removed from \"/r/.git/hooks\""),
            "{line}"
        );
    }

    #[test]
    fn test_legacy_hooks_lines_is_empty_when_no_hook_held_a_block() {
        assert_eq!(
            super::legacy_hooks_lines(&outcome(false, Vec::new())),
            Vec::new()
        );
    }

    #[test]
    fn test_legacy_hooks_lines_gives_a_note_for_each_unreadable_hook_beside_the_removal() {
        let lines = super::legacy_hooks_lines(&outcome(
            true,
            vec![unreadable("post-commit"), unreadable("post-checkout")],
        ));

        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(
            matches!(&lines[0], super::LegacyHooksLine::Removed(line)
                if line.contains("Old search git hooks removed from")),
            "{lines:?}"
        );
        assert_eq!(
            lines[1],
            super::LegacyHooksLine::Failed(
                "  Note: could not remove old search git hooks: could not read hook \"/r/.git/hooks/post-commit\" (permission denied)"
                    .to_string()
            )
        );
        assert!(
            matches!(&lines[2], super::LegacyHooksLine::Failed(note)
                if note.contains("post-checkout")),
            "{lines:?}"
        );
    }
}
