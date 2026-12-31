//! Guidance-only agents for `skim init`.
//!
//! Some agents read rules from a folder in the home folder but have no hook
//! that skim can install: Kiro, Roo Code, Cline, Augment, Windsurf, Devin CLI and
//! Grok Build. For these agents skim writes one guidance file and nothing else.
//!
//! - **Where.** [`TARGETS`] lists each agent: the folder that shows the agent is
//!   installed (`root`), the rules folder (`dir`) and the file (`file`).
//!   `KIRO_HOME` moves the folder of Kiro, and `CLINE_DIR` the folder of Cline.
//!   The others stay in the home folder.
//! - **When.** A file is written only when the folder of the agent exists, and
//!   skim creates only the rules folder inside it. Devin CLI reads the same file
//!   as Windsurf, and `~/.config/devin` shows it; then skim creates `~/.devin`.
//! - **What.** The file has no hook text. Skim owns it, except the `AGENTS.md` of
//!   Grok Build, which belongs to the user and gets a block. Each file goes
//!   through the one writer and the one remover of `guidance.rs`, so the currency
//!   check, the owned-file rules and the link rules are the same as for an agent.
//! - **Which runs.** Only auto-detect `skim init` and `skim init --uninstall`
//!   run the targets. They do not run under `--agent`, `--project` or
//!   `--no-guidance`.
//!
//! A file that an agent reads before its other instruction files (`AGENTS.md`,
//! `global_rules.md`) could hide the user's own. So a row for such a file lists the
//! other names (`other_guides`), and skim does not make it beside one of them.

use std::path::Path;
use std::process::ExitCode;

use super::flags::InitFlags;
use super::guidance::{
    GuidanceTarget, agents_reading_file, block_is_current, holds_block, inject_into, remove_from,
};
use super::guidance_block::{GuidanceFormat, GuidanceHooks};
use super::guidance_path::{GuidanceScope, PathRefusal, guidance_file_key, resolve_guidance_path};
use super::install_report::AgentInstall;
use crate::cmd::display_path;
use crate::cmd::session::{AgentKind, DetectionEnv, require_absolute_override};

/// The second agent that reads the file of the Windsurf row.
const DEVIN_CLI: &str = "Devin CLI";

/// An agent that skim gives a guidance file and no hook.
#[derive(Debug, Clone, Copy)]
pub(super) struct GuidanceOnlyAgent {
    /// The name of the agent. Messages show [`Self::shown_name`].
    pub(super) name: &'static str,
    /// The default folder of the agent, in the home folder.
    pub(super) root: &'static str,
    /// The rules folder, relative to the home folder: `root` or a folder in it.
    pub(super) dir: &'static str,
    /// The name of the file in `dir`.
    pub(super) file: &'static str,
    /// The frontmatter the agent needs to load the file in every session.
    pub(super) frontmatter: Option<&'static str>,
    /// The other guide names that the agent reads in `dir`, in lower case. Only a
    /// row whose file belongs to the user has them.
    pub(super) other_guides: &'static [&'static str],
}

/// The guidance-only agents. Every row is global scope.
pub(super) const TARGETS: &[GuidanceOnlyAgent] = &[
    GuidanceOnlyAgent {
        name: "Kiro",
        root: ".kiro",
        dir: ".kiro/steering",
        file: "skim.md",
        frontmatter: Some("---\ninclusion: always\n---\n\n"),
        other_guides: &[],
    },
    GuidanceOnlyAgent {
        name: "Roo Code",
        root: ".roo",
        dir: ".roo/rules",
        file: "skim.md",
        frontmatter: None,
        other_guides: &[],
    },
    GuidanceOnlyAgent {
        name: "Cline",
        root: ".cline",
        dir: ".cline/rules",
        file: "skim.md",
        frontmatter: None,
        other_guides: &[],
    },
    GuidanceOnlyAgent {
        name: "Augment",
        root: ".augment",
        dir: ".augment/rules",
        file: "skim.md",
        frontmatter: None,
        other_guides: &[],
    },
    GuidanceOnlyAgent {
        name: "Windsurf",
        root: ".devin",
        dir: ".devin/rules",
        file: "skim.md",
        frontmatter: Some("---\ntrigger: always_on\n---\n\n"),
        other_guides: &[],
    },
    // The docs of Grok Build name these files, but not which one it reads first.
    GuidanceOnlyAgent {
        name: "Grok Build",
        root: ".grok",
        dir: ".grok",
        file: "AGENTS.md",
        frontmatter: None,
        other_guides: &["agents.md", "agent.md", "claude.md", "claude.local.md"],
    },
];

impl GuidanceOnlyAgent {
    /// The layout of the file, with no hook text. Skim owns the file, unless it is
    /// a guide of the user.
    pub(super) const fn format(&self) -> GuidanceFormat {
        GuidanceFormat {
            frontmatter: self.frontmatter,
            owned: self.other_guides.is_empty(),
            hooks: GuidanceHooks::NoHook,
        }
    }

    /// The name to show for the agent that is installed.
    ///
    /// Windsurf and Devin CLI read one file. `~/.config/devin` belongs to Devin CLI.
    pub(super) fn shown_name(&self, env: &DetectionEnv) -> &'static str {
        if self.has_devin_cli(env) {
            DEVIN_CLI
        } else {
            self.name
        }
    }

    fn has_devin_cli(&self, env: &DetectionEnv) -> bool {
        self.root == ".devin"
            && env
                .home_dir
                .as_ref()
                .is_some_and(|home| home.join(".config/devin").is_dir())
    }

    /// The guidance file of this agent after the path policy.
    ///
    /// Returns `None` when the agent is not installed: its folder is not there,
    /// or there is no home folder to find it in. Also returns `None` for a guide
    /// of the user that skim leaves alone ([`Self::leaves_alone`]). Reads the file
    /// system and changes nothing.
    pub(super) fn resolve(
        &self,
        env: &DetectionEnv,
    ) -> Option<Result<GuidanceTarget, PathRefusal>> {
        let (var, override_dir) = self.override_dir(env);
        let dir = match require_absolute_override(var, override_dir) {
            Ok(Some(dir)) => dir.to_path_buf(),
            Ok(None) => {
                let home = env.home_dir.as_deref()?;
                home.join(self.root)
            }
            Err(error) => {
                return Some(Err(PathRefusal::Unchecked {
                    path: override_dir?.to_path_buf(),
                    error: std::io::Error::other(error),
                }));
            }
        };
        let installed = dir.is_dir() || self.has_devin_cli(env);
        if !dir.is_absolute() || !installed {
            return None;
        }
        self.target_in(&dir)
            .filter(|target| !self.leaves_alone(&dir, target, env))
    }

    /// Whether skim must not write `target`, a guide of the user in `dir`:
    ///
    /// - The guide is not there, but one with another name is. The new file could
    ///   hide it.
    /// - An installed agent with its own setup reads the same file through a link.
    ///   That setup writes the block, and its text can differ.
    fn leaves_alone(
        &self,
        dir: &Path,
        target: &Result<GuidanceTarget, PathRefusal>,
        env: &DetectionEnv,
    ) -> bool {
        if self.other_guides.is_empty() {
            return false;
        }
        // The entry names, because some file systems ignore the case of a name.
        let names: Vec<_> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        let has_other = names.iter().any(|name| {
            self.other_guides
                .contains(&name.to_ascii_lowercase().as_str())
        });
        if has_other && !names.iter().any(|name| name == self.file) {
            return true;
        }
        target.as_ref().is_ok_and(|target| {
            agents_reading_file(&target.path, &GuidanceScope::Global, env)
                .into_iter()
                .any(|agent| env.is_installed(agent).unwrap_or(false))
        })
    }

    /// The variable that moves the folder of this agent, and its value.
    fn override_dir<'a>(&self, env: &'a DetectionEnv) -> (&'static str, Option<&'a Path>) {
        match self.root {
            ".kiro" => ("KIRO_HOME", env.kiro_home.as_deref()),
            ".cline" => ("CLINE_DIR", env.cline_dir.as_deref()),
            _ => ("", None),
        }
    }

    /// The file in the default folder, when a variable moved the agent away from
    /// it.
    fn resolve_unused(&self, env: &DetectionEnv) -> Option<Result<GuidanceTarget, PathRefusal>> {
        let active = self.override_dir(env).1.filter(|dir| dir.is_absolute())?;
        let default = env.home_dir.as_deref()?.join(self.root);
        if !default.is_dir() || guidance_file_key(&default) == guidance_file_key(active) {
            return None;
        }
        self.target_in(&default)
    }

    /// The guidance file in the folder `dir` of this agent, after the path policy.
    fn target_in(&self, dir: &Path) -> Option<Result<GuidanceTarget, PathRefusal>> {
        let subdir = Path::new(self.dir).strip_prefix(self.root).ok()?;
        let file = dir.join(subdir).join(self.file);
        Some(
            resolve_guidance_path(&file, &GuidanceScope::Global).map(|resolved| GuidanceTarget {
                path: resolved.path,
                shown: resolved.shown,
                format: self.format(),
            }),
        )
    }
}

/// Whether the targets run for `flags`.
///
/// They run for an auto-detect invocation. A named agent, the project scope and
/// `--no-guidance` each leave them alone.
pub(super) fn targets_apply(flags: &InitFlags) -> bool {
    flags.agent.is_none() && !flags.project && !flags.no_guidance
}

/// The names of the agents that an invocation with `flags` looks for, for the
/// "no agents" messages: the agents with a hook, then the targets when they run.
pub(super) fn agent_names(flags: &InitFlags) -> String {
    let mut names: Vec<&str> = AgentKind::all_supported()
        .iter()
        .map(AgentKind::display_name)
        .collect();
    if targets_apply(flags) {
        names.extend(TARGETS.iter().map(|agent| agent.name));
        names.push(DEVIN_CLI);
    }
    names.join(", ")
}

/// What a pass over the targets found and did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct TargetsRun {
    /// Targets the pass had work for: installed agents on install, files that
    /// hold a skim block on uninstall.
    pub(super) handled: usize,
    /// Targets whose write or removal failed.
    pub(super) failed: usize,
}

impl TargetsRun {
    /// The exit code of the command: `code` of the agents, or a failure when a
    /// target failed.
    pub(super) fn exit_code_with(self, code: ExitCode) -> ExitCode {
        if self.failed > 0 {
            ExitCode::FAILURE
        } else {
            code
        }
    }
}

/// Write the guidance file of each installed target agent.
///
/// With `--dry-run` it prints what it would write and writes nothing. A target
/// that fails prints a line and is counted; the next target still runs. A path
/// the policy refuses prints a note and is not a failure.
pub(super) fn install_targets(
    flags: &InitFlags,
    env: &DetectionEnv,
    reports: &mut Vec<AgentInstall>,
) -> TargetsRun {
    install_with(flags, env, reports, inject_into)
}

/// Accept the writer so a test can make one target fail.
fn install_with(
    flags: &InitFlags,
    env: &DetectionEnv,
    reports: &mut Vec<AgentInstall>,
    write: impl Fn(&GuidanceTarget) -> anyhow::Result<Option<String>>,
) -> TargetsRun {
    let mut run = TargetsRun::default();
    if !targets_apply(flags) {
        return run;
    }
    let version = env!("CARGO_PKG_VERSION");
    for agent in TARGETS {
        let Some(resolved) = agent.resolve(env) else {
            continue;
        };
        run.handled += 1;
        let name = agent.shown_name(env);
        let mut report = AgentInstall::new(name);
        if flags.dry_run {
            println!("  [dry-run] {name}");
        }
        match resolved {
            Ok(target) if flags.dry_run => {
                let shown = display_path(&target.shown);
                if block_is_current(&target, version) {
                    println!("  [dry-run] Guidance in {shown} is already current");
                } else {
                    println!("  [dry-run] Would inject guidance into {shown}");
                }
            }
            Ok(target) => match write(&target) {
                Ok(change) => report.changes.extend(change),
                Err(error) => {
                    let _ = crate::cmd::execution::write_line_to_stderr(&format!(
                        "  ✗ {name}: guidance failed — {error}"
                    ));
                    run.failed += 1;
                    continue;
                }
            },
            Err(refusal) => println!("  Note: {name}: {refusal}"),
        }
        reports.push(report);
    }
    run
}

/// Remove the guidance file of each target agent that has one.
///
/// Only a file that holds a skim block is touched, and the remover decides
/// whether the whole file goes or only the block. With `--dry-run` it prints
/// what it would remove and removes nothing.
pub(super) fn remove_targets(flags: &InitFlags, env: &DetectionEnv) -> TargetsRun {
    remove_with(flags, env, |target| remove_from(target, &[]))
}

/// [`remove_targets`] with the remover passed in, so a test can make one removal
/// fail.
fn remove_with(
    flags: &InitFlags,
    env: &DetectionEnv,
    remove: impl Fn(&GuidanceTarget) -> anyhow::Result<()>,
) -> TargetsRun {
    let mut run = TargetsRun::default();
    if !targets_apply(flags) {
        return run;
    }
    for (name, target) in removal_targets(env) {
        let target = match target {
            Ok(target) => target,
            Err(refusal) => {
                println!("  Note: {name}: {refusal}");
                continue;
            }
        };
        run.handled += 1;
        if flags.dry_run {
            println!(
                "  [dry-run] Would remove guidance from {}",
                display_path(&target.shown)
            );
        } else if let Err(error) = remove(&target) {
            let _ = crate::cmd::execution::write_line_to_stderr(&format!(
                "  ✗ {name}: guidance removal failed — {error}"
            ));
            run.failed += 1;
        }
    }
    run
}

/// The files that a removal looks at, each with the name to show.
fn removal_targets(
    env: &DetectionEnv,
) -> impl Iterator<Item = (&'static str, Result<GuidanceTarget, PathRefusal>)> {
    TARGETS.iter().flat_map(|agent| {
        [agent.resolve(env), agent.resolve_unused(env)]
            .into_iter()
            .flatten()
            .filter(|target| !matches!(target, Ok(target) if !holds_block(target)))
            .map(|target| (agent.shown_name(env), target))
    })
}

/// List the guidance files that an uninstall removes. Add the reason for each
/// file that skim leaves alone to `notes`.
pub(super) fn plan_remove_targets(
    flags: &InitFlags,
    env: &DetectionEnv,
    notes: &mut Vec<String>,
) -> Vec<String> {
    let mut plan = Vec::new();
    if !targets_apply(flags) {
        return plan;
    }
    for (name, target) in removal_targets(env) {
        match target {
            Ok(target) => plan.push(format!(
                "{name}: Remove guidance from {}",
                display_path(&target.shown)
            )),
            Err(refusal) => notes.push(format!("  Note: {name}: {refusal}")),
        }
    }
    plan
}

#[cfg(test)]
#[path = "targets_tests.rs"]
mod tests;
