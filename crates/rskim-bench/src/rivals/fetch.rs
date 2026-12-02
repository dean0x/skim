//! Fetch and install the pinned executables from release assets.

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
/// Prepare all binaries before install. On install failure, remove the entries from this run.
pub fn fetch(out: &Path) -> Result<()> {
    let platform = Platform::current()?;
    let pins = ToolPins::load()?;
    fetch_with(out, platform, &pins, SYSTEM_TOOLS)
}

fn fetch_with(out: &Path, platform: Platform, pins: &ToolPins, tools: ToolPaths<'_>) -> Result<()> {
    let sandbox = FetchSandbox::new()?;
    install_all(out, |arm| {
        let pin = pins.pin(arm, platform);
        let archive = sandbox
            .root
            .join("tmp")
            .join(format!("{}.archive", arm.name()));
        sandbox.download(tools.curl, pin.url(), &archive)?;
        prepare_binary(&sandbox, tools, &archive, &pin.into())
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
    publish_all(&out, &prepared)
}

fn private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

fn prepare_output(requested: &Path) -> Result<PathBuf> {
    prepare_output_with(requested, || {})
}

fn prepare_output_with(requested: &Path, before_open: impl FnOnce()) -> Result<PathBuf> {
    // Remove trailing separators and dot components before testing the last entry.
    let path: PathBuf = requested.components().collect();
    let created = match private_dir(&path) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => false,
        Err(e) => return Err(e).context("cannot create output directory"),
    };
    let checked = path.symlink_metadata()?;
    ensure!(checked.is_dir(), "output path is not a real directory");
    if !created {
        ensure!(
            fs::read_dir(&path)?.next().is_none(),
            "output directory is not empty"
        );
    }
    before_open();
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&path)
        .context("cannot open output directory")?;
    let opened = directory.metadata()?;
    ensure!(
        opened.is_dir() && checked.dev() == opened.dev() && checked.ino() == opened.ino(),
        "output directory changed"
    );
    directory.set_permissions(fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

fn prepare_binary(
    sandbox: &FetchSandbox,
    tools: ToolPaths<'_>,
    archive: &Path,
    pin: &MemberPin<'_>,
) -> Result<PreparedBinary> {
    check_hash(archive, ARCHIVE_BYTES, pin.archive_hash, "archive SHA-256")?;
    let dir = private_temp_builder().tempdir_in(&sandbox.root)?;
    stage_member(sandbox, tools, archive, pin, dir.path())?;
    let path = check_extracted(dir.path(), pin.name)?;
    check_hash(&path, BINARY_BYTES, pin.binary_hash, "binary SHA-256")?;
    Ok(PreparedBinary { _dir: dir, path })
}

/// Give a bare asset the same private staging and member checks as an archive.
/// A bare asset does not need an archive tool.
fn stage_member(
    sandbox: &FetchSandbox,
    tools: ToolPaths<'_>,
    archive: &Path,
    pin: &MemberPin<'_>,
    dir: &Path,
) -> Result<()> {
    let list = |tool, name, flag| -> Result<Command> {
        let mut listing = sandbox.command(tool);
        listing.arg(flag).arg(archive);
        let listing = run_archive_tool(listing, name, "cannot list archive")?;
        check_listing(&listing, pin.name)?;
        Ok(sandbox.command(tool))
    };
    match pin.kind {
        ArchiveKind::TarGz => {
            let mut extract = list(tools.tar, "tar", "-tzf")?;
            extract.arg("-xzf").arg(archive).arg("-C").arg(dir).args([
                "--no-same-owner",
                "--no-same-permissions",
                "--no-recursion",
                "--",
                pin.name,
            ]);
            run_archive_tool(extract, "tar", "cannot extract member")?;
        }
        ArchiveKind::Zip => {
            let mut extract = list(tools.unzip, "unzip", "-Z1")?;
            extract
                .arg("-qq")
                .arg(archive)
                .arg(pin.name)
                .arg("-d")
                .arg(dir);
            run_archive_tool(extract, "unzip", "cannot extract member")?;
        }
        ArchiveKind::Bare => {
            fs::rename(archive, dir.join(pin.name)).context("cannot stage bare asset")?
        }
    }
    Ok(())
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

enum CreatedEntry {
    Directory(PathBuf),
    File(PathBuf),
}

impl CreatedEntry {
    fn remove(self) -> Result<()> {
        let (path, result) = match self {
            Self::Directory(path) => {
                let result = fs::remove_dir(&path);
                (path, result)
            }
            Self::File(path) => {
                let result = fs::remove_file(&path);
                (path, result)
            }
        };
        match result {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result.with_context(|| format!("cannot remove {path:?}")),
        }
    }
}

fn publish_all(out: &Path, prepared: &[(ToolArm, PreparedBinary)]) -> Result<()> {
    let mut created = Vec::with_capacity(prepared.len() * 2);
    for (arm, binary) in prepared {
        if let Err(error) = publish(out, *arm, binary, &mut created) {
            let mut message = format!("{} install failed", arm.name());
            for cleanup in created
                .into_iter()
                .rev()
                .filter_map(|entry| entry.remove().err())
            {
                message.push_str(&format!("; cleanup failed: {cleanup:#}"));
            }
            return Err(error.context(message));
        }
    }
    Ok(())
}

fn publish(
    out: &Path,
    arm: ToolArm,
    binary: &PreparedBinary,
    created: &mut Vec<CreatedEntry>,
) -> Result<()> {
    let name = arm.name();
    let dir = out.join(name);
    private_dir(&dir)?;
    let path = dir.join(name);
    created.push(CreatedEntry::Directory(dir));
    let mut target = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(&path)?;
    created.push(CreatedEntry::File(path));
    let source = open_regular(&binary.path, BINARY_BYTES)?;
    let size = io::copy(&mut source.take(BINARY_BYTES + 1), &mut target)?;
    ensure!(size <= BINARY_BYTES, "member exceeds binary size cap");
    target.set_permissions(fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::scoreboard::golden::hex_sha256;
    use std::fmt::Write as _;

    fn fixture_pins(root: &Path) -> ToolPins {
        let mut text = String::new();
        for (name, repo, suffix) in [
            ("rg", "BurntSushi/ripgrep", ".tar.gz"),
            ("ast-grep", "ast-grep/ast-grep", ".zip"),
            ("probe", "probelabs/probe", ".tar.gz"),
            ("fff", "dmtrKovalenko/fff", ""),
        ] {
            fs::write(root.join(name), name).unwrap();
            let binary_hash = hex_sha256(name.as_bytes());
            for (platform, target) in [("linux-x86_64", "linux"), ("macos-aarch64", "macos")] {
                let asset = format!("{name}-{target}{suffix}");
                let member = if suffix.is_empty() {
                    fs::write(root.join(&asset), name).unwrap();
                    &asset
                } else {
                    let (tool, flag) = if suffix == ".zip" {
                        ("/usr/bin/zip", "-q")
                    } else {
                        (SYSTEM_TOOLS.tar, "-czf")
                    };
                    let mut cmd = Command::new(tool);
                    cmd.env_clear().current_dir(root).args([flag, &asset, name]);
                    capture(
                        cmd,
                        "build fixture archive",
                        ARCHIVE_TOOL_SECS,
                        OUTPUT_BYTES,
                    )
                    .unwrap();
                    name
                };
                let archive_hash = hex_sha256(&fs::read(root.join(&asset)).unwrap());
                writeln!(
                    text,
                    r#"
[{name}.{platform}]
url = "https://github.com/{repo}/releases/download/0/{asset}"
archive_sha256 = "{archive_hash}"
member = "{member}"
binary_sha256 = "{binary_hash}"
version_line = "fixture 0"
licence = "MIT""#
                )
                .unwrap();
            }
        }
        ToolPins::parse(&text).unwrap()
    }

    #[test]
    fn fetch_installs_four_tools_from_offline_assets() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let pins = fixture_pins(&root);
        let curl = root.join("fixture-curl");
        fs::write(
            &curl,
            r#"#!/bin/sh
for arg do
    [ "$#" -le 4 ] && break
    shift
done
[ "$#" -eq 4 ] && [ "$1" = --output ] && [ "$3" = --url ] || exit 2
exec /bin/cp "${0%/*}/${4##*/}" "$2"
"#,
        )
        .unwrap();
        fs::set_permissions(&curl, fs::Permissions::from_mode(0o700)).unwrap();
        let tools = ToolPaths {
            curl: curl.to_str().unwrap(),
            ..SYSTEM_TOOLS
        };
        let out = root.join("out");

        fetch_with(&out, Platform::LinuxX86_64, &pins, tools).unwrap();

        assert_eq!(fs::read_dir(&out).unwrap().count(), ToolArm::ALL.len());
        for arm in ToolArm::ALL {
            let name = arm.name();
            let binary = out.join(name).join(name);
            assert_eq!(fs::read(&binary).unwrap(), name.as_bytes());
            assert_eq!(binary.metadata().unwrap().mode() & 0o777, 0o755);
        }
    }

    #[test]
    fn refuses_bare_asset_with_multiple_links() {
        let sandbox = FetchSandbox::new().unwrap();
        let asset = sandbox.root.join("tmp/download");
        fs::write(&asset, b"binary").unwrap();
        fs::hard_link(&asset, sandbox.root.join("other-link")).unwrap();
        let hash = hex_sha256(b"binary");
        let pin = MemberPin {
            kind: ArchiveKind::Bare,
            name: "fff-mcp-test",
            archive_hash: &hash,
            binary_hash: &hash,
        };

        let result = prepare_binary(&sandbox, SYSTEM_TOOLS, &asset, &pin);

        assert!(matches!(result, Err(err) if err.to_string() == "member has multiple links"));
    }

    #[test]
    fn local_archive_keeps_the_callers_bare_asset() {
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("fff-mcp-test");
        fs::write(&source, b"binary").unwrap();
        let out = fixture.path().join("out");
        let hash = hex_sha256(b"binary");
        let asset = test_support::LocalArchive {
            path: &source,
            arm: ToolArm::Fff,
            kind: ArchiveKind::Bare,
            member: "fff-mcp-test",
            archive_hash: hash.clone(),
            binary_hash: hash,
        };

        let error = asset.install(&out).unwrap_err();

        assert_eq!(error.to_string(), "expected a tar or zip fixture");
        assert_eq!(fs::read(source).unwrap(), b"binary");
        assert!(fs::read_dir(out).unwrap().next().is_none());
    }

    #[test]
    fn nonempty_output_is_refused_before_any_prepare() {
        let out = tempfile::tempdir().unwrap();
        fs::write(out.path().join("keep"), b"original").unwrap();

        let error = test_support::install_batch(out.path(), &[]).unwrap_err();

        assert_eq!(error.to_string(), "output directory is not empty");
        assert_eq!(fs::read(out.path().join("keep")).unwrap(), b"original");
    }

    #[test]
    fn listing_refuses_a_backslash_outside_the_expected_member() {
        let error = check_listing(b"bin/tool\nbin/ab\\cd\n", "bin/tool").unwrap_err();
        assert_eq!(error.to_string(), "unsafe archive entry");
    }

    #[test]
    fn listing_refuses_a_control_byte_outside_the_expected_member() {
        let error = check_listing(b"bin/tool\nbin/ab\tcd\n", "bin/tool").unwrap_err();
        assert_eq!(error.to_string(), "unsafe archive entry");
    }

    #[test]
    fn second_publish_failure_removes_its_outputs_and_keeps_other_entries() {
        let fixture = tempfile::tempdir().unwrap();
        let out = fixture.path().join("out");

        let result = install_all(&out, |arm| {
            let dir = tempfile::tempdir_in(fixture.path())?;
            let path = dir.path().join("binary");
            if arm != ToolArm::AstGrep {
                fs::write(&path, arm.name())?;
            }
            if arm == ToolArm::Probe {
                fs::create_dir(out.join("probe"))?;
                fs::write(out.join("probe/keep"), b"keep")?;
            }
            Ok(PreparedBinary { _dir: dir, path })
        });

        assert!(!out.join("rg").exists(), "first arm remains");
        assert!(!out.join("ast-grep").exists(), "partial second arm remains");
        assert_eq!(fs::read(out.join("probe/keep")).unwrap(), b"keep");
        assert_eq!(result.unwrap_err().to_string(), "ast-grep install failed");
    }

    #[test]
    fn output_path_replacement_gets_no_mode_change() {
        let fixture = tempfile::tempdir().unwrap();
        let out = fixture.path().join("out");
        let original = fixture.path().join("original");
        let replacement = fixture.path().join("replacement");
        fs::create_dir(&out).unwrap();
        fs::create_dir(&replacement).unwrap();
        fs::set_permissions(&replacement, fs::Permissions::from_mode(0o750)).unwrap();

        let result = prepare_output_with(&out, || {
            fs::rename(&out, &original).unwrap();
            fs::rename(&replacement, &out).unwrap();
        });

        assert_eq!(out.symlink_metadata().unwrap().mode() & 0o777, 0o750);
        assert!(result.is_err());
    }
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
            publish_all(&out, &[(self.arm, binary)])
        }

        fn prepare(&self, sandbox: &FetchSandbox, paths: ToolPaths<'_>) -> Result<PreparedBinary> {
            // The archive seam borrows its input. Only the downloader owns a bare
            // asset that it can move, with a member name from a checked tool pin.
            ensure!(
                self.kind != ArchiveKind::Bare,
                "expected a tar or zip fixture"
            );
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
