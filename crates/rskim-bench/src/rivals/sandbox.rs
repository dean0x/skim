//! Isolated arm commands and the corpus guard.

#[cfg(unix)]
mod clone_guard;

#[cfg(unix)]
pub use clone_guard::{CloneGuard, DEFAULT_CORPUS_DIR};

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(unix)]
use std::{io::Read, os::unix::fs::OpenOptionsExt};

use crate::scoreboard::runner::SkimSandbox;

const SYSTEM_PATH: &str = "/usr/bin:/bin";
const AST_GREP_CONFIG_NAME: &str = "ast-grep.yml";
pub(super) const AST_GREP_CONFIG: &[u8] = b"ruleDirs: []\n";
const DIRECTORIES: [(&str, &str); 6] = [
    ("HOME", "home"),
    ("TMPDIR", "tmp"),
    ("XDG_CONFIG_HOME", "config"),
    ("XDG_CACHE_HOME", "cache"),
    ("XDG_DATA_HOME", "data"),
    ("XDG_STATE_HOME", "state"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmEnvironment {
    Rival,
    Probe,
    Skim,
}

/// Private per-run directories. The sandbox must outlive its commands.
pub struct RivalSandbox {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

pub(super) fn private_temp_builder() -> tempfile::Builder<'static, 'static> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    builder.prefix("rivals");
    builder
}

impl RivalSandbox {
    pub fn new() -> anyhow::Result<Self> {
        let temp = private_temp_builder().tempdir()?;
        let root = temp.path().canonicalize()?;
        for (_, name) in DIRECTORIES {
            std::fs::create_dir(root.join(name))?;
        }
        let mut config = OpenOptions::new();
        config.write(true).create_new(true);
        #[cfg(unix)]
        config.mode(0o400);
        config
            .open(root.join(AST_GREP_CONFIG_NAME))?
            .write_all(AST_GREP_CONFIG)?;
        Ok(Self { _temp: temp, root })
    }

    /// Confirm that the trial uses the same config bytes as its template hash.
    #[cfg(unix)]
    pub(super) fn checked_ast_grep_config(&self) -> anyhow::Result<PathBuf> {
        use anyhow::{Context, ensure};

        let path = self.root.join(AST_GREP_CONFIG_NAME);
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .context("ast-grep config changed")?;
        ensure!(
            file.metadata()
                .context("ast-grep config changed")?
                .is_file(),
            "ast-grep config changed"
        );
        let mut bytes = [0; AST_GREP_CONFIG.len()];
        file.read_exact(&mut bytes)
            .context("ast-grep config changed")?;
        let extra = file.read(&mut [0]).context("ast-grep config changed")?;
        ensure!(
            bytes == AST_GREP_CONFIG && extra == 0,
            "ast-grep config changed"
        );
        Ok(path)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn command(
        &self,
        program: &Path,
        clone_root: &Path,
        arm: ArmEnvironment,
    ) -> anyhow::Result<Command> {
        anyhow::ensure!(program.is_absolute(), "arm binary path must be absolute");
        let mut cmd = Command::new(program);
        self.apply(&mut cmd, clone_root, arm);
        Ok(cmd)
    }

    fn apply(&self, cmd: &mut Command, clone_root: &Path, arm: ArmEnvironment) {
        cmd.env_clear()
            .env("PATH", SYSTEM_PATH)
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .current_dir(clone_root);
        for (key, name) in DIRECTORIES {
            cmd.env(key, self.root.join(name));
        }
        match arm {
            ArmEnvironment::Rival => {}
            ArmEnvironment::Probe => {
                cmd.env("PROBE_SKIP_PROJECT_CONFIG", "1");
            }
            ArmEnvironment::Skim => {
                SkimSandbox::new(self.root.join("home")).apply(cmd);
                // SkimSandbox clears inherited XDG config. Use our private path instead.
                cmd.env("XDG_CONFIG_HOME", self.root.join("config"));
            }
        }
    }

    #[cfg(unix)]
    pub(super) fn git_command(&self) -> Command {
        use crate::scoreboard::universe::GitIsolation;

        let mut cmd = Command::new("/usr/bin/git");
        cmd.env_clear()
            .env("PATH", SYSTEM_PATH)
            .env("LC_ALL", "C")
            .env("TMPDIR", self.root.join("tmp"))
            .env("GIT_TEMPLATE_DIR", "")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .stdin(Stdio::null())
            .current_dir(&self.root);
        GitIsolation::new(self.root.join("home")).apply(&mut cmd);
        // Use only clone and command defaults, even when an arm sets Git preferences.
        cmd.env("GIT_CONFIG_GLOBAL", "/dev/null");
        cmd
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rskim_research::clone::output_with_timeout_capped;
    use std::{collections::BTreeMap, process::Stdio};

    #[test]
    fn ast_grep_config_starts_read_only() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;

        let sandbox = RivalSandbox::new()?;
        let mode = sandbox
            .root()
            .join("ast-grep.yml")
            .metadata()?
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o400);
        Ok(())
    }

    #[test]
    fn arm_environments_have_only_the_exact_names_and_values() {
        let sandbox = RivalSandbox::new().unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            sandbox.root().metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
        let clone = tempfile::tempdir().unwrap();
        for (arm, extra) in [
            (ArmEnvironment::Rival, &[][..]),
            (ArmEnvironment::Probe, &["PROBE_SKIP_PROJECT_CONFIG"][..]),
            (
                ArmEnvironment::Skim,
                &[
                    "CLAUDE_CONFIG_DIR",
                    "CODEX_HOME",
                    "COPILOT_CONFIG_DIR",
                    "CRUSH_CONFIG_DIR",
                    "GEMINI_CONFIG_DIR",
                    "SKIM_CACHE_DIR",
                    "SKIM_DISABLE_ANALYTICS",
                    "SKIM_WRAPPERS_DIR",
                ][..],
            ),
        ] {
            let mut cmd = Command::new("/usr/bin/printenv");
            cmd.env("RIVALS_TEST_SENTINEL", "test-only");
            sandbox.apply(&mut cmd, clone.path(), arm);
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
            let output = output_with_timeout_capped(cmd, "test arm env", 5, 16384).unwrap();
            assert!(output.status.success());
            assert!(output.cap_hit.is_none());
            let stdout = String::from_utf8(output.stdout).unwrap();
            let actual: BTreeMap<_, _> = stdout
                .lines()
                .map(|line| line.split_once('=').unwrap())
                .collect();
            let mut names = vec![
                "PATH",
                "HOME",
                "TMPDIR",
                "XDG_CONFIG_HOME",
                "XDG_CACHE_HOME",
                "XDG_DATA_HOME",
                "XDG_STATE_HOME",
                "NO_COLOR",
                "GIT_CONFIG_NOSYSTEM",
                "LC_ALL",
            ];
            names.extend_from_slice(extra);
            names.sort_unstable();
            assert_eq!(actual.keys().copied().collect::<Vec<_>>(), names, "{arm:?}");
            for (name, value) in [
                ("PATH", "/usr/bin:/bin"),
                ("LC_ALL", "C"),
                ("NO_COLOR", "1"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
            ] {
                assert_eq!(actual[name], value);
            }
            if arm == ArmEnvironment::Probe {
                assert_eq!(actual["PROBE_SKIP_PROJECT_CONFIG"], "1");
            }
            for name in [
                "HOME",
                "TMPDIR",
                "XDG_CONFIG_HOME",
                "XDG_CACHE_HOME",
                "XDG_DATA_HOME",
                "XDG_STATE_HOME",
            ] {
                let path = Path::new(actual[name]);
                assert!(path.starts_with(sandbox.root()) && path.is_dir(), "{name}");
            }
        }
    }

    #[test]
    fn command_has_null_stdin_and_the_clone_cwd() {
        let sandbox = RivalSandbox::new().unwrap();
        let clone = tempfile::tempdir().unwrap();
        let root = clone.path().canonicalize().unwrap();
        let mut cmd = sandbox
            .command(Path::new("/bin/sh"), &root, ArmEnvironment::Rival)
            .unwrap();
        cmd.args(["-c", "test -c /dev/stdin && /bin/pwd -P"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = output_with_timeout_capped(cmd, "test arm stdin and cwd", 5, 16384).unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stdout).unwrap().trim_end(),
            root.to_str().unwrap()
        );
    }

    #[test]
    fn git_command_ignores_global_config_in_arm_home() {
        let sandbox = RivalSandbox::new().unwrap();
        let home = sandbox.root().join("home");
        let xdg_git = home.join(".config/git");
        std::fs::create_dir_all(&xdg_git).unwrap();
        std::fs::write(xdg_git.join("config"), "[rivals]\narm = xdg\n").unwrap();
        std::fs::write(home.join(".gitconfig"), "[rivals]\narm = home\n").unwrap();

        let mut cmd = sandbox.git_command();
        cmd.args(["config", "--get-all", "rivals.arm"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let output = output_with_timeout_capped(cmd, "test Git config", 5, 16384).unwrap();

        assert!(output.cap_hit.is_none());
        assert_eq!(String::from_utf8(output.stdout).unwrap(), "");
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    }

    #[test]
    fn command_refuses_path_lookup() {
        let sandbox = RivalSandbox::new().unwrap();
        assert!(
            sandbox
                .command(Path::new("rg"), Path::new("/"), ArmEnvironment::Rival)
                .is_err()
        );
    }
}
