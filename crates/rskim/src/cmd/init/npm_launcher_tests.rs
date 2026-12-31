//! Tests of the npm layout checks and of the replacement.

use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};

use super::*;

const VERSION: &str = "3.4.5";
const SCRIPT: &str = "#!/usr/bin/env node\nconsole.log('script')\n";

/// A global npm folder: `<prefix>/lib/node_modules/rskim` and `<prefix>/bin/skim`.
struct Npm {
    _tmp: tempfile::TempDir,
    prefix: PathBuf,
    native: PathBuf,
    launcher: PathBuf,
}

/// npm puts the platform package into `rskim`, or next to it.
const NESTED: &str = "lib/node_modules/rskim";
const BESIDE: &str = "lib";

fn npm(platform_parent: &str) -> Npm {
    let tmp = tempfile::tempdir().unwrap();
    let prefix = tmp.path().canonicalize().unwrap();
    let native = prefix
        .join(platform_parent)
        .join("node_modules/@rskim")
        .join(platform_package().unwrap())
        .join("skim");
    let launcher = prefix.join("lib/node_modules/rskim/bin/skim");
    for file in [&native, &launcher, &prefix.join("bin/skim")] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    }
    std::fs::write(&native, "native program").unwrap();
    std::fs::write(&launcher, SCRIPT).unwrap();
    symlink(
        "../lib/node_modules/rskim/bin/skim",
        prefix.join("bin/skim"),
    )
    .unwrap();
    let npm = Npm {
        _tmp: tmp,
        prefix,
        native,
        launcher,
    };
    npm.write_manifest("rskim", VERSION);
    npm
}

impl Npm {
    fn write_manifest(&self, name: &str, version: &str) {
        std::fs::write(
            self.prefix.join("lib/node_modules/rskim/package.json"),
            format!(r#"{{"name":"{name}","version":"{version}"}}"#),
        )
        .unwrap();
    }

    fn found(&self) -> Option<PathBuf> {
        find_launcher(&self.native, VERSION)
    }
}

#[test]
fn the_script_of_a_global_npm_install_becomes_the_native_program() {
    for platform_parent in [NESTED, BESIDE] {
        let npm = npm(platform_parent);
        assert_eq!(npm.found().as_ref(), Some(&npm.launcher));
        replace(&npm.native, &npm.launcher).unwrap();

        let inode = |path: &Path| std::fs::metadata(path).unwrap().ino();
        assert_eq!(inode(&npm.prefix.join("bin/skim")), inode(&npm.native));
        let names: Vec<_> = std::fs::read_dir(npm.launcher.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["skim"], "no temporary file stays");
        assert_eq!(npm.found(), None, "a second run has nothing to do");
        assert_eq!(platform_binary(&npm.launcher), Some(npm.native.clone()));
        assert_eq!(platform_binary(&npm.native), None);
    }
}

#[test]
fn the_script_stays_when_one_check_fails() {
    let other_version = npm(NESTED);
    other_version.write_manifest("rskim", "3.4.6");
    assert_eq!(other_version.found(), None, "another version");

    let other_name = npm(NESTED);
    other_name.write_manifest("fork", VERSION);
    assert_eq!(other_name.found(), None, "another package");

    let no_command = npm(NESTED);
    std::fs::remove_file(no_command.prefix.join("bin/skim")).unwrap();
    assert_eq!(no_command.found(), None, "a project install has no command");

    let other_command = npm(NESTED);
    let command = other_command.prefix.join("bin/skim");
    std::fs::remove_file(&command).unwrap();
    std::fs::write(&command, SCRIPT).unwrap();
    assert_eq!(other_command.found(), None, "a start file, not a link");

    let other_file = npm(NESTED);
    std::fs::write(&other_file.launcher, "#!/bin/sh\necho changed by hand\n").unwrap();
    assert_eq!(other_file.found(), None, "not the script of npm");

    let project = npm(NESTED);
    let renamed = project.prefix.join("app");
    std::fs::rename(project.prefix.join("lib"), &renamed).unwrap();
    let native = renamed.join(
        project
            .native
            .strip_prefix(project.prefix.join("lib"))
            .unwrap(),
    );
    assert!(native.is_file());
    assert_eq!(find_launcher(&native, VERSION), None, "not in lib");

    let elsewhere = npm(NESTED);
    let copy = elsewhere.prefix.join("skim");
    std::fs::copy(&elsewhere.native, &copy).unwrap();
    assert_eq!(find_launcher(&copy, VERSION), None, "not an npm program");
}

#[test]
fn a_failed_replacement_leaves_the_script() {
    let npm = npm(NESTED);
    let bin = npm.launcher.parent().unwrap();
    std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = replace(&npm.native, &npm.launcher);
    std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(result.is_err());
    assert_eq!(std::fs::read_to_string(&npm.launcher).unwrap(), SCRIPT);
    assert_eq!(std::fs::read_dir(bin).unwrap().count(), 1);
}

/// `cp -R` of an npm folder makes two files from the two names of one file.
#[test]
fn a_copy_is_the_platform_file_only_with_a_package_of_this_version() {
    let npm = npm(NESTED);
    std::fs::copy(&npm.native, &npm.launcher).unwrap();
    assert_eq!(platform_binary(&npm.launcher), None, "no package.json");

    let name = format!("@rskim/{}", platform_package().unwrap());
    let manifest = npm.native.with_file_name("package.json");
    let write = |name: &str, version: &str| {
        let text = format!(r#"{{"name":"{name}","version":"{version}"}}"#);
        std::fs::write(&manifest, text).unwrap();
    };
    write(&name, "0.0.1");
    assert_eq!(platform_binary(&npm.launcher), None, "another version");
    write("@rskim/fork", env!("CARGO_PKG_VERSION"));
    assert_eq!(platform_binary(&npm.launcher), None, "another package");
    write(&name, env!("CARGO_PKG_VERSION"));
    assert_eq!(platform_binary(&npm.launcher), Some(npm.native.clone()));
}

/// A second `init` at the same time can put the link there first. A rename
/// between two links to one file then does nothing.
#[test]
fn no_temporary_file_stays_when_the_command_is_already_native() {
    let npm = npm(NESTED);
    replace(&npm.native, &npm.launcher).unwrap();
    replace(&npm.native, &npm.launcher).unwrap();
    let names: Vec<_> = std::fs::read_dir(npm.launcher.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["skim"]);
}

#[test]
fn a_temporary_file_of_an_earlier_run_does_not_stop_the_replacement() {
    let npm = npm(NESTED);
    let temp = npm
        .launcher
        .with_file_name(format!(".skim-{}", std::process::id()));
    std::fs::write(&temp, "left by a run that stopped").unwrap();
    replace(&npm.native, &npm.launcher).unwrap();
    let inode = |path: &Path| std::fs::metadata(path).unwrap().ino();
    assert_eq!(inode(&npm.launcher), inode(&npm.native));
    assert!(!temp.exists());
}

#[test]
fn the_script_starts_the_platform_file_first_and_then_the_download() {
    let npm = npm(NESTED);
    let download = npm.prefix.join("lib/node_modules/rskim/native/skim");
    std::fs::create_dir_all(download.parent().unwrap()).unwrap();
    std::fs::write(&download, "downloaded program").unwrap();
    assert!(script_starts(&npm.launcher, &npm.native));
    assert!(!script_starts(&npm.launcher, &download));

    std::fs::remove_file(&npm.native).unwrap();
    assert!(script_starts(&npm.launcher, &download));

    std::fs::write(&npm.launcher, "#!/bin/sh\necho changed by hand\n").unwrap();
    assert!(
        !script_starts(&npm.launcher, &download),
        "not the script of npm"
    );
}
