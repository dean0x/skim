//! The `skim` command of a global npm install.
//!
//! npm installs `rskim/bin/skim`, a Node script that starts the native program of
//! the platform package. The start of Node costs more than most skim commands. So
//! `skim init` puts a hard link to the native program in the place of the script.
//!
//! `npm install -g rskim@<version>` writes the script again. All works, only
//! slower, until the next `skim init`. The script also stays for each install that
//! [`find_launcher`] does not know:
//!
//! - Windows: the program needs the name `skim.exe`.
//! - pnpm, Yarn and Bun: they have another folder layout, and the start files of
//!   pnpm can start `bin/skim` with Node.
//! - A project install and npx: people share or copy these folders between
//!   platforms.
//! - A linked source folder: its script is a source file.

use std::ffi::OsStr;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use crate::cmd::safe_fs;

/// How many folders up a search in an npm folder goes. The Node script has the
/// same limit.
const PARENT_LIMIT: usize = 10;

/// The end of the path of the Node script.
const LAUNCHER_PLACE: &str = "node_modules/rskim/bin/skim";

/// The first line of the Node script.
const SCRIPT_START: &[u8] = b"#!/usr/bin/env node\n";

/// The size limit for a `package.json`.
const MAX_MANIFEST_SIZE: u64 = 64 * 1024;

/// The npm platform package that holds the build of this program.
fn platform_package() -> Option<&'static str> {
    use std::env::consts::{ARCH, OS};
    match (OS, ARCH, cfg!(target_env = "musl")) {
        ("macos", "aarch64", _) => Some("cli-darwin-arm64"),
        ("macos", "x86_64", _) => Some("cli-darwin-x64"),
        ("linux", "aarch64", false) => Some("cli-linux-arm64"),
        ("linux", "aarch64", true) => Some("cli-linux-arm64-musl"),
        ("linux", "x86_64", false) => Some("cli-linux-x64"),
        ("linux", "x86_64", true) => Some("cli-linux-x64-musl"),
        _ => None,
    }
}

/// The platform package file that the Node script at `launcher` starts: the
/// first one up the folders.
fn platform_file(launcher: &Path) -> Option<PathBuf> {
    let relative = Path::new("node_modules/@rskim")
        .join(platform_package()?)
        .join("skim");
    launcher
        .ancestors()
        .skip(1)
        .take(PARENT_LIMIT)
        .map(|dir| dir.join(&relative))
        .find(|candidate| candidate.is_file())
}

/// The platform package file behind `node_modules/rskim/bin/skim`.
///
/// After an npm update, `bin/skim` is a Node script again, and a hook can run with
/// no Node on its `PATH`. So hooks and wrappers use the path in the platform
/// package, which is always the native program.
///
/// A copy of an npm folder (`cp -R`) makes two files from the two names of one
/// file. So a platform package of the version of this program is also accepted.
///
/// `None` when `exe` is at another place, or when the platform file is not the
/// same file and its package does not have this version.
pub(super) fn platform_binary(exe: &Path) -> Option<PathBuf> {
    if !exe.ends_with(LAUNCHER_PLACE) {
        return None;
    }
    let candidate = platform_file(exe)?;
    let exe_id = crate::file_id_at(exe)?;
    let is_same_file = crate::file_id_at(&candidate) == Some(exe_id);
    let name = format!("@rskim/{}", platform_package()?);
    if !is_same_file && !has_manifest(candidate.parent()?, &name, env!("CARGO_PKG_VERSION")) {
        return None;
    }
    std::fs::canonicalize(candidate).ok()
}

/// Whether `script` is the Node script of an `rskim` package, and it starts the
/// file `running`. The download of `postinstall.js` is its second choice.
pub(crate) fn script_starts(script: &Path, running: &Path) -> bool {
    if !script.ends_with(LAUNCHER_PLACE) || !is_node_script(script) {
        return false;
    }
    let download = || {
        let file = script.parent()?.parent()?.join("native/skim");
        file.is_file().then_some(file)
    };
    platform_file(script)
        .or_else(download)
        .and_then(|program| crate::file_id_at(&program))
        .is_some_and(|id| crate::file_id_at(running) == Some(id))
}

/// The Node script of the global npm install that holds `native`, the native
/// program of `version`. `None` when one check fails.
fn find_launcher(native: &Path, version: &str) -> Option<PathBuf> {
    let place = Path::new("node_modules/@rskim")
        .join(platform_package()?)
        .join("skim");
    if !native.ends_with(place) {
        return None;
    }
    native
        .ancestors()
        .take(PARENT_LIMIT)
        .filter(|dir| dir.file_name() == Some(OsStr::new("node_modules")))
        .map(|modules| modules.join("rskim"))
        .find(|package| is_global_package(package) && has_manifest(package, "rskim", version))
        .map(|package| package.join("bin/skim"))
        .filter(|launcher| is_node_script(launcher))
}

/// Only a global npm install has the package in `<prefix>/lib/node_modules` and a
/// link to its script at `<prefix>/bin/skim`.
fn is_global_package(package: &Path) -> bool {
    let Some(lib) = package.ancestors().nth(2) else {
        return false;
    };
    lib.file_name() == Some(OsStr::new("lib"))
        && lib.parent().is_some_and(|prefix| {
            std::fs::canonicalize(prefix.join("bin/skim"))
                .is_ok_and(|command| command == package.join("bin/skim"))
        })
}

fn has_manifest(package: &Path, name: &str, version: &str) -> bool {
    safe_fs::read_regular_bounded(&package.join("package.json"), MAX_MANIFEST_SIZE)
        .ok()
        .and_then(|file| file.into_text().ok())
        .and_then(|(text, _)| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|manifest| manifest["name"] == name && manifest["version"] == version)
}

fn is_node_script(launcher: &Path) -> bool {
    let mut start = [0; SCRIPT_START.len()];
    safe_fs::open_no_follow(launcher)
        .is_ok_and(|mut file| file.read_exact(&mut start).is_ok() && start == SCRIPT_START)
}

/// Put a hard link to `native` in the place of `launcher`, in one step. After an
/// error, the script is still there.
fn replace(native: &Path, launcher: &Path) -> io::Result<()> {
    let temp = launcher.with_file_name(format!(".skim-{}", std::process::id()));
    // A run that stopped can leave the file. If it stays, the link gives the error.
    let _ = std::fs::remove_file(&temp);
    std::fs::hard_link(native, &temp)?;
    let renamed = std::fs::rename(&temp, launcher);
    // A rename between two links to one file does nothing, and the temporary
    // file stays. This occurs when two runs replace at the same time.
    let _ = std::fs::remove_file(&temp);
    renamed
}

/// Make the `skim` command of a global npm install start the native program.
///
/// The running program is the file that the command then starts, so this machine
/// can run it. A failure is a note: the command works through the script.
pub(super) fn use_native_program(dry_run: bool) {
    let Some((native, launcher)) = super::helpers::resolve_skim_binary()
        .ok()
        .and_then(|native| {
            let launcher = find_launcher(&native, env!("CARGO_PKG_VERSION"))?;
            Some((native, launcher))
        })
    else {
        return;
    };
    if dry_run {
        println!("  [dry-run] Would make the skim command start without Node: {launcher:?}");
        return;
    }
    match replace(&native, &launcher) {
        Ok(()) => println!(
            "  {} The skim command now starts without Node, until the next npm update",
            super::helpers::check_mark(true)
        ),
        Err(error) => eprintln!("  Note: the skim command still starts through Node: {error}"),
    }
}

#[cfg(all(test, unix))]
#[path = "npm_launcher_tests.rs"]
mod tests;
