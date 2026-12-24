//! Tests of the installed hook script with a private home and PATH.
#![cfg(unix)]

mod common;

use std::fs;
use std::io::{Seek as _, Write as _};
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Output;
use tempfile::TempDir;

struct HookScript {
    home: TempDir,
    path: PathBuf,
    source: String,
}

impl HookScript {
    fn install() -> Self {
        let home = TempDir::new().unwrap();
        common::skim_sandboxed(home.path())
            .env("PATH", "/usr/bin:/bin")
            .args(["init", "--agent", "claude-code", "--yes"])
            .assert()
            .success();
        let source = fs::read_to_string(home.path().join(".claude/hooks/skim-rewrite.sh")).unwrap();
        let path = home.path().join("bin");
        fs::create_dir(&path).unwrap();
        Self { home, path, source }
    }

    fn run(&self, pin: Option<&Path>) -> Output {
        let home = self.home.path();
        let export = self
            .source
            .lines()
            .find(|line| line.starts_with("export SKIM_HOOK_BINARY="))
            .unwrap();
        let setting = match pin {
            Some(pin) => format!("export SKIM_HOOK_BINARY='{}'", pin.display()),
            None => "unset SKIM_HOOK_BINARY".into(),
        };
        let script = home.join("hook.sh");
        fs::write(&script, self.source.replacen(export, &setting, 1)).unwrap();
        let mut input = tempfile::tempfile_in(home).unwrap();
        writeln!(input, "{}", common::claude_hook_input("cargo test")).unwrap();
        input.rewind().unwrap();
        let mut cmd = common::skim_sandboxed_std(home, Path::new("/bin/bash"));
        cmd.arg(script)
            .env("PATH", &self.path)
            .env_remove("BASH_ENV")
            .stdin(input);
        common::run_bounded_with_stdin(cmd, common::RUN_TIMEOUT)
    }
}

fn make_executable(path: &Path, contents: &[u8]) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn the_script_exits_quietly_without_a_usable_binary() {
    let hook = HookScript::install();
    let missing = hook.home.path().join("missing");
    let not_executable = hook.home.path().join("not-executable");
    fs::write(&not_executable, b"#!/bin/bash\n").unwrap();
    let cannot_start = hook.home.path().join("cannot-start");
    make_executable(&cannot_start, b"#!/no-such-hook-interpreter\n");

    for pin in [
        None,
        Some(missing.as_path()),
        Some(&not_executable),
        Some(&cannot_start),
    ] {
        let output = hook.run(pin);
        assert_eq!(output.status.code(), Some(0), "{pin:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{pin:?}");
        assert!(output.stderr.is_empty(), "{pin:?}");
    }

    make_executable(&hook.path.join("skim"), b"#!/no-such-hook-interpreter\n");
    let output = hook.run(Some(&cannot_start));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

#[test]
fn the_script_uses_a_good_path_binary_when_the_pin_cannot_start() {
    let hook = HookScript::install();
    symlink(common::skim_bin(), hook.path.join("skim")).unwrap();
    make_executable(&hook.path.join("cargo"), b"#!/bin/bash\nexit 1\n");
    let cannot_start = hook.home.path().join("cannot-start");
    make_executable(&cannot_start, b"#!/no-such-hook-interpreter\n");

    let missing = hook.home.path().join("missing");
    let not_executable = hook.home.path().join("not-executable");
    fs::write(&not_executable, b"#!/bin/bash\n").unwrap();
    for pin in [
        None,
        Some(missing.as_path()),
        Some(&not_executable),
        Some(&cannot_start),
    ] {
        let output = hook.run(pin);
        assert_eq!(output.status.code(), Some(0), "{pin:?}: {output:?}");
        assert!(output.stderr.is_empty(), "{pin:?}: {output:?}");
        let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            response["hookSpecificOutput"]["updatedInput"]["command"], "skim cargo test",
            "{pin:?}"
        );
    }
}
