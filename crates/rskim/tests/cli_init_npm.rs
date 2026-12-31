//! `skim init` in the folder of a global npm install.
//!
//! The tests build the folder by hand, with the real Node script and a copy of the
//! real program. `scripts/ci/test-npm-install.mjs` does the same with npm.
#![cfg(unix)]

mod common;

use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

const SCRIPT: &str = include_str!("../../../npm/rskim/bin/skim");

struct Npm {
    tmp: tempfile::TempDir,
    command: PathBuf,
    launcher: PathBuf,
    native: PathBuf,
}

/// The name of the platform package, or `None` where npm has none.
fn platform_package() -> Option<String> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        _ => return None,
    };
    let libc = if cfg!(target_env = "musl") {
        "-musl"
    } else {
        ""
    };
    Some(format!("cli-{os}-{arch}{libc}"))
}

fn npm() -> Npm {
    let tmp = tempfile::tempdir().unwrap();
    let prefix = tmp.path().canonicalize().unwrap().join("npm");
    let package = prefix.join("lib/node_modules/rskim");
    let native = package
        .join("node_modules/@rskim")
        .join(platform_package().expect("a platform with an npm package"))
        .join("skim");
    let launcher = package.join("bin/skim");
    let command = prefix.join("bin/skim");
    for file in [&native, &launcher, &command] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    }
    common::copy_skim_bin(&native);
    common::write_executable(&launcher, SCRIPT.as_bytes());
    std::fs::write(
        package.join("package.json"),
        format!(
            r#"{{"name":"rskim","version":"{}"}}"#,
            env!("CARGO_PKG_VERSION")
        ),
    )
    .unwrap();
    std::os::unix::fs::symlink("../lib/node_modules/rskim/bin/skim", &command).unwrap();
    std::fs::create_dir(tmp.path().join("home")).unwrap();
    Npm {
        tmp,
        command,
        launcher,
        native,
    }
}

impl Npm {
    fn home(&self) -> PathBuf {
        self.tmp.path().canonicalize().unwrap().join("home")
    }

    /// Run `skim init` for Claude Code with `program` in a project folder, and
    /// return its stdout.
    fn init(&self, program: &Path, args: &[&str]) -> String {
        let home = self.home();
        let project = home.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let assert = common::skim_sandboxed_with_bin_retried(&home, program, |cmd| {
            cmd.args(["init", "--agent", "claude-code"])
                .args(args)
                .current_dir(&project)
                .env("PATH", common::hermetic_path());
        })
        .success();
        String::from_utf8(assert.get_output().stdout.clone()).unwrap()
    }

    fn command_is_native(&self) -> bool {
        let inode = |path: &Path| std::fs::metadata(path).unwrap().ino();
        inode(&self.command) == inode(&self.native)
    }

    fn hook_script(&self) -> String {
        std::fs::read_to_string(self.home().join(".claude/hooks/skim-rewrite.sh")).unwrap()
    }
}

const LINE: &str = "The skim command now starts without Node, until the next npm update";

#[test]
fn init_makes_the_npm_command_native_and_keeps_the_path_of_the_hook() {
    let npm = npm();
    let output = npm.init(&npm.native, &[]);
    assert!(output.contains(LINE), "{output}");
    assert!(npm.command_is_native());
    let pin = format!("export SKIM_HOOK_BINARY='{}'", npm.native.display());
    let hook = npm.hook_script();
    assert!(hook.contains(&pin), "{hook}");

    // The second run starts through the new path of the program.
    let output = npm.init(&npm.command, &["--force"]);
    assert!(!output.contains(LINE), "{output}");
    assert_eq!(npm.hook_script(), hook);

    // The state after an npm update: the script is back.
    std::fs::remove_file(&npm.launcher).unwrap();
    common::write_executable(&npm.launcher, SCRIPT.as_bytes());
    assert!(npm.init(&npm.native, &[]).contains(LINE));
    assert!(npm.command_is_native());
    assert_eq!(npm.hook_script(), hook);
}

#[test]
fn doctor_knows_that_the_npm_command_is_the_running_program() {
    let npm = npm();
    npm.init(&npm.native, &[]);
    let home = npm.home();
    let path = format!(
        "{}:{}",
        npm.command.parent().unwrap().display(),
        common::hermetic_path()
    );
    for program in [&npm.native, &npm.command] {
        let assert = common::skim_sandboxed_with_bin_retried(&home, program, |cmd| {
            cmd.arg("doctor").current_dir(&home).env("PATH", &path);
        })
        .success();
        let output = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
        assert!(
            output
                .lines()
                .any(|line| line.trim_start().starts_with('→') && line.ends_with("[running]")),
            "{output}"
        );
        assert!(!output.contains("binary pin mismatch"), "{output}");
    }
}

/// A `node` for the `PATH` of the test. It starts `program` in the place of the
/// script, so the test does not need Node.
fn fake_node(dir: &Path, program: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let text = format!("#!/bin/sh\nshift\n{program}\n");
    common::write_executable(&dir.join("node"), text.as_bytes());
}

/// Run `skim doctor` with `program`, with `dirs` first on `PATH`.
fn doctor(npm: &Npm, program: &Path, dirs: &[&Path]) -> (Option<i32>, String) {
    let home = npm.home();
    let mut path: String = dirs.iter().map(|d| format!("{}:", d.display())).collect();
    path.push_str(&common::hermetic_path());
    let assert = common::skim_sandboxed_with_bin_retried(&home, program, |cmd| {
        cmd.arg("doctor").current_dir(&home).env("PATH", &path);
    });
    let output = assert.get_output();
    (
        output.status.code(),
        String::from_utf8(output.stdout.clone()).unwrap(),
    )
}

/// An npm folder whose hook is pinned and whose command is the Node script, as
/// after an npm update or an install that the user cannot write.
fn npm_with_script() -> Npm {
    let npm = npm();
    npm.init(&npm.native, &[]);
    std::fs::remove_file(&npm.launcher).unwrap();
    common::write_executable(&npm.launcher, SCRIPT.as_bytes());
    npm
}

fn command_dir(npm: &Npm) -> &Path {
    npm.command.parent().unwrap()
}

#[test]
fn doctor_accepts_the_npm_script_that_starts_the_running_program() {
    let npm = npm_with_script();
    let node = npm.tmp.path().join("node-bin");
    fake_node(&node, &format!("exec '{}' \"$@\"", npm.native.display()));

    let (code, output) = doctor(&npm, &npm.native, &[command_dir(&npm), &node]);
    assert_eq!(code, Some(0), "{output}");
    assert!(
        output.contains("[starts the running binary through Node]"),
        "{output}"
    );
}

#[test]
fn doctor_reports_drift_for_an_npm_script_of_another_version() {
    let npm = npm_with_script();
    let node = npm.tmp.path().join("node-bin");
    fake_node(&node, "echo 'skim 0.0.1 (0000000)'");

    let (code, output) = doctor(&npm, &npm.native, &[command_dir(&npm), &node]);
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output.contains("[WINS — not the running binary]"),
        "{output}"
    );
}

/// The other install has the same version. Only the program that its script
/// starts is different.
#[test]
fn doctor_reports_drift_for_the_npm_script_of_another_install() {
    let running = npm_with_script();
    let other = self::npm();
    let node = running.tmp.path().join("node-bin");
    fake_node(&node, &format!("exec '{}' \"$@\"", other.native.display()));

    let dirs = [command_dir(&other), node.as_path()];
    let (code, output) = doctor(&running, &running.native, &dirs);
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output.contains("[WINS — not the running binary]"),
        "{output}"
    );
}

#[test]
fn doctor_reports_drift_for_an_npm_script_with_no_program() {
    let npm = npm_with_script();
    let other = self::npm();
    std::fs::remove_file(&other.native).unwrap();
    let node = npm.tmp.path().join("node-bin");
    fake_node(&node, &format!("exec '{}' \"$@\"", other.native.display()));

    let (code, output) = doctor(&npm, &npm.native, &[command_dir(&other), &node]);
    assert_eq!(code, Some(1), "{output}");
    assert!(
        output.contains("[WINS — not the running binary]"),
        "{output}"
    );
}

#[test]
fn a_dry_run_names_the_change_and_a_project_install_does_not_make_it() {
    let npm = npm();
    let output = npm.init(&npm.native, &["--dry-run"]);
    assert!(
        output.contains("[dry-run] Would make the skim command start without Node"),
        "{output}"
    );
    assert!(!npm.command_is_native());

    let output = npm.init(&npm.native, &["--project"]);
    assert!(!output.contains("without Node"), "{output}");
    assert!(!npm.command_is_native());
}

#[test]
fn uninstall_leaves_a_command_that_works() {
    let npm = npm();
    npm.init(&npm.native, &[]);
    npm.init(&npm.command, &["--uninstall", "--yes"]);
    let home = npm.home();
    common::skim_sandboxed_with_bin_retried(&home, &npm.command, |cmd| {
        cmd.arg("--version").env("PATH", common::hermetic_path());
    })
    .success()
    .stdout(predicates::str::starts_with("skim "));
}
