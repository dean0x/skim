//! Guidance-only agents for `skim init`.
//!
//! Some agents read rules from a folder in the home folder but have no hook
//! that skim can install: Kiro, Roo Code, Cline, Augment and Windsurf. For these
//! agents skim writes one guidance file and nothing else.
//!
//! - **Where.** [`TARGETS`] lists each agent: the folder that shows the agent is
//!   installed (`root`), the rules folder inside it (`dir`) and the file skim
//!   owns (`file`). `KIRO_HOME` moves the folder of Kiro, and `CLINE_DIR` the
//!   folder of Cline. The others stay in the home folder.
//! - **When.** A file is written only when the folder of the agent exists, and
//!   skim creates only the rules folder inside it. Windsurf also counts with only
//!   `~/.config/devin`; then skim creates `~/.devin`.
//! - **What.** The file is owned by skim and has no hook text. It goes through
//!   the one writer and the one remover of `guidance.rs`, so the currency check,
//!   the owned-file rules and the link rules are the same as for an agent.
//! - **Which runs.** Only auto-detect `skim init` and `skim init --uninstall`
//!   run the targets. They do not run under `--agent`, `--project` or
//!   `--no-guidance`.
//!
//! No row names a file that an agent reads before it reads other instruction
//! files (`AGENTS.md`, `global_rules.md`): such a file could hide the user's own.

use std::path::Path;
use std::process::ExitCode;

use super::flags::InitFlags;
use super::guidance::{GuidanceTarget, block_is_current, holds_block, inject_into, remove_from};
use super::guidance_block::{GuidanceFormat, GuidanceHooks};
use super::guidance_path::{GuidanceScope, PathRefusal, guidance_file_key, resolve_guidance_path};
use super::install_report::AgentInstall;
use crate::cmd::display_path;
use crate::cmd::session::{AgentKind, DetectionEnv, require_absolute_override};

/// An agent that skim gives a guidance file and no hook.
#[derive(Debug, Clone, Copy)]
pub(super) struct GuidanceOnlyAgent {
    /// The name shown in messages.
    pub(super) name: &'static str,
    /// The default folder of the agent, in the home folder.
    pub(super) root: &'static str,
    /// The rules folder, relative to the home folder. It lies inside `root`.
    pub(super) dir: &'static str,
    /// The name of the file skim owns in `dir`.
    pub(super) file: &'static str,
    /// The frontmatter the agent needs to load the file in every session.
    pub(super) frontmatter: Option<&'static str>,
}

/// The guidance-only agents. Every row is global scope and skim-owned.
pub(super) const TARGETS: &[GuidanceOnlyAgent] = &[
    GuidanceOnlyAgent {
        name: "Kiro",
        root: ".kiro",
        dir: ".kiro/steering",
        file: "skim.md",
        frontmatter: Some("---\ninclusion: always\n---\n\n"),
    },
    GuidanceOnlyAgent {
        name: "Roo Code",
        root: ".roo",
        dir: ".roo/rules",
        file: "skim.md",
        frontmatter: None,
    },
    GuidanceOnlyAgent {
        name: "Cline",
        root: ".cline",
        dir: ".cline/rules",
        file: "skim.md",
        frontmatter: None,
    },
    GuidanceOnlyAgent {
        name: "Augment",
        root: ".augment",
        dir: ".augment/rules",
        file: "skim.md",
        frontmatter: None,
    },
    GuidanceOnlyAgent {
        name: "Windsurf",
        root: ".devin",
        dir: ".devin/rules",
        file: "skim.md",
        frontmatter: Some("---\ntrigger: always_on\n---\n\n"),
    },
];

impl GuidanceOnlyAgent {
    /// The layout of the file: owned by skim, and no hook text.
    pub(super) const fn format(&self) -> GuidanceFormat {
        GuidanceFormat {
            frontmatter: self.frontmatter,
            owned: true,
            hooks: GuidanceHooks::NoHook,
        }
    }

    /// The guidance file of this agent after the path policy.
    ///
    /// Returns `None` when the agent is not installed: its folder is not there,
    /// or there is no home folder to find it in. Reads the file system and changes
    /// nothing.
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
        let installed = dir.is_dir()
            || (self.root == ".devin"
                && env
                    .home_dir
                    .as_ref()
                    .is_some_and(|home| home.join(".config/devin").is_dir()));
        if !dir.is_absolute() || !installed {
            return None;
        }
        self.target_in(&dir)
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
        let subdir = self.dir.strip_prefix(self.root)?.strip_prefix('/')?;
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
        let mut report = AgentInstall::new(agent.name);
        if flags.dry_run {
            println!("  [dry-run] {}", agent.name);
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
                        "  ✗ {}: guidance failed — {error}",
                        agent.name
                    ));
                    run.failed += 1;
                    continue;
                }
            },
            Err(refusal) => println!("  Note: {}: {refusal}", agent.name),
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
    for (agent, target) in removal_targets(env) {
        let target = match target {
            Ok(target) => target,
            Err(refusal) => {
                println!("  Note: {}: {refusal}", agent.name);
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
                "  ✗ {}: guidance removal failed — {error}",
                agent.name
            ));
            run.failed += 1;
        }
    }
    run
}

fn removal_targets(
    env: &DetectionEnv,
) -> impl Iterator<Item = (&GuidanceOnlyAgent, Result<GuidanceTarget, PathRefusal>)> {
    TARGETS.iter().flat_map(|agent| {
        [agent.resolve(env), agent.resolve_unused(env)]
            .into_iter()
            .flatten()
            .filter(|target| !matches!(target, Ok(target) if !holds_block(target)))
            .map(move |target| (agent, target))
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
    for (agent, target) in removal_targets(env) {
        match target {
            Ok(target) => plan.push(format!(
                "{}: Remove guidance from {}",
                agent.name,
                display_path(&target.shown)
            )),
            Err(refusal) => notes.push(format!("  Note: {}: {refusal}", agent.name)),
        }
    }
    plan
}

#[cfg(test)]
#[path = "targets_tests.rs"]
mod tests;
