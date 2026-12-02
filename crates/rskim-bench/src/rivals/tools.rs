//! Closed release pins and the private copies that arm commands may execute.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use rskim_research::clone::output_with_timeout_capped;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::sandbox::{ArmEnvironment, RivalSandbox, private_temp_builder};

const PIN_TEXT: &str = include_str!("../../scoreboard/rivals/tools.toml");
const PIN_BYTES: usize = 16 * 1024;
const MAX_PIN_PATH: usize = 240;
const MAX_VERSION_LINE: usize = 128;
const MAX_BINARY_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolArm {
    Rg,
    AstGrep,
    Probe,
    Fff,
}

impl ToolArm {
    pub const ALL: [Self; 4] = [Self::Rg, Self::AstGrep, Self::Probe, Self::Fff];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Rg => "rg",
            Self::AstGrep => "ast-grep",
            Self::Probe => "probe",
            Self::Fff => "fff",
        }
    }

    fn release_prefix(self) -> &'static str {
        match self {
            Self::Rg => "https://github.com/BurntSushi/ripgrep/releases/download/",
            Self::AstGrep => "https://github.com/ast-grep/ast-grep/releases/download/",
            Self::Probe => "https://github.com/probelabs/probe/releases/download/",
            Self::Fff => "https://github.com/dmtrKovalenko/fff/releases/download/",
        }
    }

    fn environment(self) -> ArmEnvironment {
        match self {
            Self::Probe => ArmEnvironment::Probe,
            Self::Rg | Self::AstGrep | Self::Fff => ArmEnvironment::Rival,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    LinuxX86_64,
    MacosAarch64,
}

impl Platform {
    pub fn current() -> Result<Self> {
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Ok(Self::LinuxX86_64)
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Ok(Self::MacosAarch64)
        } else {
            anyhow::bail!("unsupported platform; use linux-x86_64 or macos-aarch64")
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveKind {
    TarGz,
    Zip,
    Bare,
}

/// The closed schema requires both platforms for every pinned tool.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPins {
    rg: Platforms<RawPin>,
    #[serde(rename = "ast-grep")]
    ast_grep: Platforms<RawPin>,
    probe: Platforms<RawPin>,
    fff: Platforms<RawPin>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Platforms<T> {
    #[serde(rename = "linux-x86_64")]
    linux: T,
    #[serde(rename = "macos-aarch64")]
    macos: T,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPin {
    url: String,
    archive_sha256: String,
    member: String,
    binary_sha256: String,
    version_line: String,
    licence: String,
}

pub struct ToolPins {
    rg: Platforms<ToolPin>,
    ast_grep: Platforms<ToolPin>,
    probe: Platforms<ToolPin>,
    fff: Platforms<ToolPin>,
}

impl ToolPins {
    /// Load the pins from this build. The CLI accepts no alternate pin file.
    pub fn load() -> Result<Self> {
        Self::parse(PIN_TEXT)
    }

    pub(super) fn parse(input: &str) -> Result<Self> {
        ensure!(input.len() <= PIN_BYTES, "pin file exceeds size cap");
        let raw: RawPins = toml::from_str(input)?;
        let platform_pins = |arm, pins: Platforms<RawPin>| -> Result<_> {
            Ok(Platforms {
                linux: ToolPin::parse(arm, pins.linux)?,
                macos: ToolPin::parse(arm, pins.macos)?,
            })
        };
        Ok(Self {
            rg: platform_pins(ToolArm::Rg, raw.rg)?,
            ast_grep: platform_pins(ToolArm::AstGrep, raw.ast_grep)?,
            probe: platform_pins(ToolArm::Probe, raw.probe)?,
            fff: platform_pins(ToolArm::Fff, raw.fff)?,
        })
    }

    pub fn pin(&self, arm: ToolArm, platform: Platform) -> &ToolPin {
        let pins = match arm {
            ToolArm::Rg => &self.rg,
            ToolArm::AstGrep => &self.ast_grep,
            ToolArm::Probe => &self.probe,
            ToolArm::Fff => &self.fff,
        };
        match platform {
            Platform::LinuxX86_64 => &pins.linux,
            Platform::MacosAarch64 => &pins.macos,
        }
    }
}

pub struct ToolPin {
    arm: ToolArm,
    kind: ArchiveKind,
    url: String,
    archive_hash: String,
    binary_hash: String,
    member: String,
    version_line: String,
    licence: String,
}

impl ToolPin {
    fn parse(arm: ToolArm, raw: RawPin) -> Result<Self> {
        ensure!(raw.url.starts_with("https://"), "URL must use HTTPS");
        let asset = raw
            .url
            .strip_prefix(arm.release_prefix())
            .context("URL outside arm release prefix")?;
        let (_, name) = asset
            .split_once('/')
            .filter(|(tag, name)| {
                asset.len() <= MAX_PIN_PATH && literal_component(tag) && literal_component(name)
            })
            .context("invalid release asset path")?;
        let kind = if name.ends_with(".tar.gz") {
            ArchiveKind::TarGz
        } else if name.ends_with(".zip") {
            ArchiveKind::Zip
        } else if arm == ToolArm::Fff {
            ArchiveKind::Bare
        } else {
            anyhow::bail!("unsupported archive suffix")
        };
        ensure!(valid_hash(&raw.archive_sha256), "invalid archive SHA-256");
        ensure!(valid_hash(&raw.binary_sha256), "invalid binary SHA-256");
        ensure!(
            raw.member.len() <= MAX_PIN_PATH && raw.member.split('/').all(literal_component),
            "invalid member path"
        );
        if kind == ArchiveKind::Bare {
            ensure!(raw.member == name, "bare member must match the asset name");
            ensure!(
                raw.archive_sha256 == raw.binary_sha256,
                "bare asset hashes must match"
            );
        }
        ensure!(bounded_text(&raw.version_line), "invalid version line");
        ensure!(bounded_text(&raw.licence), "invalid licence");
        Ok(Self {
            arm,
            kind,
            url: raw.url,
            archive_hash: raw.archive_sha256,
            binary_hash: raw.binary_sha256,
            member: raw.member,
            version_line: raw.version_line,
            licence: raw.licence,
        })
    }

    pub fn arm(&self) -> ToolArm {
        self.arm
    }
    pub fn kind(&self) -> ArchiveKind {
        self.kind
    }
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn archive_hash(&self) -> &str {
        &self.archive_hash
    }
    pub fn binary_hash(&self) -> &str {
        &self.binary_hash
    }
    pub fn member(&self) -> &str {
        &self.member
    }
    pub fn version_line(&self) -> &str {
        &self.version_line
    }
    pub fn licence(&self) -> &str {
        &self.licence
    }

    /// Verify a private copy before its first execution. Do not search PATH or download.
    pub fn verify<'a>(
        &self,
        install_dir: &Path,
        sandbox: &'a RivalSandbox,
        clone_root: &Path,
    ) -> Result<VerifiedTool<'a>> {
        let name = self.arm.name();
        let directory = copy_binary(&install_dir.join(name).join(name), name, sandbox)?;
        check_hash(
            &directory.path().join(name),
            MAX_BINARY_BYTES,
            &self.binary_hash,
            "binary SHA-256",
        )?;
        let verified = VerifiedTool {
            arm: self.arm,
            directory,
            sandbox,
        };
        let mut cmd = verified.command(clone_root)?;
        cmd.arg("--version");
        let stdout = capture(cmd, "arm --version", 10, 64 * 1024)?;
        let first_line = stdout.split(|byte| *byte == b'\n').next();
        ensure!(
            first_line == Some(self.version_line.as_bytes()),
            "version line mismatch"
        );
        Ok(verified)
    }
}

/// Owns the copy and borrows its environment. Keep it alive while commands run.
pub struct VerifiedTool<'a> {
    arm: ToolArm,
    directory: tempfile::TempDir,
    sandbox: &'a RivalSandbox,
}

impl VerifiedTool<'_> {
    pub(super) fn arm(&self) -> ToolArm {
        self.arm
    }

    pub(super) fn trial_config(&self) -> Result<PathBuf> {
        match self.arm {
            ToolArm::AstGrep => self.sandbox.checked_ast_grep_config(),
            ToolArm::Rg | ToolArm::Probe | ToolArm::Fff => Ok(PathBuf::new()),
        }
    }

    pub fn command(&self, clone_root: &Path) -> Result<Command> {
        self.sandbox.command(
            &self.directory.path().join(self.arm.name()),
            clone_root,
            self.arm.environment(),
        )
    }
}

/// The unpinned skim binary has the same copy-before-exec boundary as the pins.
pub struct VerifiedSkim<'a> {
    directory: tempfile::TempDir,
    sandbox: &'a RivalSandbox,
    sha256: String,
    version: String,
}

impl<'a> VerifiedSkim<'a> {
    pub fn verify(source: &Path, sandbox: &'a RivalSandbox, clone_root: &Path) -> Result<Self> {
        let directory = copy_binary(source, "skim", sandbox)?;
        let path = directory.path().join("skim");
        let sha256 = binary_hash(&path, MAX_BINARY_BYTES)?;
        let mut cmd = sandbox.command(&path, clone_root, ArmEnvironment::Skim)?;
        cmd.arg("--version");
        let stdout = capture(cmd, "skim --version", 10, 64 * 1024)?;
        let text = std::str::from_utf8(&stdout).context("invalid skim version text")?;
        let version = text.strip_suffix('\n').unwrap_or(text);
        ensure!(
            version.starts_with("skim ") && bounded_text(version) && !version.contains('/'),
            "invalid skim version text"
        );
        Ok(Self {
            directory,
            sandbox,
            sha256,
            version: version.to_owned(),
        })
    }

    #[must_use]
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    pub(super) fn command(&self, clone_root: &Path) -> Result<Command> {
        self.sandbox.command(
            &self.directory.path().join("skim"),
            clone_root,
            ArmEnvironment::Skim,
        )
    }
}

fn copy_binary(source: &Path, name: &str, sandbox: &RivalSandbox) -> Result<tempfile::TempDir> {
    let mut source = open_regular(source, MAX_BINARY_BYTES)
        .context("arm binary missing or not a bounded regular file")?;
    let directory = private_temp_builder().tempdir_in(sandbox.root())?;
    let mut copy = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.path().join(name))?;
    let size = io::copy(&mut (&mut source).take(MAX_BINARY_BYTES + 1), &mut copy)?;
    ensure!(size <= MAX_BINARY_BYTES, "arm binary exceeds size cap");
    copy.set_permissions(fs::Permissions::from_mode(0o500))?;
    Ok(directory)
}

fn literal_component(text: &str) -> bool {
    text.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
}

fn valid_hash(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn bounded_text(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_VERSION_LINE
        && text.trim() == text
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ._+-():/".contains(&b))
}

pub(super) fn open_regular(path: &Path, cap: u64) -> Result<File> {
    let before = path.symlink_metadata()?;
    ensure!(before.is_file(), "expected regular file");
    let file = File::open(path)?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file() && before.dev() == opened.dev() && before.ino() == opened.ino(),
        "file replaced"
    );
    ensure!(opened.len() <= cap, "file exceeds size cap");
    Ok(file)
}

fn binary_hash(path: &Path, cap: u64) -> Result<String> {
    let mut digest = Sha256::new();
    let size = io::copy(&mut open_regular(path, cap)?.take(cap + 1), &mut digest)?;
    ensure!(size <= cap, "file exceeds size cap");
    Ok(format!("{:x}", digest.finalize()))
}

pub(super) fn check_hash(path: &Path, cap: u64, expected: &str, label: &str) -> Result<()> {
    ensure!(binary_hash(path, cap)? == expected, "{label} mismatch");
    Ok(())
}

pub(super) fn capture(
    mut cmd: Command,
    label: &str,
    timeout: u64,
    limit: usize,
) -> Result<Vec<u8>> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = output_with_timeout_capped(cmd, label, timeout, limit)?;
    ensure!(output.cap_hit.is_none(), "{label}: output cap");
    if let Some(code) = output.status.code() {
        ensure!(code == 0, "{label}: exit {code}");
    } else {
        anyhow::bail!("{label}: signal");
    }
    Ok(output.stdout)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
