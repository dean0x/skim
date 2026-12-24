//! Results of one `skim init` run. Show each agent once, after all writes.

use super::flags::InitFlags;
use super::helpers::{check_mark, display_entries};
use super::wrappers::InstallResult;
use crate::cmd::session::AgentKind;

pub(super) struct AgentInstall {
    name: &'static str,
    pub(super) changes: Vec<String>,
    /// An error ended the setup. `changes` names what was done before it.
    pub(super) failed: bool,
    pub(super) cannot_change_commands: bool,
    pub(super) offer_permissions: bool,
    pub(super) note: Option<String>,
}

impl AgentInstall {
    pub(super) fn new(name: &'static str) -> Self {
        Self {
            name,
            changes: Vec::new(),
            failed: false,
            cannot_change_commands: false,
            offer_permissions: false,
            note: None,
        }
    }

    pub(super) fn retired_permissions(&mut self, removed: &[String]) {
        if !removed.is_empty() {
            self.changes.push(format!(
                "removed {} {} that skim no longer seeds: {}",
                removed.len(),
                entry_noun(removed.len()),
                display_entries(removed)
            ));
        }
    }
}

/// The command that adds allow entries. Without `--agent`, skim leaves out Codex.
pub(super) fn permissions_command(agent: Option<AgentKind>) -> &'static str {
    if agent == Some(AgentKind::CodexCli) {
        "skim init --agent codex --permissions"
    } else {
        "skim init --permissions"
    }
}

pub(super) fn entry_noun(count: usize) -> &'static str {
    if count == 1 { "entry" } else { "entries" }
}

pub(super) fn print(flags: &InitFlags, agents: &[AgentInstall], wrappers: Option<&InstallResult>) {
    for agent in agents {
        let mark = check_mark(!agent.failed);
        let mut line = if agent.changes.is_empty() {
            "no change".to_owned()
        } else {
            agent.changes.join("; ")
        };
        if agent.failed {
            line.insert_str(0, "not complete; ");
        }
        if let Some(note) = &agent.note {
            line.push_str("; ");
            line.push_str(note);
        }
        println!("  {mark} {}: {line}", agent.name);
    }

    let wrapper_changed = wrappers.is_some_and(|result| result.created + result.updated > 0);
    if let Some(result) = wrappers {
        let path_hint = if wrapper_changed {
            "; add ~/.skim/bin to PATH"
        } else {
            ""
        };
        println!(
            "  {} Wrappers: created {}, updated {}, kept {}, skipped {} (not links){path_hint}",
            check_mark(true),
            result.created,
            result.updated,
            result.skipped_correct,
            result.skipped_non_symlink
        );
    }

    let unchanged_commands: Vec<_> = agents
        .iter()
        .filter(|agent| agent.cannot_change_commands)
        .map(|agent| agent.name)
        .collect();
    if !unchanged_commands.is_empty() {
        println!(
            "  skim does not change commands in {} yet.",
            unchanged_commands.join(", ")
        );
    }

    if wrapper_changed || agents.iter().any(|agent| !agent.changes.is_empty()) {
        let mut undo = String::from("  Undo: skim init --uninstall");
        if let Some(agent) = flags.agent {
            undo.push_str(&format!(" --agent {}", agent.cli_name()));
        }
        if flags.project {
            undo.push_str(" --project");
        }
        println!("{undo}");
    }

    if !flags.project {
        let mut hints = Vec::new();
        if flags.permissions.is_none() && agents.iter().any(|agent| agent.offer_permissions) {
            hints.push(permissions_command(flags.agent));
        }
        if flags.wrappers.is_none()
            && super::wrappers::count_wrappers().is_ok_and(|count| count == 0)
        {
            hints.push("skim init --wrappers");
        }
        if !hints.is_empty() {
            println!("  Optional: {}", hints.join("; "));
        }
    }
}
