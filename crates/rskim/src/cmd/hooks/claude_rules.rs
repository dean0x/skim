//! Where Claude Code keeps the user's permission rules.
//!
//! The places come from the public settings and managed settings pages:
//!
//! - user: `settings.json` in the Claude Code config folder;
//! - project: `.claude/settings.json` in the project folder;
//! - local: `.claude/settings.local.json` in the start folder, at the
//!   repository root and at the root of the main checkout;
//! - managed: `managed-settings.json` and `managed-settings.d/*.json` in the
//!   system folder, and a macOS configuration profile.
//!
//! Rules from command line flags or a server are not visible to a hook.

use std::path::{Path, PathBuf};

use super::claude::BASH_TOOL_NAME;
use super::path_rules::PathFolders;
use super::user_rules::UserRules;
use crate::cmd::init::DetectionEnv;
use crate::cmd::search::gitdir::{resolve_common_dir, resolve_git_dir};
use crate::cmd::session::AgentKind;

/// The most files read from `managed-settings.d`.
const MAX_MANAGED_FILES: usize = 64;

#[cfg(target_os = "macos")]
const MANAGED_DIR: &str = "/Library/Application Support/ClaudeCode";
#[cfg(windows)]
const MANAGED_DIR: &str = r"C:\Program Files\ClaudeCode";
#[cfg(not(any(target_os = "macos", windows)))]
const MANAGED_DIR: &str = "/etc/claude-code";

const PROJECT_FILE: &str = ".claude/settings.json";
const LOCAL_FILE: &str = ".claude/settings.local.json";

/// The folder that holds the macOS configuration profiles.
const PROFILE_DIR: &str = "/Library/Managed Preferences";
const PROFILE_FILE: &str = "com.anthropic.claudecode.plist";

/// Test builds read the managed files from this folder, so the rules of the
/// machine that runs the tests have no effect. Release builds ignore it.
const TEST_MANAGED_DIR_VAR: &str = "SKIM_TEST_MANAGED_DIR";

/// The files and folders that can hold rules for one hook call.
#[derive(Debug)]
pub(super) struct RulePlaces {
    /// `None` when the config folder cannot be resolved.
    config_dir: Option<PathBuf>,
    /// The folder that the session started in, also with its links resolved.
    start: Vec<PathBuf>,
    /// The folder that the command runs in, `None` when it is not known.
    cwd: Option<PathBuf>,
    home: Option<PathBuf>,
    managed_dir: PathBuf,
    profiles: Vec<PathBuf>,
}

impl RulePlaces {
    /// Read the environment once. `cwd` is the folder of the command.
    pub(super) fn from_process(cwd: Option<&Path>) -> Self {
        let env = DetectionEnv::from_process();
        let test_dir = cfg!(debug_assertions)
            .then(|| std::env::var_os(TEST_MANAGED_DIR_VAR))
            .flatten()
            .map(PathBuf::from);
        let project = std::env::var_os("CLAUDE_PROJECT_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from);
        let resolved = project.as_ref().and_then(|dir| dir.canonicalize().ok());
        let user = env.home_dir.as_deref().and_then(Path::file_name);
        let profile_dir = test_dir.as_deref().unwrap_or(Path::new(PROFILE_DIR));
        let is_start_known = project.is_some();
        Self {
            config_dir: env.resolve(AgentKind::ClaudeCode, false).ok(),
            start: [project, resolved]
                .into_iter()
                .chain([cwd.map(Path::to_path_buf).filter(|_| !is_start_known)])
                .flatten()
                .collect(),
            cwd: cwd.map(Path::to_path_buf),
            profiles: std::iter::once(profile_dir.join(PROFILE_FILE))
                .chain(user.map(|user| profile_dir.join(user).join(PROFILE_FILE)))
                .collect(),
            managed_dir: test_dir.unwrap_or_else(|| PathBuf::from(MANAGED_DIR)),
            home: env.home_dir,
        }
    }

    /// Read the rules of every place. A place that cannot be read makes the
    /// rules unknown.
    pub(super) fn read(&self) -> UserRules {
        let mut rules = UserRules::default();
        match &self.config_dir {
            Some(dir) => rules.add_settings_file(&dir.join("settings.json"), BASH_TOOL_NAME),
            None => {
                rules.mark_unknown(Path::new(DetectionEnv::override_var(AgentKind::ClaudeCode)))
            }
        }
        if self.cwd.is_none() {
            rules.mark_unknown(Path::new("cwd"));
        }
        rules.set_folders(PathFolders {
            cwd: self.cwd.clone(),
            home: self.home.clone(),
            sources: self
                .start
                .iter()
                .chain(&self.cwd)
                .chain(&self.config_dir)
                .cloned()
                .collect(),
        });
        let (read, possible) = self.project_files();
        for file in &read {
            rules.add_settings_file(file, BASH_TOOL_NAME);
        }
        for file in possible.iter().filter(|file| !read.contains(file)) {
            rules.add_possible_settings_file(file, BASH_TOOL_NAME);
        }
        self.add_managed(&mut rules);
        rules
    }

    /// The project and local settings files: the ones that the host reads, and
    /// the ones that it possibly reads.
    ///
    /// The host takes the project file from the start folder and the local file
    /// from the repository root. In some cases it takes the local file from the
    /// start folder, and a session can move to the folder of the command.
    fn project_files(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let (mut read, mut possible) = (Vec::new(), Vec::new());
        for folder in &self.start {
            read.push(folder.join(PROJECT_FILE));
            read.extend(local_files(folder));
        }
        for folder in self.start.iter().chain(&self.cwd) {
            possible.push(folder.join(PROJECT_FILE));
            possible.push(folder.join(LOCAL_FILE));
            possible.extend(local_files(folder));
        }
        (read, possible)
    }

    fn add_managed(&self, rules: &mut UserRules) {
        rules.add_settings_file(
            &self.managed_dir.join("managed-settings.json"),
            BASH_TOOL_NAME,
        );
        let drop_in = self.managed_dir.join("managed-settings.d");
        match drop_in_files(&drop_in) {
            Ok(files) if files.len() <= MAX_MANAGED_FILES => {
                for file in files {
                    rules.add_settings_file(&file, BASH_TOOL_NAME);
                }
            }
            _ => rules.mark_unknown(&drop_in),
        }
        // A profile is a binary plist. skim has no reader for it, so its rules
        // are not known.
        for profile in &self.profiles {
            if !matches!(profile.try_exists(), Ok(false)) {
                rules.mark_unknown(profile);
            }
        }
    }
}

/// The JSON files of `dir`, at most one above the bound. An absent folder has
/// none.
fn drop_in_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    entries
        .map(|entry| entry.map(|entry| entry.path()))
        .filter(|path| {
            path.as_ref().map_or(true, |path| {
                path.extension().is_some_and(|ext| ext == "json")
            })
        })
        .take(MAX_MANAGED_FILES + 1)
        .collect()
}

/// The local settings file of the repository that holds `folder`, and the one of
/// the main checkout for a linked worktree. Outside a repository, the file of
/// `folder`.
fn local_files(folder: &Path) -> Vec<PathBuf> {
    let root = folder
        .ancestors()
        .find(|dir| dir.join(".git").symlink_metadata().is_ok());
    let main = root
        .and_then(resolve_git_dir)
        .and_then(|git_dir| resolve_common_dir(&git_dir));
    [root.unwrap_or(folder)]
        .into_iter()
        .chain(main.as_deref().and_then(Path::parent))
        .map(|dir| dir.join(LOCAL_FILE))
        .collect()
}

#[cfg(test)]
#[path = "claude_rules_tests.rs"]
mod tests;
