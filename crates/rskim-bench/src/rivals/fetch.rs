//! Fetch and install exactly the pinned member of each release archive.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};

use super::sandbox::private_temp_builder;
use super::tools::{
    ArchiveKind, Platform, ToolArm, ToolPin, ToolPins, capture, check_hash, open_regular,
};

const ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
const BINARY_BYTES: u64 = 128 * 1024 * 1024;
const DOWNLOAD_SECS: u64 = 120;
const ARCHIVE_TOOL_SECS: u64 = 30;
const OUTPUT_BYTES: usize = 256 * 1024;
const FETCH_TOOL_ENV: [(&str, &str); 3] = [
    ("PATH", "/usr/bin:/bin"),
    ("HOME", "home"),
    ("TMPDIR", "tmp"),
];

#[derive(Clone, Copy)]
struct ToolPaths<'a> {
    curl: &'a str,
    tar: &'a str,
    unzip: &'a str,
}

const SYSTEM_TOOLS: ToolPaths<'static> = ToolPaths {
    curl: "/usr/bin/curl",
    tar: "/usr/bin/tar",
    unzip: "/usr/bin/unzip",
};

struct FetchSandbox {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl FetchSandbox {
    fn new() -> Result<Self> {
        let dir = private_temp_builder().tempdir()?;
        let root = dir.path().canonicalize()?;
        private_dir(&root.join("home"))?;
        private_dir(&root.join("tmp"))?;
        Ok(Self { _dir: dir, root })
    }

    fn command(&self, path: &str) -> Command {
        let mut cmd = Command::new(path);
        cmd.env_clear().current_dir(&self.root).stdin(Stdio::null());
        for (name, value) in FETCH_TOOL_ENV {
            let value = if name == "PATH" {
                PathBuf::from(value)
            } else {
                self.root.join(value)
            };
            cmd.env(name, value);
        }
        cmd
    }

    fn download(&self, path: &str, url: &str, archive: &Path) -> Result<Vec<u8>> {
        let mut cmd = self.command(path);
        cmd.args([
            "-q",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--tlsv1.2",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--max-redirs",
            "5",
            "--max-filesize",
        ])
        .arg(ARCHIVE_BYTES.to_string())
        .arg("--max-time")
        .arg(DOWNLOAD_SECS.to_string())
        .arg("--output")
        .arg(archive)
        .arg("--url")
        .arg(url);
        capture(cmd, "curl download", DOWNLOAD_SECS + 5, OUTPUT_BYTES)
    }
}

struct MemberPin<'a> {
    kind: ArchiveKind,
    name: &'a str,
    archive_hash: &'a str,
    binary_hash: &'a str,
}

impl<'a> From<&'a ToolPin> for MemberPin<'a> {
    fn from(pin: &'a ToolPin) -> Self {
        Self {
            kind: pin.kind(),
            name: pin.member(),
            archive_hash: pin.archive_hash(),
            binary_hash: pin.binary_hash(),
        }
    }
}

struct PreparedBinary {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

/// Use only the embedded pins and the system tools at fixed paths.
/// Prepare every binary before the first install, so a download failure leaves no arm behind.
pub fn fetch(out: &Path) -> Result<()> {
    let platform = Platform::current()?;
    let pins = ToolPins::load()?;
    let sandbox = FetchSandbox::new()?;
    install_all(out, |arm| {
        let pin = pins.pin(arm, platform);
        let archive = sandbox
            .root
            .join("tmp")
            .join(format!("{}.archive", arm.name()));
        sandbox.download(SYSTEM_TOOLS.curl, pin.url(), &archive)?;
        prepare_binary(&sandbox, SYSTEM_TOOLS, &archive, &pin.into())
    })
}

fn install_all(
    out: &Path,
    mut prepare: impl FnMut(ToolArm) -> Result<PreparedBinary>,
) -> Result<()> {
    let out = prepare_output(out)?;
    let mut prepared = Vec::with_capacity(ToolArm::ALL.len());
    for arm in ToolArm::ALL {
        let binary = prepare(arm).with_context(|| format!("{} fetch failed", arm.name()))?;
        prepared.push((arm, binary));
    }
    for (arm, binary) in prepared {
        publish(&out, arm, &binary)?;
    }
    Ok(())
}

fn private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

fn prepare_output(requested: &Path) -> Result<PathBuf> {
    // Remove trailing separators and dot components before testing the last entry.
    let path: PathBuf = requested.components().collect();
    match private_dir(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            ensure!(
                path.symlink_metadata()?.is_dir(),
                "output path is not a real directory"
            );
            ensure!(
                fs::read_dir(&path)?.next().is_none(),
                "output directory is not empty"
            );
        }
        Err(e) => return Err(e).context("cannot create output directory"),
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

fn prepare_binary(
    sandbox: &FetchSandbox,
    tools: ToolPaths<'_>,
    archive: &Path,
    pin: &MemberPin<'_>,
) -> Result<PreparedBinary> {
    check_hash(archive, ARCHIVE_BYTES, pin.archive_hash, "archive SHA-256")?;
    let (tool, name, list_flag) = match pin.kind {
        ArchiveKind::TarGz => (tools.tar, "tar", "-tzf"),
        ArchiveKind::Zip => (tools.unzip, "unzip", "-Z1"),
    };
    let mut listing = sandbox.command(tool);
    listing.arg(list_flag).arg(archive);
    let listing = run_archive_tool(listing, name, "cannot list archive")?;
    check_listing(&listing, pin.name)?;

    let dir = private_temp_builder().tempdir_in(&sandbox.root)?;
    let mut extract = sandbox.command(tool);
    match pin.kind {
        ArchiveKind::TarGz => extract
            .arg("-xzf")
            .arg(archive)
            .arg("-C")
            .arg(dir.path())
            .args([
                "--no-same-owner",
                "--no-same-permissions",
                "--no-recursion",
                "--",
                pin.name,
            ]),
        ArchiveKind::Zip => extract
            .arg("-qq")
            .arg(archive)
            .arg(pin.name)
            .arg("-d")
            .arg(dir.path()),
    };
    run_archive_tool(extract, name, "cannot extract member")?;
    let path = check_extracted(dir.path(), pin.name)?;
    check_hash(&path, BINARY_BYTES, pin.binary_hash, "binary SHA-256")?;
    Ok(PreparedBinary { _dir: dir, path })
}

fn run_archive_tool(cmd: Command, name: &str, label: &str) -> Result<Vec<u8>> {
    capture(cmd, label, ARCHIVE_TOOL_SECS, OUTPUT_BYTES).map_err(|e| {
        if e.downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            e.context(format!("install the system {name} tool at /usr/bin/{name}"))
        } else {
            e
        }
    })
}

fn check_listing(listing: &[u8], member: &str) -> Result<()> {
    let listing = std::str::from_utf8(listing).context("archive listing is not UTF-8")?;
    let mut matches = 0;
    // The capped byte buffer bounds the scan. Reject ambiguous names rather
    // than relying on tar or unzip to normalize or quote them the same way.
    for entry in listing.split_terminator('\n') {
        let path = entry.strip_suffix('/').unwrap_or(entry);
        ensure!(
            !path.starts_with('/')
                && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
                && !entry.bytes().any(|b| b == b'\\' || b.is_ascii_control()),
            "unsafe archive entry"
        );
        matches += usize::from(entry == member);
    }
    ensure!(matches == 1, "member is not listed exactly once");
    Ok(())
}

fn check_extracted(root: &Path, member: &str) -> Result<PathBuf> {
    let mut path = root.to_owned();
    let mut parts = member.split('/').peekable();
    // Walk only the exact expected chain. Inspect at most two entries per folder.
    while let Some(part) = parts.next() {
        let mut entries = fs::read_dir(&path)?;
        let entry = entries
            .next()
            .transpose()?
            .context("expected extracted member")?;
        ensure!(
            entry.file_name() == part && entries.next().is_none(),
            "unexpected extracted entry"
        );
        path.push(part);
        let meta = path.symlink_metadata()?;
        if parts.peek().is_some() {
            ensure!(
                meta.is_dir(),
                "extracted member parent is not a real directory"
            );
        } else {
            ensure!(meta.is_file(), "member is not a regular file");
            ensure!(meta.nlink() == 1, "member has multiple links");
        }
    }
    Ok(path)
}

fn publish(out: &Path, arm: ToolArm, binary: &PreparedBinary) -> Result<()> {
    let name = arm.name();
    let dir = out.join(name);
    private_dir(&dir)?;
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(dir.join(name))?;
    let source = open_regular(&binary.path, BINARY_BYTES)?;
    let size = io::copy(&mut source.take(BINARY_BYTES + 1), &mut target)?;
    ensure!(size <= BINARY_BYTES, "member exceeds binary size cap");
    target.set_permissions(fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// Offline test seams. The CLI cannot select these paths or test pins.
#[cfg(feature = "test-utils")]
pub mod test_support {
    use super::*;

    pub struct LocalArchive<'a> {
        pub path: &'a Path,
        pub arm: ToolArm,
        pub kind: ArchiveKind,
        pub member: &'a str,
        pub archive_hash: String,
        pub binary_hash: String,
    }

    impl LocalArchive<'_> {
        pub fn install(&self, out: &Path) -> Result<()> {
            self.install_with_paths(out, SYSTEM_TOOLS)
        }

        pub fn install_with_tool(&self, out: &Path, tool: &Path) -> Result<()> {
            let tool = tool.to_str().context("invalid fixture tool path")?;
            self.install_with_paths(
                out,
                ToolPaths {
                    tar: tool,
                    unzip: tool,
                    ..SYSTEM_TOOLS
                },
            )
        }

        fn install_with_paths(&self, out: &Path, paths: ToolPaths<'_>) -> Result<()> {
            let sandbox = FetchSandbox::new()?;
            let out = prepare_output(out)?;
            let binary = self.prepare(&sandbox, paths)?;
            publish(&out, self.arm, &binary)
        }

        fn prepare(&self, sandbox: &FetchSandbox, paths: ToolPaths<'_>) -> Result<PreparedBinary> {
            let pin = MemberPin {
                kind: self.kind,
                name: self.member,
                archive_hash: &self.archive_hash,
                binary_hash: &self.binary_hash,
            };
            prepare_binary(sandbox, paths, self.path, &pin)
        }
    }

    pub fn install_batch(out: &Path, archives: &[LocalArchive<'_>]) -> Result<()> {
        let sandbox = FetchSandbox::new()?;
        install_all(out, |arm| {
            archives
                .iter()
                .find(|archive| archive.arm == arm)
                .context("arm archive missing")?
                .prepare(&sandbox, SYSTEM_TOOLS)
        })
    }

    pub fn system_tool_paths() -> [&'static str; 3] {
        [SYSTEM_TOOLS.curl, SYSTEM_TOOLS.tar, SYSTEM_TOOLS.unzip]
    }

    pub fn environment_probe(tool: &Path) -> Result<Vec<u8>> {
        let sandbox = FetchSandbox::new()?;
        let command = sandbox.command(tool.to_str().context("invalid fixture tool path")?);
        capture(
            command,
            "fetch environment",
            ARCHIVE_TOOL_SECS,
            OUTPUT_BYTES,
        )
    }

    pub fn download_probe(tool: &Path, url: &str, archive: &Path) -> Result<Vec<u8>> {
        FetchSandbox::new()?.download(
            tool.to_str().context("invalid fixture tool path")?,
            url,
            archive,
        )
    }
}
