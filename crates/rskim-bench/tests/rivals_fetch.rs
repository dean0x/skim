#![cfg(all(feature = "rivals", unix))]
#![allow(clippy::unwrap_used)]

use rskim_research::clone::{CappedOutput, output_with_timeout_capped};
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

fn run(mut cmd: Command) -> CappedOutput {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let result = output_with_timeout_capped(cmd, "fetch fixture", 10, 1024 * 1024).unwrap();
    assert!(result.cap_hit.is_none());
    result
}

#[cfg(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
))]
#[test]
fn cli_refuses_nonempty_output() {
    let out = tempfile::tempdir().unwrap();
    let keep = out.path().join("keep");
    fs::write(&keep, b"keep me").unwrap();
    let mut cli = Command::new(env!("CARGO_BIN_EXE_rivals"));
    cli.args(["fetch", "--out"]).arg(out.path());
    let result = run(cli);
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("output directory is not empty"));
    assert_eq!(fs::read(keep).unwrap(), b"keep me");
}

mod fixtures {
    use super::*;
    use rskim_bench::rivals::fetch::test_support::{
        LocalArchive, download_probe, environment_probe, install_batch, system_tool_paths,
    };
    use rskim_bench::rivals::tools::{ArchiveKind, ToolArm};
    use sha2::{Digest, Sha256};
    use std::io;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::PathBuf;

    const MEMBER: &str = "bin/rg";
    const BODY: &[u8] = b"fixture binary\n";
    const URL: &str = "https://github.com/BurntSushi/ripgrep/releases/download/0.0/fixture.tar.gz";
    const BAD_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

    struct Fixture {
        root: tempfile::TempDir,
        input: PathBuf,
        archive: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let input = root.path().join("input");
            fs::create_dir_all(input.join("bin")).unwrap();
            fs::write(input.join(MEMBER), BODY).unwrap();
            fs::write(input.join("other"), b"do not extract").unwrap();
            let archive = root.path().join("archive.zip");
            Self {
                root,
                input,
                archive,
            }
        }

        fn tar(&self, entries: &[&str]) {
            let mut cmd = Command::new("/usr/bin/tar");
            cmd.env_clear()
                .args(["-Pczf"])
                .arg(&self.archive)
                .current_dir(&self.input)
                .arg("--")
                .args(entries);
            assert!(
                run(cmd).status.success(),
                "system tar must build the fixture"
            );
        }

        fn zip(&self, entries: &[&str]) {
            let mut cmd = Command::new("/usr/bin/zip");
            cmd.env_clear()
                .args(["-qy"])
                .arg(&self.archive)
                .current_dir(&self.input)
                .args(entries);
            assert!(
                run(cmd).status.success(),
                "system zip must build the fixture"
            );
        }

        fn local(&self, kind: ArchiveKind) -> LocalArchive<'_> {
            LocalArchive {
                path: &self.archive,
                arm: ToolArm::Rg,
                kind,
                member: MEMBER,
                archive_hash: hash(&fs::read(&self.archive).unwrap()),
                binary_hash: hash(BODY),
            }
        }

        fn out(&self) -> PathBuf {
            self.root.path().join("out")
        }

        fn tool(&self, script: &str) -> PathBuf {
            let path = self.root.path().join("fixture-tool");
            fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            path
        }
    }

    fn hash(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn refused(result: anyhow::Result<()>, reason: &str) {
        assert!(
            matches!(result, Err(e) if e.to_string().contains(reason)),
            "expected {reason}"
        );
    }

    fn mode(path: &Path) -> u32 {
        path.metadata().unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn installs_only_the_pinned_tar_member() {
        let f = Fixture::new();
        f.tar(&[MEMBER, "other"]);
        f.local(ArchiveKind::TarGz).install(&f.out()).unwrap();
        assert_eq!(mode(&f.out()), 0o700);
        assert_eq!(mode(&f.out().join("rg/rg")), 0o755);
        assert_eq!(fs::read(f.out().join("rg/rg")).unwrap(), BODY);
        assert_eq!(fs::read_dir(f.out().join("rg")).unwrap().count(), 1);
    }

    #[test]
    fn installs_only_the_pinned_zip_member() {
        let f = Fixture::new();
        f.zip(&[MEMBER, "other"]);
        fs::create_dir(f.out()).unwrap();
        f.local(ArchiveKind::Zip).install(&f.out()).unwrap();
        assert_eq!(mode(&f.out().join("rg/rg")), 0o755);
        assert_eq!(fs::read(f.out().join("rg/rg")).unwrap(), BODY);
    }

    #[test]
    fn verifies_archive_hash_before_tool_use() {
        let f = Fixture::new();
        f.tar(&[MEMBER]);
        let mut archive = f.local(ArchiveKind::TarGz);
        archive.archive_hash = BAD_HASH.to_owned();
        let tool = f.tool("exit 17");
        refused(
            archive.install_with_tool(&f.out(), &tool),
            "archive SHA-256 mismatch",
        );
    }

    #[test]
    fn rejects_oversized_archive_before_tool_use() {
        let f = Fixture::new();
        f.tar(&[MEMBER]);
        let archive = f.local(ArchiveKind::TarGz);
        fs::OpenOptions::new()
            .write(true)
            .open(&f.archive)
            .unwrap()
            .set_len(256 * 1024 * 1024)
            .unwrap();
        let tool = f.tool("exit 17");
        refused(
            archive.install_with_tool(&f.out(), &tool),
            "file exceeds size cap",
        );
    }

    #[test]
    fn rejects_wrong_binary_hash_without_install() {
        let f = Fixture::new();
        f.tar(&[MEMBER]);
        let mut archive = f.local(ArchiveKind::TarGz);
        archive.binary_hash = BAD_HASH.to_owned();
        refused(archive.install(&f.out()), "binary SHA-256 mismatch");
        assert!(fs::read_dir(f.out()).unwrap().next().is_none());
    }

    #[test]
    fn rejects_symlink_member() {
        let f = Fixture::new();
        fs::remove_file(f.input.join(MEMBER)).unwrap();
        symlink("../other", f.input.join(MEMBER)).unwrap();
        f.zip(&[MEMBER]);
        let archive = f.local(ArchiveKind::Zip);
        refused(archive.install(&f.out()), "member is not a regular file");

        // Exercise the same check with an existing target. The extractor may
        // refuse some link targets before the harness can inspect the result.
        let tool = f.tool("if [ \"$1\" = '-Z1' ]; then printf 'bin/rg\\n'; else /bin/mkdir \"$5/bin\" && printf 'fixture binary\\n' > \"$5/../target\" && /bin/ln -s ../../target \"$5/bin/rg\"; fi");
        refused(
            archive.install_with_tool(&f.out(), &tool),
            "member is not a regular file",
        );
    }

    #[test]
    fn rejects_hardlink_member() {
        let f = Fixture::new();
        fs::remove_file(f.input.join(MEMBER)).unwrap();
        fs::hard_link(f.input.join("other"), f.input.join(MEMBER)).unwrap();
        f.tar(&["other", MEMBER]);
        refused(
            f.local(ArchiveKind::TarGz).install(&f.out()),
            "cannot extract member",
        );
    }

    #[test]
    fn rejects_multiple_links_in_the_extracted_tree() {
        let f = Fixture::new();
        f.tar(&[MEMBER]);
        let tool = f.tool("if [ \"$1\" = '-tzf' ]; then printf 'bin/rg\\n'; else /bin/mkdir \"$4/bin\" && printf 'fixture binary\\n' > \"$4/bin/rg\" && /bin/ln \"$4/bin/rg\" \"$4/../second-link\"; fi");
        refused(
            f.local(ArchiveKind::TarGz)
                .install_with_tool(&f.out(), &tool),
            "member has multiple links",
        );
    }

    #[test]
    fn rejects_duplicate_member_listing() {
        let f = Fixture::new();
        f.tar(&[MEMBER, MEMBER]);
        refused(
            f.local(ArchiveKind::TarGz).install(&f.out()),
            "member is not listed exactly once",
        );
    }

    #[test]
    fn rejects_missing_member_listing() {
        let f = Fixture::new();
        f.tar(&["other"]);
        refused(
            f.local(ArchiveKind::TarGz).install(&f.out()),
            "member is not listed exactly once",
        );
    }

    #[test]
    fn rejects_absolute_archive_paths() {
        let f = Fixture::new();
        let absolute = f.input.join("other");
        f.tar(&[MEMBER, absolute.to_str().unwrap()]);
        refused(
            f.local(ArchiveKind::TarGz).install(&f.out()),
            "unsafe archive entry",
        );
    }

    #[test]
    fn rejects_dotdot_archive_paths() {
        let f = Fixture::new();
        f.tar(&[MEMBER, "bin/../other"]);
        refused(
            f.local(ArchiveKind::TarGz).install(&f.out()),
            "unsafe archive entry",
        );
    }

    #[test]
    fn rejects_an_extra_extracted_entry() {
        let f = Fixture::new();
        f.tar(&[MEMBER]);
        let tool = f.tool("if [ \"$1\" = '-tzf' ]; then printf 'bin/rg\\n'; else /bin/mkdir \"$4/bin\" && printf 'fixture binary\\n' > \"$4/bin/rg\" && : > \"$4/bin/extra\"; fi");
        refused(
            f.local(ArchiveKind::TarGz)
                .install_with_tool(&f.out(), &tool),
            "unexpected extracted entry",
        );
    }

    #[test]
    fn rejects_missing_system_archive_tool_with_hint() {
        let f = Fixture::new();
        for kind in [ArchiveKind::TarGz, ArchiveKind::Zip] {
            f.tar(&[MEMBER]);
            refused(
                f.local(kind)
                    .install_with_tool(&f.out(), &f.root.path().join("absent")),
                "install the system",
            );
        }
    }

    #[test]
    fn download_has_exact_https_argv() {
        let f = Fixture::new();
        let tool = f.tool("printf '%s\\n' \"$@\"");
        let archive = f.root.path().join("download");
        let output = download_probe(&tool, URL, &archive).unwrap();
        let args = String::from_utf8(output).unwrap();
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            [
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
                "134217728",
                "--max-time",
                "120",
                "--output",
                archive.to_str().unwrap(),
                "--url",
                URL
            ]
        );
    }

    #[test]
    fn system_fetch_tools_use_fixed_absolute_paths() {
        assert_eq!(
            system_tool_paths(),
            ["/usr/bin/curl", "/usr/bin/tar", "/usr/bin/unzip"]
        );
    }

    #[test]
    fn refuses_a_link_in_the_extracted_parent_chain() {
        let f = Fixture::new();
        f.tar(&[MEMBER]);
        let tool = f.tool("if [ \"$1\" = '-tzf' ]; then printf 'bin/rg\\n'; else /bin/mkdir \"$4/../other-dir\" && printf 'fixture binary\\n' > \"$4/../other-dir/rg\" && /bin/ln -s ../other-dir \"$4/bin\"; fi");
        refused(
            f.local(ArchiveKind::TarGz)
                .install_with_tool(&f.out(), &tool),
            "extracted member parent is not a real directory",
        );
    }

    #[test]
    fn fetch_tool_has_exact_env() {
        let output = environment_probe(Path::new("/usr/bin/printenv")).unwrap();
        let text = String::from_utf8(output).unwrap();
        let env: std::collections::BTreeMap<_, _> = text
            .lines()
            .map(|line| line.split_once('=').unwrap())
            .collect();
        assert_eq!(
            env.keys().copied().collect::<Vec<_>>(),
            ["HOME", "PATH", "TMPDIR"]
        );
        assert_eq!(env["PATH"], "/usr/bin:/bin");
        assert_eq!(Path::new(env["HOME"]).file_name().unwrap(), "home");
        assert_eq!(Path::new(env["TMPDIR"]).file_name().unwrap(), "tmp");
        assert_eq!(
            Path::new(env["HOME"]).parent(),
            Path::new(env["TMPDIR"]).parent()
        );
    }

    #[test]
    fn rejects_listing_output_over_cap() {
        let f = Fixture::new();
        f.tar(&[MEMBER]);
        let tool = f.tool(
            "if [ \"$1\" = '-tzf' ]; then /bin/dd if=/dev/zero bs=262144 count=2 2>/dev/null; fi",
        );
        refused(
            f.local(ArchiveKind::TarGz)
                .install_with_tool(&f.out(), &tool),
            "output cap",
        );
    }

    #[test]
    fn refuses_incomplete_batch_without_installing_any_arm() {
        let f = Fixture::new();
        f.tar(&[MEMBER]);
        let rg = f.local(ArchiveKind::TarGz);
        let mut ast_grep = f.local(ArchiveKind::TarGz);
        ast_grep.arm = ToolArm::AstGrep;
        let result = install_batch(&f.out(), &[rg, ast_grep]);
        assert!(
            matches!(result, Err(error) if format!("{error:#}").contains("probe fetch failed: arm archive missing"))
        );
        assert!(fs::read_dir(f.out()).unwrap().next().is_none());
    }

    #[test]
    fn refuses_nonempty_local_output_without_overwrite() {
        let f = Fixture::new();
        f.tar(&[MEMBER]);
        fs::create_dir(f.out()).unwrap();
        let kept = f.out().join("keep");
        fs::write(&kept, b"original").unwrap();
        refused(
            f.local(ArchiveKind::TarGz).install(&f.out()),
            "output directory is not empty",
        );
        assert_eq!(fs::read(kept).unwrap(), b"original");
    }

    #[test]
    fn refuses_symlink_output_without_following_it() -> io::Result<()> {
        let f = Fixture::new();
        f.tar(&[MEMBER]);
        let target = f.root.path().join("real-out");
        fs::create_dir(&target)?;
        symlink(&target, f.out())?;
        let trailing_slash = f.out().join("");
        assert!(
            trailing_slash
                .as_os_str()
                .as_encoded_bytes()
                .ends_with(b"/")
        );
        refused(
            f.local(ArchiveKind::TarGz).install(&trailing_slash),
            "output path is not a real directory",
        );
        assert!(fs::read_dir(target)?.next().is_none());
        Ok(())
    }
}
