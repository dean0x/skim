use super::*;
use crate::scoreboard::golden::hex_sha256;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

fn reject(before: &str, after: &str, reason: &str) {
    assert!(PIN_TEXT.contains(before));
    let result = ToolPins::parse(&PIN_TEXT.replacen(before, after, 1));
    assert!(
        matches!(result, Err(e) if e.to_string().contains(reason)),
        "{before}: {reason}"
    );
}

#[test]
fn real_pins_cover_every_arm_and_platform() {
    let pins = ToolPins::load().unwrap();
    assert_eq!(
        ToolArm::ALL.map(ToolArm::name),
        ["rg", "ast-grep", "probe", "fff"]
    );
    for platform in [Platform::LinuxX86_64, Platform::MacosAarch64] {
        for arm in ToolArm::ALL {
            let target = match (platform, arm) {
                (Platform::LinuxX86_64, ToolArm::AstGrep) => "x86_64-unknown-linux-gnu",
                (Platform::LinuxX86_64, ToolArm::Rg | ToolArm::Probe | ToolArm::Fff) => {
                    "x86_64-unknown-linux-musl"
                }
                (Platform::MacosAarch64, _) => "aarch64-apple-darwin",
            };
            let pin = pins.pin(arm, platform);
            assert_eq!(pin.arm(), arm);
            assert!(pin.url().contains(target), "{arm:?} {platform:?}");
            let kind = match arm {
                ToolArm::AstGrep => ArchiveKind::Zip,
                ToolArm::Fff => {
                    assert!(pin.url().ends_with(&format!("/fff-mcp-{target}")));
                    assert_eq!(pin.archive_hash(), pin.binary_hash());
                    assert_eq!(pin.licence(), "MIT");
                    ArchiveKind::Bare
                }
                ToolArm::Rg | ToolArm::Probe => ArchiveKind::TarGz,
            };
            assert_eq!(pin.kind(), kind);
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn current_platform_is_linux_x86_64() {
    assert_eq!(Platform::current().unwrap(), Platform::LinuxX86_64);
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn current_platform_is_macos_aarch64() {
    assert_eq!(Platform::current().unwrap(), Platform::MacosAarch64);
}

#[test]
fn rejects_oversize_pin_file_before_parse() {
    let input = format!("{PIN_TEXT}\n#{}", "x".repeat(PIN_BYTES));
    assert!(
        matches!(ToolPins::parse(&input), Err(e) if e.to_string().contains("pin file exceeds"))
    );
}

#[test]
fn rejects_extra_arm() {
    reject(
        "[rg.linux-x86_64]",
        "[extra]\n[rg.linux-x86_64]",
        "unknown field `extra`",
    );
}

#[test]
fn rejects_unknown_platform() {
    reject(
        "[rg.linux-x86_64]",
        "[rg.macos-x86_64]\n[rg.linux-x86_64]",
        "unknown field `macos-x86_64`",
    );
}

#[test]
fn rejects_unknown_pin_fields() {
    for field in ["version", "archive_kind"] {
        reject(
            "[rg.linux-x86_64]",
            &format!("[rg.linux-x86_64]\n{field} = 'extra'"),
            &format!("unknown field `{field}`"),
        );
    }
}

#[test]
fn rejects_incomplete_pin_file() {
    reject(
        "licence = \"MIT OR Unlicense\"",
        "# no licence",
        "missing field `licence`",
    );
}

#[test]
fn rejects_non_https_url() {
    reject("https://", "http://", "URL must use HTTPS");
}

#[test]
fn rejects_foreign_release_prefix() {
    reject(
        "github.com/BurntSushi/",
        "github.com/Other/",
        "URL outside arm release prefix",
    );
}

#[test]
fn rejects_nonliteral_release_asset() {
    reject(
        "/16.0.0/ripgrep-",
        "/../ripgrep-",
        "invalid release asset path",
    );
    reject(
        "/16.0.0/ripgrep-",
        "/16.0.0/%2fripgrep-",
        "invalid release asset path",
    );
}

#[test]
fn rejects_unknown_archive_suffix() {
    reject(".tar.gz\"", ".tgz\"", "unsupported archive suffix");
}

#[test]
fn rejects_bare_asset_for_each_archive_arm() {
    let pins = ToolPins::load().unwrap();
    for (arm, suffix) in [
        (ToolArm::Rg, ".tar.gz"),
        (ToolArm::AstGrep, ".zip"),
        (ToolArm::Probe, ".tar.gz"),
    ] {
        let url = pins.pin(arm, Platform::LinuxX86_64).url();
        reject(
            url,
            url.strip_suffix(suffix).unwrap(),
            "unsupported archive suffix",
        );
    }
}

#[test]
fn rejects_bare_asset_with_unequal_hashes() {
    reject(
        "binary_sha256 = \"05dca02d340e2b26ee6f9e5224ed34a9ce5578f9b49f1f04d150758d7d223b16\"",
        "binary_sha256 = \"fa07641dca037a5bf45488aa241ad7351def3c0dfb55ff1ec5f3a8bc5df7358d\"",
        "bare asset hashes must match",
    );
}

#[test]
fn rejects_bare_asset_with_a_different_member_name() {
    reject(
        "member = \"fff-mcp-x86_64-unknown-linux-musl\"",
        "member = \"other-binary\"",
        "bare member must match the asset name",
    );
}

#[test]
fn rejects_short_digests() {
    reject(
        "54268ab4643c00a290a29b0086066d64b3f56236dd805ec64629a86f9bd29fd0",
        "aaaa",
        "invalid archive SHA-256",
    );
}

#[test]
fn rejects_uppercase_digests() {
    let hash = "a60f4ad2206cb0234c077d9789231fd8a0f9895ff2e2dbbb3d2c944dc14b2613";
    reject(hash, &hash.to_uppercase(), "invalid binary SHA-256");
}

#[test]
fn rejects_nonliteral_member_paths() {
    for name in ["../rg", "/rg", "./rg", "dir//rg", "dir/[rg]", "-rg"] {
        reject(
            "ripgrep-16.0.0-x86_64-unknown-linux-musl/rg\"",
            &format!("{name}\""),
            "invalid member path",
        );
    }
}

#[test]
fn rejects_bad_version_text() {
    for invalid in ["", "rg\\n16", "rg\u{e9}", &"x".repeat(129)] {
        reject(
            "ripgrep 16.0.0 (rev 669cb4c755)",
            invalid,
            "invalid version line",
        );
    }
}

#[test]
fn rejects_bad_licence() {
    reject("MIT OR Unlicense", "MIT\\tOR Unlicense", "invalid licence");
}

const TOOL: &str = "#!/bin/sh\nif [ \"$1\" = --version ]; then\n  test \"$PROBE_SKIP_PROJECT_CONFIG\" = 1 && test -c /dev/stdin && /bin/pwd -P\n  echo 'more text'\nelse\n  echo 'copied tool'\nfi\n";

struct VerifyFixture {
    sandbox: RivalSandbox,
    source: tempfile::TempDir,
    pin: ToolPin,
}

impl VerifyFixture {
    fn new() -> Self {
        let source = tempfile::tempdir().unwrap();
        let cwd = source.path().canonicalize().unwrap();
        let hash = hex_sha256(TOOL.as_bytes());
        let mut pin = ToolPins::load().unwrap().probe.linux;
        pin.binary_hash = hash;
        // Cwd is the first line. A later exact match is not sufficient.
        pin.version_line = cwd.to_str().unwrap().to_owned();
        let fixture = Self {
            sandbox: RivalSandbox::new().unwrap(),
            source,
            pin,
        };
        fs::create_dir(fixture.source.path().join("probe")).unwrap();
        fs::write(fixture.original(), TOOL).unwrap();
        fixture
    }

    fn original(&self) -> PathBuf {
        self.source.path().join("probe/probe")
    }

    fn verify(&self) -> Result<VerifiedTool<'_>> {
        self.pin
            .verify(self.source.path(), &self.sandbox, self.source.path())
    }
}

#[test]
fn runs_only_the_private_verified_copy() {
    let f = VerifyFixture::new();
    let tool = f.verify().unwrap();
    fs::write(f.original(), "replacement").unwrap();
    let cmd = tool.command(f.source.path()).unwrap();
    let path = Path::new(cmd.get_program());
    assert!(path.is_absolute() && path.starts_with(f.sandbox.root()));
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o500);
    assert_eq!(
        path.parent()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let output = capture(cmd, "verified tool", 5, 1024).unwrap();
    assert_eq!(output, b"copied tool\n");
}

#[test]
fn rejects_missing_binary() {
    let f = VerifyFixture::new();
    fs::remove_file(f.original()).unwrap();
    assert!(matches!(f.verify(), Err(e) if e.to_string().contains("arm binary missing")));
}

#[test]
fn rejects_wrong_hash_before_version_exec() {
    let mut f = VerifyFixture::new();
    f.pin.binary_hash = "0".repeat(64);
    let bytes = b"#!/bin/sh\n: > started\necho version\n";
    fs::write(f.original(), bytes).unwrap();
    assert!(matches!(f.verify(), Err(e) if e.to_string().contains("binary SHA-256 mismatch")));
    assert!(!f.source.path().join("started").exists());
}

#[test]
fn rejects_wrong_first_version_line() {
    let mut f = VerifyFixture::new();
    f.pin.version_line = "more text".to_owned();
    assert!(matches!(f.verify(), Err(e) if e.to_string().contains("version line mismatch")));
}

#[test]
fn rejects_failed_version_command() {
    let mut f = VerifyFixture::new();
    let bytes = b"#!/bin/sh\necho version\nexit 7\n";
    f.pin.binary_hash = hex_sha256(bytes);
    f.pin.version_line = "version".to_owned();
    fs::write(f.original(), bytes).unwrap();
    assert!(matches!(f.verify(), Err(e) if e.to_string().contains("arm --version: exit 7")));
}

#[test]
fn rejects_version_output_over_cap() {
    let mut f = VerifyFixture::new();
    let bytes = b"#!/bin/sh\necho version\n/bin/dd if=/dev/zero bs=65536 count=2 2>/dev/null\n";
    f.pin.binary_hash = hex_sha256(bytes);
    f.pin.version_line = "version".to_owned();
    fs::write(f.original(), bytes).unwrap();
    let result = f.verify();
    assert!(
        matches!(result, Err(ref e) if e.to_string().contains("arm --version: output cap")),
        "expected output cap error, got {:?}",
        result.err()
    );
}
